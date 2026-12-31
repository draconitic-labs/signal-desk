//! Live macro reads: Hyperliquid xyz perpetuals on the S&P 500, a Nasdaq-100
//! style index and gold; Kraken fiat FX quotes; Kraken PAXG/USD (gold token).
//! The same Kraken socket carries USDT/USD for the Binance conversion.
//! Kraken USD/JPY is left out (its book was 252 bp wide in P2); no dollar-index
//! composite is built because JPY and SEK are not available.
use crate::{
    feedhub::{HistPoint, HlCtx, Hub, HubState, Quote, num, value_ago},
    wsfeed::{self, Feed, Keepalive, Spec, Step},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::VecDeque;

/// (coin, label).
pub(crate) const HL_COINS: [(&str, &str); 3] = [
    ("xyz:SP500", "Hyperliquid xyz:SP500 perpetual (S&P 500)"),
    (
        "xyz:XYZ100",
        "Hyperliquid xyz:XYZ100 perpetual (Nasdaq-100 style index)",
    ),
    ("xyz:GOLD", "Hyperliquid xyz:GOLD perpetual (gold)"),
];
pub(crate) const FX_PAIRS: [&str; 5] = ["EUR/USD", "GBP/USD", "USD/CAD", "USD/CHF", "AUD/USD"];
pub(crate) const GOLD_PAIR: &str = "PAXG/USD";
/// Every symbol on the Kraken socket.
pub(crate) const KRAKEN_SYMBOLS: [&str; 7] = [
    "USDT/USD", "EUR/USD", "GBP/USD", "USD/CAD", "USD/CHF", "AUD/USD", "PAXG/USD",
];
const KEEP_MS: i64 = 65 * 60_000;
/// A reference point must lie within this long before the 15 or 60 minute mark
/// (1-minute candle closes are 60 s apart).
const SLACK_MS: i64 = 60_000;

fn kraken_key(symbol: &str) -> Option<&'static str> {
    KRAKEN_SYMBOLS.iter().copied().find(|s| *s == symbol)
}
fn hl_key(coin: &str) -> Option<&'static str> {
    HL_COINS.iter().map(|(c, _)| *c).find(|c| *c == coin)
}

/// Kraken v2 `ticker` (snapshot and updates, one row per symbol).
pub(crate) fn apply_kraken_ticker(h: &mut HubState, v: &Value, now: i64) -> Option<Option<i64>> {
    if v["channel"] != "ticker" {
        return None;
    }
    let mut newest = None;
    for d in v["data"].as_array()? {
        let Some(key) = d["symbol"].as_str().and_then(kraken_key) else {
            continue;
        };
        let source = chrono::DateTime::parse_from_rfc3339(d["timestamp"].as_str().unwrap_or(""))
            .ok()
            .map(|t| t.timestamp_millis());
        if let Some(q) = Quote::new(
            num(&d["bid"]).unwrap_or(0.),
            num(&d["ask"]).unwrap_or(0.),
            source,
            now,
        ) {
            h.quotes.insert(key, q);
            newest = newest.max(Some(source));
        }
    }
    newest
}

/// Hyperliquid `activeAssetCtx` for one of the xyz coins.
pub(crate) fn apply_hl_xyz(h: &mut HubState, v: &Value, now: i64) -> Option<Option<i64>> {
    if v["channel"] != "activeAssetCtx" {
        return None;
    }
    let key = hl_key(v["data"]["coin"].as_str()?)?;
    let c = &v["data"]["ctx"];
    h.hl_macro.insert(
        key,
        HlCtx {
            mark: num(&c["markPx"]),
            oracle: num(&c["oraclePx"]),
            prev_day_px: num(&c["prevDayPx"]),
            day_ntl_vlm: num(&c["dayNtlVlm"]),
            received_ms: Some(now),
        },
    );
    Some(None)
}

/// `candleSnapshot` (1m) closes as history points at each candle's close time.
pub(crate) fn candle_points(v: &Value) -> Vec<HistPoint> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            Some(HistPoint {
                ts: crate::feedhub::int(&c["T"])? + 1,
                v: num(&c["c"])?,
                candle: true,
            })
        })
        .collect()
}

