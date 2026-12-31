//! Binance spot and USD-M perpetual (USDT books converted with Kraken USDT/USD),
//! the Coinbase premium, perpetual funding and open interest across venues,
//! forced liquidations, and Deribit implied volatility.
use crate::{
    feedhub::{
        AtmState, EngineInputs, HistPoint, Hub, HubState, LiqRec, OptionInstrument, Quote,
        TakerFlow, int, num, value_ago,
    },
    wsfeed::{self, Feed, Keepalive, Spec, Step},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::VecDeque;

const HOUR_MS: i64 = 3_600_000;
/// Fifteen-minute periods in a 365-day year: 365 × 96.
pub(crate) const PERIODS_15M_PER_YEAR: f64 = 35_040.;

/// Annualized implied volatility in percent → one standard deviation over 15
/// minutes in basis points: IV / 100 / sqrt(35 040) × 10 000.
pub(crate) fn implied_15m_bp(iv_pct: f64) -> f64 {
    iv_pct / 100. / PERIODS_15M_PER_YEAR.sqrt() * 10_000.
}
/// A funding rate (fraction per `interval_h` hours) as basis points per 8 hours.
pub(crate) fn funding_8h_bp(rate: f64, interval_h: f64) -> f64 {
    rate * 8. / interval_h * 10_000.
}
/// Coinbase BTC-USD mid against Binance BTCUSDT converted to USD, in bp:
/// (coinbase − binance × usdt_usd) / (binance × usdt_usd) × 10 000.
pub(crate) fn premium_bp(coinbase_mid: f64, binance_usdt_mid: f64, usdt_usd: f64) -> f64 {
    let b = binance_usdt_mid * usdt_usd;
    (coinbase_mid - b) / b * 10_000.
}
fn next_hour(now: i64) -> i64 {
    (now.div_euclid(HOUR_MS) + 1) * HOUR_MS
}

// ---------- parsers: each applies one message and returns the source time when accepted

/// Binance spot combined stream: `btcusdt@bookTicker` and `btcusdt@aggTrade`.
pub(crate) fn apply_binance_spot(h: &mut HubState, v: &Value, now: i64) -> Option<Option<i64>> {
    let d = &v["data"];
    match v["stream"].as_str()? {
        "btcusdt@bookTicker" => {
            let q = Quote::new(num(&d["b"])?, num(&d["a"])?, None, now)?;
            h.quotes.insert("binance_spot", q);
            Some(None)
        }
        "btcusdt@aggTrade" => {
            let ts = int(&d["T"])?;
            // `m`: the buyer is the maker, so the taker sold.
            let taker_buy = !d["m"].as_bool()?;
            h.binance_spot_flow.push(ts, num(&d["q"])?, taker_buy, now);
            Some(Some(ts))
        }
        _ => None,
    }
}

/// Binance USD-M `/market` route: markPrice@1s, forceOrder, aggTrade.
pub(crate) fn apply_binance_futures(h: &mut HubState, v: &Value, now: i64) -> Option<Option<i64>> {
    let d = &v["data"];
    match d["e"].as_str()? {
        "markPriceUpdate" if d["s"] == "BTCUSDT" => {
            let ts = int(&d["E"]);
            let p = h.perp_mut("binance", "BTCUSDT");
            p.mark = num(&d["p"]);
            p.index = num(&d["i"]);
            p.funding_rate = num(&d["r"]);
            // fapi fundingInfo (the per-symbol interval) answers HTTP 451 from
            // this machine; BTCUSDT's default interval is 8 h (Binance FAQ).
            p.interval_h = Some(8.);
            p.next_funding_ms = int(&d["T"]);
            p.source_ms = ts;
            p.received_ms = Some(now);
            p.funding_received_ms = Some(now);
            p.funding_source_ms = ts;
            Some(ts)
        }
        "forceOrder" => {
            let o = &d["o"];
            if o["s"] != "BTCUSDT" {
                return None;
            }
            let filled = num(&o["z"]).filter(|z| *z > 0.);
            let avg = num(&o["ap"]).filter(|p| *p > 0.);
            let ts = int(&o["T"])?;
            h.push_liquidation(
                LiqRec {
                    ts_ms: ts,
                    venue: "binance",
                    // A forced SELL closes a long position.
                    long: o["S"].as_str()? == "SELL",
                    qty_btc: filled.or_else(|| num(&o["q"]))?,
                    price: avg.or_else(|| num(&o["p"]))?,
                },
                now,
            );
            Some(Some(ts))
        }
        "aggTrade" if d["s"] == "BTCUSDT" => {
            let ts = int(&d["T"])?;
            h.binance_perp_flow
                .push(ts, num(&d["q"])?, !d["m"].as_bool()?, now);
            Some(Some(ts))
        }
        _ => None,
    }
}

/// Bybit linear `tickers.BTCUSDT` (snapshot, then deltas with changed fields
/// only) and `allLiquidation.BTCUSDT`.
pub(crate) fn apply_bybit(h: &mut HubState, v: &Value, now: i64) -> Option<Option<i64>> {
    let ts = int(&v["ts"]);
    match v["topic"].as_str()? {
        "tickers.BTCUSDT" => {
            let d = &v["data"];
            let p = h.perp_mut("bybit", "BTCUSDT");
            let set = |slot: &mut Option<f64>, key: &str| {
                if let Some(x) = num(&d[key]) {
                    *slot = Some(x);
                }
            };
            set(&mut p.mark, "markPrice");
            set(&mut p.index, "indexPrice");
            set(&mut p.funding_rate, "fundingRate");
            set(&mut p.interval_h, "fundingIntervalHour");
            set(&mut p.oi_btc, "openInterest");
            set(&mut p.oi_usd, "openInterestValue");
            if let Some(t) = int(&d["nextFundingTime"]) {
                p.next_funding_ms = Some(t);
            }
            if d.get("fundingRate").is_some() {
                p.funding_received_ms = Some(now);
                p.funding_source_ms = ts;
            }
            if d.get("openInterest").is_some() {
                p.oi_received_ms = Some(now);
                p.oi_source_ms = ts;
            }
            p.source_ms = ts;
            p.received_ms = Some(now);
            Some(ts)
        }
        "allLiquidation.BTCUSDT" => {
            for r in v["data"].as_array()? {
                let (Some(t), Some(side), Some(q), Some(px)) =
                    (int(&r["T"]), r["S"].as_str(), num(&r["v"]), num(&r["p"]))
                else {
                    continue;
                };
                // Bybit docs: "When you receive a Buy update, this means that a
                // long position has been liquidated".
                h.push_liquidation(
                    LiqRec {
                        ts_ms: t,
                        venue: "bybit",
                        long: side == "Buy",
                        qty_btc: q,
                        price: px,
                    },
                    now,
                );
            }
            Some(ts)
        }
        _ => None,
    }
}

/// OKX public: funding-rate, open-interest, mark-price for BTC-USDT-SWAP, and
/// liquidation-orders for every SWAP (kept for BTC swaps only).
pub(crate) fn apply_okx(h: &mut HubState, v: &Value, now: i64) -> Option<Option<i64>> {
    let channel = v["arg"]["channel"].as_str()?;
    let rows = v["data"].as_array()?;
    match channel {
        "funding-rate" | "open-interest" | "mark-price" => {
            let d = rows.first()?;
            if d["instId"] != "BTC-USDT-SWAP" {
                return None;
            }
            let ts = int(&d["ts"]);
            let p = h.perp_mut("okx", "BTC-USDT-SWAP");
            match channel {
                "funding-rate" => {
                    p.funding_rate = num(&d["fundingRate"]);
                    let (prev, at, next) = (
                        int(&d["prevFundingTime"]),
                        int(&d["fundingTime"]),
                        int(&d["nextFundingTime"]),
                    );
                    p.interval_h = at
                        .zip(prev)
                        .or(next.zip(at))
                        .map(|(a, b)| (a - b) as f64 / HOUR_MS as f64)
                        .filter(|h| *h > 0.);
                    p.next_funding_ms = at;
                    p.predicted_rate = num(&d["nextFundingRate"]);
                    p.funding_received_ms = Some(now);
                    p.funding_source_ms = ts;
                }
                "open-interest" => {
                    p.oi_btc = num(&d["oiCcy"]);
                    p.oi_usd = num(&d["oiUsd"]);
                    p.oi_received_ms = Some(now);
                    p.oi_source_ms = ts;
                }
                _ => p.mark = num(&d["markPx"]),
            }
            p.source_ms = ts;
            p.received_ms = Some(now);
            Some(ts)
        }
        "liquidation-orders" => {
            let mut newest = None;
            for r in rows {
                let inst = r["instId"].as_str().unwrap_or("");
                if !(inst.starts_with("BTC-") && inst.ends_with("-SWAP")) {
                    continue;
                }
                let Some((ct, inverse)) = h.okx_contracts.get(inst).copied() else {
                    h.okx_unknown_contract_rows += 1;
                    continue;
                };
                for d in r["details"].as_array().into_iter().flatten() {
                    let (Some(t), Some(sz), Some(px)) =
                        (int(&d["ts"]), num(&d["sz"]), num(&d["bkPx"]))
                    else {
                        continue;
                    };
                    let long = match d["posSide"].as_str() {
                        Some("long") => true,
                        Some("short") => false,
                        // Net mode: a liquidation sell closes a long.
                        _ => d["side"] == "sell",
                    };
                    let qty_btc = if inverse { sz * ct / px } else { sz * ct };
                    h.push_liquidation(
                        LiqRec {
                            ts_ms: t,
                            venue: "okx",
                            long,
                            qty_btc,
                            price: px,
                        },
                        now,
                    );
                    newest = newest.max(Some(t));
                }
            }
            // The channel streams every SWAP; only BTC rows count as data here.
            newest.map(Some)
        }
        _ => None,
    }
}

/// OKX `GET /api/v5/public/instruments?instType=SWAP`: BTC swaps' contract values.
pub(crate) fn okx_contracts(v: &Value) -> Vec<(String, f64, bool)> {
    v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| {
            let id = i["instId"].as_str()?;
            if !id.starts_with("BTC-") || !id.ends_with("-SWAP") {
                return None;
            }
            let inverse = match i["ctValCcy"].as_str()? {
                "BTC" => false,
                "USD" | "USDT" | "USDC" => true,
                _ => return None,
            };
            Some((id.to_owned(), num(&i["ctVal"])?, inverse))
        })
        .collect()
}

/// Hyperliquid `activeAssetCtx` for BTC: hourly funding, OI in BTC, mark, oracle.
pub(crate) fn apply_hyperliquid_btc(h: &mut HubState, v: &Value, now: i64) -> Option<Option<i64>> {
    if v["channel"] != "activeAssetCtx" || v["data"]["coin"] != "BTC" {
        return None;
    }
    let c = &v["data"]["ctx"];
    let p = h.perp_mut("hyperliquid", "BTC");
    p.mark = num(&c["markPx"]);
    p.index = num(&c["oraclePx"]);
    p.funding_rate = num(&c["funding"]);
    p.interval_h = Some(1.);
    p.next_funding_ms = Some(next_hour(now));
    p.oi_btc = num(&c["openInterest"]);
    p.oi_usd = p.oi_btc.zip(p.mark).map(|(o, m)| o * m);
    p.received_ms = Some(now);
    p.funding_received_ms = Some(now);
    p.funding_source_ms = None;
    p.oi_received_ms = Some(now);
    p.oi_source_ms = None;
    Some(None)
}

/// Kraken Futures `ticker` and `trade`/`trade_snapshot` for PF_XBTUSD.
pub(crate) fn apply_kraken_futures(h: &mut HubState, v: &Value, now: i64) -> Option<Option<i64>> {
    match v["feed"].as_str()? {
        "ticker" if v["product_id"] == "PF_XBTUSD" && v.get("event").is_none() => {
            let ts = int(&v["time"]);
            let p = h.perp_mut("kraken_futures", "PF_XBTUSD");
            p.mark = num(&v["markPrice"]);
            p.index = num(&v["index"]);
            // Docs: "If zero, field is not populated." The relative rate is a
            // fraction per hour (linear multi-collateral perpetual spec).
            p.funding_rate = Some(num(&v["relative_funding_rate"]).unwrap_or(0.));
            p.predicted_rate = Some(num(&v["relative_funding_rate_prediction"]).unwrap_or(0.));
            p.interval_h = Some(1.);
            p.next_funding_ms = int(&v["next_funding_rate_time"]);
            // One PF_XBTUSD contract is 1 BTC.
            p.oi_btc = num(&v["openInterest"]);
            p.oi_usd = p.oi_btc.zip(p.mark).map(|(o, m)| o * m);
            p.source_ms = ts;
            p.received_ms = Some(now);
            p.funding_received_ms = Some(now);
            p.funding_source_ms = ts;
            p.oi_received_ms = Some(now);
            p.oi_source_ms = ts;
            Some(ts)
        }
        "trade" | "trade_snapshot" => {
            let trades: Vec<&Value> = match v["trades"].as_array() {
                Some(a) => a.iter().collect(),
                None => vec![v],
            };
            let mut newest = None;
            for t in trades {
                if t["product_id"] != "PF_XBTUSD" {
                    continue;
                }
                let Some(ts) = int(&t["time"]) else { continue };
                newest = newest.max(Some(ts));
                if !matches!(
                    t["type"].as_str(),
                    Some("liquidation" | "partialLiquidation")
                ) {
                    continue;
                }
                let (Some(q), Some(px), Some(side)) =
                    (num(&t["qty"]), num(&t["price"]), t["side"].as_str())
                else {
                    continue;
                };
                // `side` is the taker's side; a liquidation is an IOC order, so the
                // liquidated account is the taker and a taker sell closes a long.
                h.push_liquidation(
                    LiqRec {
                        ts_ms: ts,
                        venue: "kraken_futures",
                        long: side == "sell",
                        qty_btc: q,
                        price: px,
                    },
                    now,
                );
            }
            newest.map(Some)
        }
        _ => None,
    }
}