/// Merges start-up candle closes under the live history, oldest first.
pub(crate) fn merge_candles(hist: &mut VecDeque<HistPoint>, candles: Vec<HistPoint>) {
    let first_live = hist.iter().find(|p| !p.candle).map(|p| p.ts);
    let mut merged: Vec<HistPoint> = candles
        .into_iter()
        .filter(|c| first_live.is_none_or(|t| c.ts < t))
        .collect();
    merged.extend(hist.iter().filter(|p| !p.candle).copied());
    merged.sort_by_key(|p| p.ts);
    merged.dedup_by_key(|p| p.ts);
    *hist = merged.into();
}

pub(crate) fn sample_history(h: &mut HubState, now: i64) {
    let hl_live = h.feed_live("hyperliquid_xyz", now);
    let mut points: Vec<(&'static str, f64)> = Vec::new();
    for (coin, _) in HL_COINS {
        if let Some(mark) = h
            .hl_macro
            .get(coin)
            .filter(|c| hl_live && c.received_ms.is_some_and(|t| now - t <= 10_000))
            .and_then(|c| c.mark)
        {
            points.push((coin, mark));
        }
    }
    let fx_live = h.feed_live("kraken_fx", now);
    for pair in FX_PAIRS.iter().chain([&GOLD_PAIR]) {
        if let Some(q) = h.quotes.get(pair).filter(|_| fx_live) {
            points.push((pair, q.mid()));
        }
    }
    for (key, v) in points {
        let hist = h.macro_history.entry(key).or_default();
        hist.push_back(HistPoint {
            ts: now,
            v,
            candle: false,
        });
    }
    for hist in h.macro_history.values_mut() {
        while hist.front().is_some_and(|p| p.ts < now - KEEP_MS) {
            hist.pop_front();
        }
    }
}

struct Apply(fn(&mut HubState, &Value, i64) -> Option<Option<i64>>);
impl Feed for Apply {
    fn on_text(&mut self, hub: &Hub, text: &str, now: i64) -> Step {
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return Step::default();
        };
        match hub.with(|h| (self.0)(h, &v, now)) {
            Some(source) => Step::data(source),
            None => Step::default(),
        }
    }
}

/// One-minute candle closes for the last 70 minutes, so the 15 and 60 minute
/// changes exist from start-up. Three attempts, 30 s apart.
async fn hl_bootstrap(hub: Hub) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
    else {
        return;
    };
    for (coin, _) in HL_COINS {
        for attempt in 0..3 {
            if hub.stopped() {
                return;
            }
            let now = crate::now_ms();
            let body = json!({"type":"candleSnapshot","req":{"coin":coin,"interval":"1m","startTime":now - 70 * 60_000,"endTime":now}});
            let result = async {
                let r = client
                    .post("https://api.hyperliquid.xyz/info")
                    .json(&body)
                    .send()
                    .await
                    .map_err(|e| format!("request failed: {e}"))?;
                if !r.status().is_success() {
                    return Err(format!("HTTP {}", r.status()));
                }
                r.json::<Value>().await.map_err(|e| format!("body: {e}"))
            }
            .await;
            match result.map(|v| candle_points(&v)) {
                Ok(points) if !points.is_empty() => {
                    hub.with(|h| merge_candles(h.macro_history.entry(coin).or_default(), points));
                    break;
                }
                other => {
                    let e = other.err().unwrap_or_else(|| "no candles".into());
                    hub.with(|h| {
                        let s = h.health_mut("hyperliquid_xyz");
                        s.last_error =
                            Some(format!("candles {coin} (attempt {}): {e}", attempt + 1));
                        s.last_error_ms = Some(crate::now_ms());
                    });
                    hub.pause(30_000).await;
                }
            }
        }
    }
}