/// Crypto.com `ticker`, `funding`, `estimatedfunding`, `mark` for BTCUSD-PERP.
pub(crate) fn apply_cryptocom_perp(h: &mut HubState, v: &Value, now: i64) -> Option<Option<i64>> {
    let r = &v["result"];
    if r["instrument_name"] != "BTCUSD-PERP" {
        return None;
    }
    let d = r["data"].as_array()?.last()?;
    let ts = int(&d["t"]);
    let p = h.perp_mut("cryptocom", "BTCUSD-PERP");
    match r["channel"].as_str()? {
        "ticker" => {
            p.oi_btc = num(&d["oi"]);
            let px = p.mark.or_else(|| num(&d["a"]));
            p.oi_usd = p.oi_btc.zip(px).map(|(o, m)| o * m);
            p.oi_received_ms = Some(now);
            p.oi_source_ms = ts;
        }
        // "Hourly funding rate that will settle at end of current hour."
        "funding" => {
            p.funding_rate = num(&d["v"]);
            p.interval_h = Some(1.);
            p.next_funding_ms = Some(next_hour(now));
            p.funding_received_ms = Some(now);
            p.funding_source_ms = ts;
        }
        "estimatedfunding" => p.predicted_rate = num(&d["v"]),
        "mark" => p.mark = num(&d["v"]),
        _ => return None,
    }
    p.source_ms = ts;
    p.received_ms = Some(now);
    Some(ts)
}

/// Deribit DVOL, BTC index and the chosen option's ticker.
pub(crate) fn apply_deribit(h: &mut HubState, v: &Value, now: i64) -> Option<Option<i64>> {
    if v["method"] != "subscription" {
        return None;
    }
    let channel = v["params"]["channel"].as_str()?;
    let d = &v["params"]["data"];
    let ts = int(&d["timestamp"]);
    if channel == "deribit_volatility_index.btc_usd" {
        h.dvol = Some((num(&d["volatility"])?, ts, now));
    } else if channel == "deribit_price_index.btc_usd" {
        h.deribit_index = Some((num(&d["price"])?, now));
    } else if channel.starts_with("ticker.") {
        let a = h
            .atm
            .as_mut()
            .filter(|a| d["instrument_name"] == a.instrument.as_str())?;
        a.mark_iv = num(&d["mark_iv"]);
        a.bid_iv = num(&d["bid_iv"]).filter(|x| *x > 0.);
        a.ask_iv = num(&d["ask_iv"]).filter(|x| *x > 0.);
        a.underlying_price = num(&d["underlying_price"]);
        a.index_price = num(&d["index_price"]);
        a.source_ms = ts;
        a.received_ms = Some(now);
    } else {
        return None;
    }
    Some(ts)
}

/// `public/get_instruments?currency=BTC&kind=option`: the calls of the nearest
/// expiries, sorted by expiry then strike.
pub(crate) fn option_chain(v: &Value, now: i64) -> Vec<OptionInstrument> {
    let mut calls: Vec<OptionInstrument> = v["result"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["option_type"] == "call" && i["is_active"] != false)
        .filter_map(|i| {
            Some(OptionInstrument {
                name: i["instrument_name"].as_str()?.to_owned(),
                expiry_ms: int(&i["expiration_timestamp"])?,
                strike: num(&i["strike"])?,
            })
        })
        .filter(|i| i.expiry_ms > now)
        .collect();
    let mut expiries: Vec<i64> = calls.iter().map(|i| i.expiry_ms).collect();
    expiries.sort_unstable();
    expiries.dedup();
    let keep: Vec<i64> = expiries.into_iter().take(3).collect();
    calls.retain(|i| keep.contains(&i.expiry_ms));
    calls.sort_by(|a, b| {
        a.expiry_ms
            .cmp(&b.expiry_ms)
            .then(a.strike.total_cmp(&b.strike))
    });
    calls
}

/// The nearest-expiry call whose strike is nearest the index.
pub(crate) fn pick_atm(
    chain: &[OptionInstrument],
    index: f64,
    now: i64,
) -> Option<&OptionInstrument> {
    let expiry = chain
        .iter()
        .filter(|i| i.expiry_ms > now)
        .map(|i| i.expiry_ms)
        .min()?;
    chain
        .iter()
        .filter(|i| i.expiry_ms == expiry)
        .min_by(|a, b| {
            (a.strike - index)
                .abs()
                .total_cmp(&(b.strike - index).abs())
        })
}

// ---------- feeds

struct Apply {
    apply: fn(&mut HubState, &Value, i64) -> Option<Option<i64>>,
    on_disconnect: fn(&mut HubState),
}
impl Feed for Apply {
    fn on_text(&mut self, hub: &Hub, text: &str, now: i64) -> Step {
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return Step::default();
        };
        if let Some(reply) = crate::venues::cryptocom_heartbeat(&v) {
            return Step {
                replies: vec![reply],
                ..Step::default()
            };
        }
        match hub.with(|h| (self.apply)(h, &v, now)) {
            Some(source) => Step::data(source),
            None => Step::default(),
        }
    }
    fn on_disconnect(&mut self, hub: &Hub, _now: i64) {
        hub.with(|h| (self.on_disconnect)(h));
    }
}

/// Deribit: DVOL and the index on connect, then the ATM option, re-picked every
/// 60 s and whenever its expiry passes.
struct DeribitIv {
    next_id: u64,
    current: Option<String>,
    last_pick_ms: i64,
}
impl Feed for DeribitIv {
    fn on_text(&mut self, hub: &Hub, text: &str, now: i64) -> Step {
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return Step::default();
        };
        match hub.with(|h| apply_deribit(h, &v, now)) {
            Some(source) => Step::data(source),
            None => Step::default(),
        }
    }
    fn on_connect(&mut self, hub: &Hub, _now: i64) {
        self.current = None;
        self.last_pick_ms = i64::MIN / 2;
        hub.with(|h| h.atm = None);
    }
    fn tick(&mut self, hub: &Hub, now: i64) -> Vec<String> {
        let expired = hub.with(|h| h.atm.as_ref().is_some_and(|a| a.expiry_ms <= now));
        if self.current.is_some() && !expired && now - self.last_pick_ms < 60_000 {
            return Vec::new();
        }
        let Some(pick) = hub.with(|h| {
            let (index, _) = h.deribit_index?;
            pick_atm(&h.option_chain, index, now).cloned()
        }) else {
            return Vec::new();
        };
        self.last_pick_ms = now;
        if self.current.as_deref() == Some(pick.name.as_str()) {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(old) = self.current.take() {
            out.push(json!({"jsonrpc":"2.0","id":self.next_id,"method":"public/unsubscribe","params":{"channels":[format!("ticker.{old}.agg2")]}}).to_string());
            self.next_id += 1;
        }
        out.push(json!({"jsonrpc":"2.0","id":self.next_id,"method":"public/subscribe","params":{"channels":[format!("ticker.{}.agg2", pick.name)]}}).to_string());
        self.next_id += 1;
        hub.with(|h| {
            h.atm = Some(AtmState {
                instrument: pick.name.clone(),
                expiry_ms: pick.expiry_ms,
                strike: pick.strike,
                ..AtmState::default()
            })
        });
        self.current = Some(pick.name);
        out
    }
}

async fn rest_json(client: &reqwest::Client, url: &str) -> Result<Value, String> {
    let r = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let status = r.status();
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    r.json::<Value>().await.map_err(|e| format!("body: {e}"))
}

/// Deribit option list every 30 min (60 s after a failure).
async fn option_chain_refresh(hub: Hub) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
    else {
        return;
    };
    while !hub.stopped() {
        let wait = match rest_json(
            &client,
            "https://www.deribit.com/api/v2/public/get_instruments?currency=BTC&kind=option&expired=false",
        )
        .await
        {
            Ok(v) => {
                let chain = option_chain(&v, crate::now_ms());
                let ok = !chain.is_empty();
                hub.with(|h| h.option_chain = chain);
                if ok { 30 * 60_000 } else { 60_000 }
            }
            Err(e) => {
                hub.with(|h| {
                    let s = h.health_mut("deribit_iv");
                    s.last_error = Some(format!("option list: {e}"));
                    s.last_error_ms = Some(crate::now_ms());
                });
                60_000
            }
        };
        hub.pause(wait).await;
    }
}

/// OKX swap contract values every 6 h (60 s after a failure).
async fn okx_contract_refresh(hub: Hub) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
    else {
        return;
    };
    while !hub.stopped() {
        let wait = match rest_json(
            &client,
            "https://www.okx.com/api/v5/public/instruments?instType=SWAP",
        )
        .await
        {
            Ok(v) => {
                let list = okx_contracts(&v);
                let ok = !list.is_empty();
                hub.with(|h| {
                    for (id, ct, inverse) in list {
                        h.okx_contracts.insert(id, (ct, inverse));
                    }
                });
                if ok { 6 * 3_600_000 } else { 60_000 }
            }
            Err(e) => {
                hub.with(|h| {
                    let s = h.health_mut("okx");
                    s.last_error = Some(format!("instrument list: {e}"));
                    s.last_error_ms = Some(crate::now_ms());
                });
                60_000
            }
        };
        hub.pause(wait).await;
    }
}

fn spec(id: &'static str, url: &str, sub: Vec<Value>, keepalive: Keepalive, delay: u64) -> Spec {
    Spec {
        id,
        url: url.into(),
        subscribe: sub.iter().map(Value::to_string).collect(),
        subscribe_delay_ms: delay,
        keepalive,
        idle_ms: 30_000,
    }
}

pub(crate) async fn run(hub: Hub) {
    let none: fn(&mut HubState) = |_| {};
    tokio::join!(
        wsfeed::run(
            hub.clone(),
            spec(
                "binance_spot",
                "wss://data-stream.binance.vision/stream?streams=btcusdt@bookTicker/btcusdt@aggTrade",
                vec![],
                Keepalive::None,
                0
            ),
            Apply {
                apply: apply_binance_spot,
                on_disconnect: |h| {
                    h.quotes.remove("binance_spot");
                    h.binance_spot_flow.reset();
                }
            }
        ),
        wsfeed::run(
            hub.clone(),
            spec(
                "binance_futures",
                "wss://fstream.binance.com/market/stream?streams=btcusdt@markPrice@1s/btcusdt@forceOrder/btcusdt@aggTrade",
                vec![],
                Keepalive::None,
                0
            ),
            Apply {
                apply: apply_binance_futures,
                on_disconnect: |h| h.binance_perp_flow.reset()
            }
        ),
        wsfeed::run(
            hub.clone(),
            spec(
                "bybit",
                "wss://stream.bybit.com/v5/public/linear",
                vec![json!({"op":"subscribe","args":["tickers.BTCUSDT","allLiquidation.BTCUSDT"]})],
                Keepalive::Text(20, r#"{"op":"ping"}"#),
                0
            ),
            // Deltas only carry changed fields: a new connection starts from its snapshot.
            Apply {
                apply: apply_bybit,
                on_disconnect: |h| {
                    h.perps.remove("bybit");
                }
            }
        ),
        wsfeed::run(
            hub.clone(),
            spec(
                "okx",
                "wss://ws.okx.com/ws/v5/public",
                vec![json!({"op":"subscribe","args":[
                    {"channel":"funding-rate","instId":"BTC-USDT-SWAP"},
                    {"channel":"open-interest","instId":"BTC-USDT-SWAP"},
                    {"channel":"mark-price","instId":"BTC-USDT-SWAP"},
                    {"channel":"liquidation-orders","instType":"SWAP"}]})],
                Keepalive::Text(20, "ping"),
                0
            ),
            Apply {
                apply: apply_okx,
                on_disconnect: none
            }
        ),
        wsfeed::run(
            hub.clone(),
            spec(
                "hyperliquid",
                "wss://api.hyperliquid.xyz/ws",
                vec![
                    json!({"method":"subscribe","subscription":{"type":"activeAssetCtx","coin":"BTC"}})
                ],
                Keepalive::Text(30, r#"{"method":"ping"}"#),
                0
            ),
            Apply {
                apply: apply_hyperliquid_btc,
                on_disconnect: none
            }
        ),
        wsfeed::run(
            hub.clone(),
            spec(
                "kraken_futures",
                "wss://futures.kraken.com/ws/v1",
                vec![
                    json!({"event":"subscribe","feed":"ticker","product_ids":["PF_XBTUSD"]}),
                    json!({"event":"subscribe","feed":"trade","product_ids":["PF_XBTUSD"]}),
                ],
                Keepalive::WsPing(30),
                0
            ),
            Apply {
                apply: apply_kraken_futures,
                on_disconnect: none
            }
        ),
        wsfeed::run(
            hub.clone(),
            spec(
                "cryptocom_perp",
                "wss://stream.crypto.com/exchange/v1/market",
                vec![json!({"id":1,"method":"subscribe","params":{"channels":[
                    "ticker.BTCUSD-PERP","funding.BTCUSD-PERP","estimatedfunding.BTCUSD-PERP","mark.BTCUSD-PERP"]}})],
                Keepalive::None,
                1000
            ),
            Apply {
                apply: apply_cryptocom_perp,
                on_disconnect: none
            }
        ),
        wsfeed::run(
            hub.clone(),
            spec(
                "deribit_iv",
                "wss://www.deribit.com/ws/api/v2",
                vec![
                    json!({"jsonrpc":"2.0","id":1,"method":"public/subscribe","params":{"channels":[
                    "deribit_volatility_index.btc_usd","deribit_price_index.btc_usd"]}})
                ],
                Keepalive::WsPing(30),
                0
            ),
            DeribitIv {
                next_id: 10,
                current: None,
                last_pick_ms: 0
            }
        ),
        Box::pin(option_chain_refresh(hub.clone())),
        Box::pin(okx_contract_refresh(hub)),
    );
}

// ---------- published views

#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct QuoteView {
    pub bid: Option<f64>,
    pub ask: Option<f64>,
    pub mid: Option<f64>,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
    pub state: String,
}
fn quote_view(q: Option<Quote>, state: &str) -> QuoteView {
    QuoteView {
        bid: q.map(|q| q.bid),
        ask: q.map(|q| q.ask),
        mid: q.map(|q| q.mid()),
        source_ms: q.and_then(|q| q.source_ms),
        received_ms: q.map(|q| q.received_ms),
        state: state.into(),
    }
}
fn feed_state(h: &HubState, feed: &str, now: i64) -> &'static str {
    match h.health.get(feed) {
        Some(s) if s.state == "live" && !h.feed_live(feed, now) => "stale",
        Some(s) => s.state,
        None => "unavailable",
    }
}