pub(crate) async fn run(hub: Hub) {
    let kraken = Spec {
        id: "kraken_fx",
        url: "wss://ws.kraken.com/v2".into(),
        subscribe: vec![json!({"method":"subscribe","params":{"channel":"ticker","symbol":KRAKEN_SYMBOLS,"event_trigger":"bbo","snapshot":true}}).to_string()],
        subscribe_delay_ms: 0,
        keepalive: Keepalive::WsPing(30),
        idle_ms: 60_000,
    };
    let hl = Spec {
        id: "hyperliquid_xyz",
        url: "wss://api.hyperliquid.xyz/ws".into(),
        subscribe: HL_COINS
            .iter()
            .map(|(c, _)| {
                json!({"method":"subscribe","subscription":{"type":"activeAssetCtx","coin":c}})
                    .to_string()
            })
            .collect(),
        subscribe_delay_ms: 0,
        keepalive: Keepalive::Text(30, r#"{"method":"ping"}"#),
        idle_ms: 30_000,
    };
    tokio::join!(
        wsfeed::run(hub.clone(), kraken, Apply(apply_kraken_ticker)),
        wsfeed::run(hub.clone(), hl, Apply(apply_hl_xyz)),
        Box::pin(hl_bootstrap(hub)),
    );
}

#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct HlMacroRow {
    pub coin: &'static str,
    pub label: &'static str,
    pub mark: Option<f64>,
    pub oracle: Option<f64>,
    pub change_15m_pct: Option<f64>,
    pub change_60m_pct: Option<f64>,
    /// "mark" for a live reference, "candle_close" for a start-up candle close.
    pub reference_15m: Option<&'static str>,
    pub reference_60m: Option<&'static str>,
    pub volume_24h_usd: Option<f64>,
    pub prev_day_px: Option<f64>,
    pub received_ms: Option<i64>,
    pub state: String,
}
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct FxRow {
    pub pair: &'static str,
    pub label: String,
    pub bid: Option<f64>,
    pub ask: Option<f64>,
    pub mid: Option<f64>,
    pub spread_bp: Option<f64>,
    pub change_15m_bp: Option<f64>,
    pub change_60m_bp: Option<f64>,
    pub history_seconds: f64,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
    pub state: String,
}
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct MacroView {
    pub hyperliquid: Vec<HlMacroRow>,
    pub fx: Vec<FxRow>,
    pub gold: FxRow,
}

fn state(h: &HubState, feed: &str, now: i64) -> String {
    match h.health.get(feed) {
        Some(s) if s.state == "live" && !h.feed_live(feed, now) => "stale".into(),
        Some(s) => s.state.into(),
        None => "unavailable".into(),
    }
}

fn fx_row(h: &HubState, pair: &'static str, label: String, now: i64) -> FxRow {
    let q = h
        .quotes
        .get(pair)
        .filter(|_| h.feed_live("kraken_fx", now))
        .copied();
    let empty = VecDeque::new();
    let hist = h.macro_history.get(pair).unwrap_or(&empty);
    let mid = q.map(|q| q.mid());
    let change = |ago| {
        mid.zip(value_ago(hist, now, ago, SLACK_MS))
            .map(|(m, a)| (m / a.v - 1.) * 10_000.)
    };
    FxRow {
        pair,
        label,
        bid: q.map(|q| q.bid),
        ask: q.map(|q| q.ask),
        mid,
        spread_bp: q.map(|q| q.spread_bp()),
        change_15m_bp: change(15 * 60_000),
        change_60m_bp: change(60 * 60_000),
        history_seconds: hist
            .front()
            .map_or(0., |p| (now - p.ts).max(0) as f64 / 1000.),
        source_ms: q.and_then(|q| q.source_ms),
        received_ms: q.map(|q| q.received_ms),
        state: state(h, "kraken_fx", now),
    }
}