#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct PerpView {
    pub mark: Option<f64>,
    pub index: Option<f64>,
    pub basis_bp: Option<f64>,
    pub funding_rate: Option<f64>,
    pub interval_hours: Option<f64>,
    pub rate_8h_bp: Option<f64>,
    pub next_funding_ms: Option<i64>,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
    pub state: String,
}

#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct BinanceView {
    /// BTCUSDT best bid/ask in USDT.
    pub spot: QuoteView,
    pub spot_mid_usd: Option<f64>,
    pub usdt_usd: QuoteView,
    pub coinbase_mid: Option<f64>,
    pub coinbase_premium_bp: Option<f64>,
    pub spot_flow: TakerFlow,
    pub perp: PerpView,
    pub perp_flow: TakerFlow,
}

pub(crate) fn binance_view(h: &HubState, now: i64, coinbase: Option<Quote>) -> BinanceView {
    let spot = h.live_quote("binance_spot", "binance_spot", now, 10_000);
    // USDT/USD comes from a ticker that only sends best bid/ask changes, so it
    // is current while its socket is live however long ago it last changed.
    let usdt = h.live_quote("kraken_fx", "USDT/USD", now, i64::MAX / 4);
    let spot_usd = spot.zip(usdt).map(|(s, u)| s.mid() * u.mid());
    let perp_live = h.feed_live("binance_futures", now);
    let p = h.perps.get("binance").filter(|_| perp_live);
    BinanceView {
        spot: quote_view(spot, feed_state(h, "binance_spot", now)),
        spot_mid_usd: spot_usd,
        usdt_usd: quote_view(usdt, feed_state(h, "kraken_fx", now)),
        coinbase_mid: coinbase.map(|c| c.mid()),
        coinbase_premium_bp: coinbase
            .zip(spot)
            .zip(usdt)
            .map(|((c, s), u)| premium_bp(c.mid(), s.mid(), u.mid())),
        spot_flow: h
            .binance_spot_flow
            .view(now, h.feed_live("binance_spot", now)),
        perp: PerpView {
            mark: p.and_then(|p| p.mark),
            index: p.and_then(|p| p.index),
            basis_bp: p.and_then(|p| Some((p.mark? / p.index? - 1.) * 10_000.)),
            funding_rate: p.and_then(|p| p.funding_rate),
            interval_hours: p.and_then(|p| p.interval_h),
            rate_8h_bp: p.and_then(|p| Some(funding_8h_bp(p.funding_rate?, p.interval_h?))),
            next_funding_ms: p.and_then(|p| p.next_funding_ms),
            source_ms: p.and_then(|p| p.source_ms),
            received_ms: p.and_then(|p| p.received_ms),
            state: feed_state(h, "binance_futures", now).into(),
        },
        perp_flow: h.binance_perp_flow.view(now, perp_live),
    }
}

/// (venue, feed) for funding; Deribit comes from the context feed.
const FUNDING: [(&str, &str); 6] = [
    ("binance", "binance_futures"),
    ("bybit", "bybit"),
    ("okx", "okx"),
    ("hyperliquid", "hyperliquid"),
    ("kraken_futures", "kraken_futures"),
    ("cryptocom", "cryptocom_perp"),
];
/// Venues whose open interest is live; Binance's open interest REST answers 451 here.
const LIVE_OI: [(&str, &str); 5] = [
    ("bybit", "bybit"),
    ("okx", "okx"),
    ("hyperliquid", "hyperliquid"),
    ("kraken_futures", "kraken_futures"),
    ("cryptocom", "cryptocom_perp"),
];
/// Liquidation streams: (series venue, feed).
const LIQUIDATION_FEEDS: [(&str, &str); 4] = [
    ("binance", "binance_futures"),
    ("bybit", "bybit"),
    ("okx", "okx"),
    ("kraken_futures", "kraken_futures"),
];
const OI_FRESH_MS: i64 = 30_000;

#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct FundingRow {
    pub venue: &'static str,
    pub instrument: &'static str,
    /// Fraction per `interval_hours`.
    pub rate: Option<f64>,
    pub interval_hours: Option<f64>,
    pub rate_8h_bp: Option<f64>,
    pub predicted_rate: Option<f64>,
    pub next_funding_ms: Option<i64>,
    pub mark: Option<f64>,
    pub index: Option<f64>,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
    pub state: String,
}
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct OpenInterestRow {
    pub venue: &'static str,
    pub instrument: &'static str,
    pub btc: Option<f64>,
    pub usd: Option<f64>,
    pub change_15m_btc: Option<f64>,
    pub change_15m_pct: Option<f64>,
    /// How far back this run's 1 Hz open-interest samples reach.
    pub history_seconds: f64,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
    pub state: String,
}
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct DelayedOpenInterest {
    pub venue: &'static str,
    pub instrument: &'static str,
    pub usd: Option<f64>,
    pub delay_hours: u32,
    pub received_ms: Option<i64>,
}
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct LiquidationWindow {
    pub seconds: u32,
    pub long_usd: f64,
    pub short_usd: f64,
    pub long_btc: f64,
    pub short_btc: f64,
    pub long_count: usize,
    pub short_count: usize,
    /// Liquidation streams connected through the whole window.
    pub venues_covering: Vec<&'static str>,
}
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct Derivatives {
    pub funding: Vec<FundingRow>,
    pub open_interest: Vec<OpenInterestRow>,
    pub open_interest_delayed: Vec<DelayedOpenInterest>,
    pub liquidations: Vec<LiquidationWindow>,
}

pub(crate) fn sample_open_interest(h: &mut HubState, now: i64) {
    for (venue, _) in LIVE_OI {
        let Some(btc) = h
            .perps
            .get(venue)
            .filter(|p| p.oi_received_ms.is_some_and(|t| now - t <= OI_FRESH_MS))
            .and_then(|p| p.oi_btc)
        else {
            continue;
        };
        let hist = h.oi_history.entry(venue).or_default();
        hist.push_back(HistPoint {
            ts: now,
            v: btc,
            candle: false,
        });
        while hist.front().is_some_and(|p| p.ts < now - 20 * 60_000) {
            hist.pop_front();
        }
    }
}

fn liquidation_windows(h: &HubState, now: i64) -> Vec<LiquidationWindow> {
    [60_u32, 300, 900]
        .into_iter()
        .map(|seconds| {
            let from = now - i64::from(seconds) * 1000;
            let mut w = LiquidationWindow {
                seconds,
                ..LiquidationWindow::default()
            };
            for r in h
                .liquidations
                .iter()
                .rev()
                .take_while(|r| r.ts_ms > from - 10_000)
            {
                if r.ts_ms <= from || r.ts_ms > now {
                    continue;
                }
                let usd = r.qty_btc * r.price;
                if r.long {
                    w.long_usd += usd;
                    w.long_btc += r.qty_btc;
                    w.long_count += 1;
                } else {
                    w.short_usd += usd;
                    w.short_btc += r.qty_btc;
                    w.short_count += 1;
                }
            }
            w.venues_covering = LIQUIDATION_FEEDS
                .iter()
                .filter(|(_, feed)| {
                    h.health.get(feed).is_some_and(|s| {
                        s.connected_since_ms.is_some_and(|t| t <= from) && h.feed_live(feed, now)
                    })
                })
                .map(|(v, _)| *v)
                .collect();
            w
        })
        .collect()
}

pub(crate) fn derivatives_view(h: &HubState, now: i64, inputs: &EngineInputs) -> Derivatives {
    let mut funding: Vec<FundingRow> = FUNDING
        .iter()
        .map(|(venue, feed)| {
            let live = h.feed_live(feed, now);
            let p = h.perps.get(venue).filter(|_| live);
            FundingRow {
                venue,
                instrument: h.perps.get(venue).map_or("", |p| p.instrument),
                rate: p.and_then(|p| p.funding_rate),
                interval_hours: p.and_then(|p| p.interval_h),
                rate_8h_bp: p.and_then(|p| Some(funding_8h_bp(p.funding_rate?, p.interval_h?))),
                predicted_rate: p.and_then(|p| p.predicted_rate),
                next_funding_ms: p.and_then(|p| p.next_funding_ms),
                mark: p.and_then(|p| p.mark),
                index: p.and_then(|p| p.index),
                source_ms: p.and_then(|p| p.funding_source_ms),
                received_ms: p.and_then(|p| p.funding_received_ms),
                state: feed_state(h, feed, now).into(),
            }
        })
        .collect();
    let d = inputs.deribit_perp.as_ref();
    funding.push(FundingRow {
        venue: "deribit",
        instrument: "BTC-PERPETUAL",
        rate: d.and_then(|d| d.funding_8h),
        interval_hours: d.map(|_| 8.),
        rate_8h_bp: d.and_then(|d| d.funding_8h).map(|r| r * 10_000.),
        predicted_rate: None,
        next_funding_ms: None,
        mark: d.and_then(|d| d.mark),
        index: d.and_then(|d| d.index),
        source_ms: d.and_then(|d| d.source_ms),
        received_ms: d.and_then(|d| d.received_ms),
        state: if d.is_some() { "live" } else { "stale" }.into(),
    });
    let open_interest = LIVE_OI
        .iter()
        .map(|(venue, feed)| {
            let p = h.perps.get(venue).filter(|p| {
                h.feed_live(feed, now) && p.oi_received_ms.is_some_and(|t| now - t <= OI_FRESH_MS)
            });
            let empty = VecDeque::new();
            let hist = h.oi_history.get(venue).unwrap_or(&empty);
            let btc = p.and_then(|p| p.oi_btc);
            let ago = value_ago(hist, now, 15 * 60_000, 30_000);
            OpenInterestRow {
                venue,
                instrument: h.perps.get(venue).map_or("", |p| p.instrument),
                btc,
                usd: p.and_then(|p| p.oi_usd),
                change_15m_btc: btc.zip(ago).map(|(b, a)| b - a.v),
                change_15m_pct: btc
                    .zip(ago)
                    .filter(|(_, a)| a.v > 0.)
                    .map(|(b, a)| (b / a.v - 1.) * 100.),
                history_seconds: hist
                    .front()
                    .map_or(0., |f| (now - f.ts).max(0) as f64 / 1000.),
                source_ms: p.and_then(|p| p.oi_source_ms),
                received_ms: p.and_then(|p| p.oi_received_ms),
                state: feed_state(h, feed, now).into(),
            }
        })
        .collect();
    Derivatives {
        funding,
        open_interest,
        open_interest_delayed: vec![DelayedOpenInterest {
            venue: "deribit",
            instrument: "BTC-PERPETUAL",
            usd: d.and_then(|d| d.oi_usd),
            delay_hours: 8,
            received_ms: d.and_then(|d| d.received_ms),
        }],
        liquidations: liquidation_windows(h, now),
    }
}

#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct AtmView {
    pub instrument: String,
    pub expiry_ms: i64,
    pub strike: f64,
    pub index_price: Option<f64>,
    pub underlying_price: Option<f64>,
    pub mark_iv: Option<f64>,
    pub bid_iv: Option<f64>,
    pub ask_iv: Option<f64>,
    pub implied_15m_bp: Option<f64>,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
}
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct ImpliedVol {
    /// Deribit DVOL, 30-day annualized implied volatility in percent.
    pub dvol: Option<f64>,
    pub dvol_implied_15m_bp: Option<f64>,
    pub dvol_source_ms: Option<i64>,
    pub dvol_received_ms: Option<i64>,
    pub atm: Option<AtmView>,
    pub state: String,
}