pub(crate) fn macro_view(h: &HubState, now: i64) -> MacroView {
    let live = h.feed_live("hyperliquid_xyz", now);
    let empty = VecDeque::new();
    let hyperliquid = HL_COINS
        .iter()
        .map(|(coin, label)| {
            let c = h
                .hl_macro
                .get(coin)
                .filter(|c| live && c.received_ms.is_some_and(|t| now - t <= 10_000));
            let mark = c.and_then(|c| c.mark);
            let hist = h.macro_history.get(coin).unwrap_or(&empty);
            let reference = |ago| value_ago(hist, now, ago, SLACK_MS);
            let (r15, r60) = (reference(15 * 60_000), reference(60 * 60_000));
            let kind = |p: HistPoint| if p.candle { "candle_close" } else { "mark" };
            HlMacroRow {
                coin,
                label,
                mark,
                oracle: c.and_then(|c| c.oracle),
                change_15m_pct: mark.zip(r15).map(|(m, a)| (m / a.v - 1.) * 100.),
                change_60m_pct: mark.zip(r60).map(|(m, a)| (m / a.v - 1.) * 100.),
                reference_15m: r15.filter(|_| mark.is_some()).map(kind),
                reference_60m: r60.filter(|_| mark.is_some()).map(kind),
                volume_24h_usd: c.and_then(|c| c.day_ntl_vlm),
                prev_day_px: c.and_then(|c| c.prev_day_px),
                received_ms: c.and_then(|c| c.received_ms),
                state: state(h, "hyperliquid_xyz", now),
            }
        })
        .collect();
    MacroView {
        hyperliquid,
        fx: FX_PAIRS
            .iter()
            .map(|p| fx_row(h, p, format!("Kraken {p}"), now))
            .collect(),
        gold: fx_row(h, GOLD_PAIR, "Kraken PAXG/USD (gold token)".into(), now),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feedhub::tests_support::{fixture, fixtures};

    #[test]
    fn kraken_fx_hyperliquid_xyz_and_changes() {
        let now = 1_795_048_960_000;
        let mut h = HubState::new();
        for f in ["kraken_fx", "hyperliquid_xyz"] {
            let s = h.health_mut(f);
            s.state = "live";
            s.last_accepted_ms = Some(now);
        }
        for f in [
            "kraken_ticker_eurusd",
            "kraken_ticker_paxg",
            "kraken_ticker_usdt_snapshot",
        ] {
            assert!(
                apply_kraken_ticker(&mut h, &fixture(f), now).is_some(),
                "{f}"
            );
        }
        let e = h.quotes["EUR/USD"];
        assert_eq!((e.bid, e.ask), (1.09693, 1.09695));
        assert_eq!(h.quotes["PAXG/USD"].bid, 3740.90);
        assert_eq!(h.quotes["USDT/USD"].ask, 0.99884);
        // Heartbeats and subscription acks are not data.
        assert!(apply_kraken_ticker(&mut h, &json!({"channel":"heartbeat"}), now).is_none());
        assert!(apply_hl_xyz(&mut h, &fixture("hyperliquid_xyz_sp500_ctx"), now).is_some());
        assert_eq!(h.hl_macro["xyz:SP500"].mark, Some(7375.1));
        // Start-up candles reach back 60 minutes; the live mark then moves.
        let candles = candle_points(&fixtures("hyperliquid_candles_sp500"));
        assert!(!candles.is_empty() && candles.iter().all(|p| p.candle));
        let mut hist = VecDeque::new();
        merge_candles(
            &mut hist,
            (0..=70)
                .map(|m| HistPoint {
                    ts: now - (70 - m) * 60_000,
                    v: 7300. + m as f64,
                    candle: true,
                })
                .collect(),
        );
        h.macro_history.insert("xyz:SP500", hist);
        sample_history(&mut h, now);
        let v = macro_view(&h, now);
        let sp = &v.hyperliquid[0];
        assert_eq!(sp.label, "Hyperliquid xyz:SP500 perpetual (S&P 500)");
        // Reference 60 min ago is the candle close 7310; 15 min ago 7355.
        assert!((sp.change_60m_pct.unwrap() - (7375.1 / 7310. - 1.) * 100.).abs() < 1e-9);
        assert!((sp.change_15m_pct.unwrap() - (7375.1 / 7355. - 1.) * 100.).abs() < 1e-9);
        assert_eq!(sp.reference_60m, Some("candle_close"));
        assert!((sp.volume_24h_usd.unwrap() - 321_193_866.179_2).abs() < 1e-3);
        // FX: no history yet, so no changes; spreads are raw.
        let eur = &v.fx[0];
        assert_eq!(eur.label, "Kraken EUR/USD");
        assert_eq!(eur.change_15m_bp, None);
        assert!((eur.spread_bp.unwrap() - 0.00002 / 1.09694 * 1e4).abs() < 1e-9);
        // 15 minutes of live samples give the 15 m change in bp.
        let mut t = now;
        for s in 1..=900 {
            t = now + s * 1000;
            for f in ["kraken_fx", "hyperliquid_xyz"] {
                h.health_mut(f).last_accepted_ms = Some(t);
            }
            if s == 900 {
                h.quotes
                    .insert("EUR/USD", Quote::new(1.09803, 1.09805, None, t).unwrap());
            }
            h.hl_macro.get_mut("xyz:SP500").unwrap().received_ms = Some(t);
            sample_history(&mut h, t);
        }
        let v = macro_view(&h, t);
        assert!((v.fx[0].change_15m_bp.unwrap() - (1.09804 / 1.09694 - 1.) * 1e4).abs() < 1e-9);
        assert_eq!(v.hyperliquid[0].reference_15m, Some("mark"));
        assert_eq!(v.gold.pair, "PAXG/USD");
    }
}