pub(crate) fn implied_vol_view(h: &HubState, now: i64) -> ImpliedVol {
    let live = h.feed_live("deribit_iv", now);
    let dvol = h.dvol.filter(|_| live);
    ImpliedVol {
        dvol: dvol.map(|d| d.0),
        dvol_implied_15m_bp: dvol.map(|d| implied_15m_bp(d.0)),
        dvol_source_ms: dvol.and_then(|d| d.1),
        dvol_received_ms: dvol.map(|d| d.2),
        atm: h.atm.as_ref().filter(|_| live).map(|a| AtmView {
            instrument: a.instrument.clone(),
            expiry_ms: a.expiry_ms,
            strike: a.strike,
            index_price: a.index_price,
            underlying_price: a.underlying_price,
            mark_iv: a.mark_iv,
            bid_iv: a.bid_iv,
            ask_iv: a.ask_iv,
            implied_15m_bp: a.mark_iv.map(implied_15m_bp),
            source_ms: a.source_ms,
            received_ms: a.received_ms,
        }),
        state: feed_state(h, "deribit_iv", now).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feedhub::{
        DeribitPerp,
        tests_support::{fixture, fixtures},
    };

    fn live(h: &mut HubState, feeds: &[&'static str], now: i64) {
        for f in feeds {
            let s = h.health_mut(f);
            s.state = "live";
            s.last_accepted_ms = Some(now);
            s.connected_since_ms = Some(now - 3_600_000);
        }
    }

    #[test]
    fn arithmetic_premium_implied_move_and_funding() {
        // 45.76 % DVOL: 0.4576 / sqrt(35040) * 1e4 = 24.4459... bp.
        assert!((implied_15m_bp(45.76) - 0.4576 / 35040f64.sqrt() * 1e4).abs() < 1e-12);
        assert!((implied_15m_bp(45.76) - 24.4459).abs() < 1e-3);
        // Coinbase 62830.08, Binance 62917.65 USDT, USDT/USD 0.998635.
        let b = 62917.65 * 0.998635;
        assert!(
            (premium_bp(62830.08, 62917.65, 0.998635) - (62830.08 - b) / b * 1e4).abs() < 1e-12
        );
        assert!(premium_bp(100., 100., 1.).abs() < 1e-12);
        assert!((premium_bp(100.01, 100., 1.) - 1.0).abs() < 1e-9);
        // Hourly 0.00125 % = 1 bp per 8 h; 8-hourly 0.0001 = 1 bp.
        assert!((funding_8h_bp(0.0000125, 1.) - 1.0).abs() < 1e-12);
        assert!((funding_8h_bp(0.0001, 8.) - 1.0).abs() < 1e-12);
        assert_eq!(next_hour(1_795_048_954_222), 1_795_050_000_000);
    }

    #[test]
    fn binance_spot_futures_and_view() {
        let now = 1_795_048_960_000;
        let mut h = HubState::new();
        live(
            &mut h,
            &["binance_spot", "binance_futures", "kraken_fx"],
            now,
        );
        assert_eq!(
            apply_binance_spot(&mut h, &fixture("binance_spot_bookticker"), now),
            Some(None)
        );
        let trade = fixture("binance_spot_aggtrade");
        assert_eq!(
            apply_binance_spot(&mut h, &trade, now),
            Some(Some(1_795_048_954_583))
        );
        let q = h.quotes["binance_spot"];
        assert_eq!((q.bid, q.ask), (63066.0, 63066.01));
        assert_eq!(
            apply_binance_futures(&mut h, &fixture("binance_futures_markprice"), now),
            Some(Some(1_795_048_955_000))
        );
        let p = &h.perps["binance"];
        assert_eq!(
            (p.mark, p.index, p.funding_rate),
            (Some(63039.7), Some(63057.15043478), Some(0.00008133))
        );
        assert_eq!(p.next_funding_ms, Some(1_795_075_200_000));
        // forceOrder: BUY closes a short; 0.047 BTC at average 63115.30.
        let mut fo = fixture("binance_futures_forceorder");
        fo["data"]["o"]["T"] = json!(now - 1000);
        apply_binance_futures(&mut h, &fo, now).unwrap();
        let l = h.liquidations.back().unwrap();
        assert_eq!(
            (l.venue, l.long, l.qty_btc, l.price),
            ("binance", false, 0.047, 63115.3)
        );
        h.quotes.insert(
            "USDT/USD",
            Quote::new(0.99883, 0.99884, None, now - 30_000).unwrap(),
        );
        let cb = Quote::new(63060.0, 63060.02, None, now).unwrap();
        let v = binance_view(&h, now, Some(cb));
        let usdt = (0.99883 + 0.99884) / 2.;
        assert!((v.spot_mid_usd.unwrap() - 63066.005 * usdt).abs() < 1e-9);
        assert!(
            (v.coinbase_premium_bp.unwrap() - premium_bp(63060.01, 63066.005, usdt)).abs() < 1e-9
        );
        assert!((v.perp.rate_8h_bp.unwrap() - 0.8133).abs() < 1e-9);
        // aggTrade m=false: the taker bought 0.01585 BTC, 5.4 s before `now`.
        assert_eq!(
            (v.spot_flow.buy_count, v.spot_flow.buy_btc),
            (1, Some(0.01585))
        );
        assert_eq!(v.spot_flow.sell_btc, Some(0.));
        live(
            &mut h,
            &["binance_spot", "binance_futures", "kraken_fx"],
            now + 40_000,
        );
        let v = binance_view(&h, now + 40_000, Some(cb));
        assert_eq!(v.spot_flow.buy_count, 0, "older than the 30 s window");
    }

    #[test]
    fn bybit_snapshot_delta_merge_and_liquidation_side() {
        let now = 1_795_048_954_000;
        let mut h = HubState::new();
        apply_bybit(&mut h, &fixture("bybit_tickers_snapshot"), now).unwrap();
        apply_bybit(&mut h, &fixture("bybit_tickers_delta"), now + 100).unwrap();
        let p = &h.perps["bybit"];
        assert_eq!((p.funding_rate, p.interval_h), (Some(0.00006883), Some(8.)));
        assert_eq!((p.oi_btc, p.oi_usd), (Some(70894.026), Some(4469024700.39)));
        assert_eq!(
            p.mark,
            Some(63038.1),
            "a delta without markPrice keeps the snapshot's"
        );
        // Recorded allLiquidation (P1): "Buy" = a long position was liquidated.
        let liq = fixture("bybit_all_liquidation");
        let at = 1_795_042_632_757;
        assert_eq!(apply_bybit(&mut h, &liq, at), Some(Some(at)));
        let rows: Vec<_> = h
            .liquidations
            .iter()
            .map(|l| (l.long, l.qty_btc, l.price))
            .collect();
        assert_eq!(rows, [(true, 0.599, 61886.0)]);
        // The same message again (a reconnect replay) adds nothing.
        apply_bybit(&mut h, &liq, at + 1000).unwrap();
        assert_eq!(h.liquidations.last_seq(), 1);
        let mut sell = liq.clone();
        sell["data"][0]["S"] = json!("Sell");
        sell["data"][0]["T"] = json!(at - 10);
        apply_bybit(&mut h, &sell, at).unwrap();
        assert!(!h.liquidations.back().unwrap().long);
    }

    #[test]
    fn okx_funding_oi_mark_and_btc_liquidations_with_contract_values() {
        let now = 1_795_048_964_000;
        let mut h = HubState::new();
        for (id, ct, inv) in okx_contracts(&fixture("okx_instruments_btc")) {
            h.okx_contracts.insert(id, (ct, inv));
        }
        assert_eq!(h.okx_contracts["BTC-USDT-SWAP"], (0.01, false));
        assert_eq!(h.okx_contracts["BTC-USD-SWAP"], (100., true));
        apply_okx(&mut h, &fixture("okx_funding_rate"), now).unwrap();
        apply_okx(&mut h, &fixture("okx_open_interest"), now).unwrap();
        apply_okx(&mut h, &fixture("okx_mark_price"), now).unwrap();
        let p = &h.perps["okx"];
        assert_eq!(p.funding_rate, Some(-0.0000215662251124));
        assert_eq!(p.interval_h, Some(8.));
        assert_eq!(p.next_funding_ms, Some(1_795_075_200_000));
        assert_eq!(p.mark, Some(63031.2));
        assert!((p.oi_btc.unwrap() - 33_114.096_1).abs() < 1e-6);
        // A non-BTC row is ignored; BTC linear and inverse rows convert to BTC.
        assert_eq!(
            apply_okx(&mut h, &fixture("okx_liquidation_other"), now),
            None
        );
        let liq = json!({"arg":{"channel":"liquidation-orders","instType":"SWAP"},"data":[
            {"details":[{"bkLoss":"0","bkPx":"62000","posSide":"long","side":"sell","sz":"30","ts":(now - 2000).to_string()}],"instId":"BTC-USDT-SWAP"},
            {"details":[{"bkLoss":"0","bkPx":"62500","posSide":"net","side":"buy","sz":"1250","ts":(now - 1000).to_string()}],"instId":"BTC-USD-SWAP"}]});
        assert_eq!(apply_okx(&mut h, &liq, now), Some(Some(now - 1000)));
        let rows: Vec<_> = h
            .liquidations
            .iter()
            .map(|l| (l.long, l.qty_btc, l.price))
            .collect();
        assert_eq!(
            rows,
            [(true, 0.3, 62000.), (false, 1250. * 100. / 62500., 62500.)]
        );
    }

    #[test]
    fn hyperliquid_kraken_futures_cryptocom_and_views() {
        let now = 1_795_048_955_000;
        let mut h = HubState::new();
        let feeds = [
            "bybit",
            "okx",
            "hyperliquid",
            "kraken_futures",
            "cryptocom_perp",
            "binance_futures",
        ];
        live(&mut h, &feeds, now);
        apply_hyperliquid_btc(&mut h, &fixture("hyperliquid_btc_ctx"), now).unwrap();
        let p = &h.perps["hyperliquid"];
        assert_eq!(
            (p.funding_rate, p.interval_h, p.oi_btc),
            (Some(0.0000123483), Some(1.), Some(38046.4713799999))
        );
        apply_kraken_futures(&mut h, &fixture("kraken_futures_ticker"), now).unwrap();
        let p = &h.perps["kraken_futures"];
        assert_eq!(
            (p.funding_rate, p.interval_h, p.next_funding_ms),
            (Some(8.2476625e-6), Some(1.), Some(1_795_050_000_000))
        );
        assert_eq!(p.oi_btc, Some(2401.0004));
        // Ordinary fills are not liquidations; a liquidation fill with a taker sell closes a long.
        assert_eq!(
            apply_kraken_futures(&mut h, &fixture("kraken_futures_trade"), now),
            Some(Some(1_795_048_957_316))
        );
        assert_eq!(h.liquidations.last_seq(), 0);
        let mut t = fixture("kraken_futures_trade");
        t["type"] = json!("partialLiquidation");
        t["side"] = json!("sell");
        t["time"] = json!(now - 100);
        apply_kraken_futures(&mut h, &t, now).unwrap();
        let l = h.liquidations.back().unwrap();
        assert_eq!(
            (l.venue, l.long, l.qty_btc),
            ("kraken_futures", true, 0.0004)
        );
        for f in ["cryptocom_perp_ticker", "cryptocom_perp_funding"] {
            apply_cryptocom_perp(&mut h, &fixture(f), now).unwrap();
        }
        let p = &h.perps["cryptocom"];
        assert_eq!(
            (p.oi_btc, p.funding_rate, p.interval_h),
            (Some(6108.0504), Some(0.000008869), Some(1.))
        );
        // Open interest history: 15 minutes of samples give a 15 m change.
        for s in 0..=900 {
            let t = now + s * 1000;
            for venue in ["bybit", "okx", "hyperliquid", "kraken_futures", "cryptocom"] {
                if let Some(p) = h.perps.get_mut(venue) {
                    p.oi_received_ms = Some(t);
                    if venue == "hyperliquid" {
                        p.oi_btc = Some(38000. + s as f64);
                    }
                }
            }
            sample_open_interest(&mut h, t);
        }
        let end = now + 900_000;
        live(&mut h, &feeds, end);
        let inputs = EngineInputs {
            coinbase: None,
            deribit_perp: Some(DeribitPerp {
                funding_8h: Some(0.0000197),
                oi_usd: Some(7.26e8),
                mark: Some(62463.76),
                index: Some(62450.71),
                source_ms: Some(end),
                received_ms: Some(end),
            }),
        };
        let d = derivatives_view(&h, end, &inputs);
        let hl = d
            .open_interest
            .iter()
            .find(|r| r.venue == "hyperliquid")
            .unwrap();
        assert_eq!(hl.change_15m_btc, Some(900.));
        assert!((hl.change_15m_pct.unwrap() - 900. / 38000. * 100.).abs() < 1e-9);
        assert!((hl.history_seconds - 900.).abs() < 1e-9);
        let names: Vec<_> = d.funding.iter().map(|f| f.venue).collect();
        assert_eq!(
            names,
            [
                "binance",
                "bybit",
                "okx",
                "hyperliquid",
                "kraken_futures",
                "cryptocom",
                "deribit"
            ]
        );
        let der = d.funding.last().unwrap();
        assert!((der.rate_8h_bp.unwrap() - 0.197).abs() < 1e-9);
        assert_eq!(d.open_interest_delayed[0].delay_hours, 8);
        // The Kraken liquidation 100 ms before `now` is 900.1 s old at `end`: outside 15 m.
        assert_eq!(d.liquidations[2].long_count, 0);
        let d = derivatives_view(&h, now + 1000, &inputs);
        let w = &d.liquidations[0];
        assert_eq!((w.seconds, w.long_count), (60, 1));
        assert!((w.long_usd - 0.0004 * 62998.0).abs() < 1e-9);
    }

    #[test]
    fn deribit_dvol_option_chain_and_atm_pick() {
        let now = 1_795_048_955_000;
        let mut h = HubState::new();
        live(&mut h, &["deribit_iv"], now);
        apply_deribit(&mut h, &fixture("deribit_dvol"), now).unwrap();
        apply_deribit(&mut h, &fixture("deribit_index"), now).unwrap();
        assert_eq!(h.dvol.map(|d| d.0), Some(45.74));
        let chain = option_chain(&fixtures("deribit_instruments_sample"), now);
        assert!(!chain.is_empty() && chain.iter().all(|i| i.expiry_ms > now));
        let pick = pick_atm(&chain, 62995.37, now).unwrap();
        let nearest = chain.iter().map(|i| i.expiry_ms).min().unwrap();
        assert_eq!(pick.expiry_ms, nearest);
        let best = chain
            .iter()
            .filter(|i| i.expiry_ms == nearest)
            .map(|i| (i.strike - 62995.37).abs())
            .fold(f64::INFINITY, f64::min);
        assert_eq!((pick.strike - 62995.37).abs(), best);
        h.atm = Some(AtmState {
            instrument: "BTC-19NOV26-63000-C".into(),
            expiry_ms: nearest,
            strike: 63000.,
            ..AtmState::default()
        });
        apply_deribit(&mut h, &fixture("deribit_option_ticker"), now).unwrap();
        let v = implied_vol_view(&h, now);
        assert!((v.dvol_implied_15m_bp.unwrap() - implied_15m_bp(45.74)).abs() < 1e-12);
        let atm = v.atm.unwrap();
        let iv = atm.mark_iv.unwrap();
        assert!((atm.implied_15m_bp.unwrap() - implied_15m_bp(iv)).abs() < 1e-12);
    }
}
