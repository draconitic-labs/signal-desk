//! Other Kalshi markets (S13): the eight other 15-minute coins with their CF
//! indices, the coin race, the BTC hourly/daily ladders and Kalshi's 15-minute
//! macro series with their Pyth underlyings. Quotes arrive on the `ticker`
//! channel of the authenticated socket that carries BRTI; strikes come from
//! REST and from `market_lifecycle_v2` on the market socket.
use crate::{fixed, number, price, timestamp};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Command ids of this module on the benchmark socket start here, so replies
/// and errors are told apart from the BRTI subscriptions (ids 1 and 2).
pub(crate) const ID_BASE: u64 = 1_000_000;
const INDEX_ID: u64 = ID_BASE + 1;
const PYTH_ID: u64 = ID_BASE + 2;
pub(crate) const WINDOW_MS: i64 = 900_000;
/// Ladder rungs sent on each side of BRTI, and rungs kept subscribed.
const LADDER_SIDE: usize = 6;
const LADDER_KEEP: usize = 10;

pub(crate) struct Coin {
    pub coin: &'static str,
    pub series: &'static str,
    pub index: &'static str,
}
pub(crate) const COINS: [Coin; 8] = [
    Coin {
        coin: "ETH",
        series: "KXETH15M",
        index: "ETHUSD_RTI",
    },
    Coin {
        coin: "SOL",
        series: "KXSOL15M",
        index: "SOLUSD_RTI",
    },
    Coin {
        coin: "XRP",
        series: "KXXRP15M",
        index: "XRPUSD_RTI",
    },
    Coin {
        coin: "DOGE",
        series: "KXDOGE15M",
        index: "DOGEUSD_RTI",
    },
    Coin {
        coin: "BNB",
        series: "KXBNB15M",
        index: "BNBUSD_RTI",
    },
    Coin {
        coin: "HYPE",
        series: "KXHYPE15M",
        index: "HYPEUSD_RTI",
    },
    Coin {
        coin: "NEAR",
        series: "KXNEAR15M",
        index: "NEARUSD_RTI",
    },
    Coin {
        coin: "ZEC",
        series: "KXZEC15M",
        index: "ZECUSD_RTI",
    },
];
pub(crate) const LEAD: &str = "KXCRYPTOLEAD15M";
pub(crate) struct MacroSeries {
    pub series: &'static str,
    pub label: &'static str,
    /// The Pyth symbol the series settles on (its `settlement_sources`), when
    /// Kalshi's `pyth_value` channel carries one.
    pub pyth: Option<&'static str>,
}
pub(crate) const MACROS: [MacroSeries; 16] = [
    MacroSeries {
        series: "KXGOLD15M",
        label: "Gold",
        pyth: Some("Metal.Index.1OZGOLD/USD"),
    },
    MacroSeries {
        series: "KXSILVER15M",
        label: "Silver",
        pyth: Some("Metal.Index.SILVER/USD"),
    },
    MacroSeries {
        series: "KXWTI15M",
        label: "WTI",
        pyth: Some("Commodities.Index.PYTHOIL/USD"),
    },
    MacroSeries {
        series: "KXBRENT15M",
        label: "Brent",
        pyth: Some("Commodities.Index.BRENT/USD"),
    },
    MacroSeries {
        series: "KXCOPPER15M",
        label: "Copper",
        pyth: Some("Commodities.Index.CU/USD"),
    },
    MacroSeries {
        series: "KXNATGAS15M",
        label: "Natural gas",
        pyth: Some("Commodities.Index.NATGAS/USD"),
    },
    MacroSeries {
        series: "KXEURUSD15M",
        label: "EUR/USD",
        pyth: Some("FX.EUR/USD"),
    },
    MacroSeries {
        series: "KXGBPUSD15M",
        label: "GBP/USD",
        pyth: Some("FX.GBP/USD"),
    },
    MacroSeries {
        series: "KXAUDUSD15M",
        label: "AUD/USD",
        pyth: Some("FX.AUD/USD"),
    },
    MacroSeries {
        series: "KXUSDCAD15M",
        label: "USD/CAD",
        pyth: Some("FX.USD/CAD"),
    },
    MacroSeries {
        series: "KXUSDJPY15M",
        label: "USD/JPY",
        pyth: Some("FX.USD/JPY"),
    },
    MacroSeries {
        series: "KXINX15M",
        label: "S&P 500",
        pyth: None,
    },
    MacroSeries {
        series: "KX10YRRATE15M",
        label: "US 10y yield",
        pyth: Some("InterestRate.US10Y"),
    },
    MacroSeries {
        series: "KX2YRRATE15M",
        label: "US 2y yield",
        pyth: Some("InterestRate.US2Y"),
    },
    MacroSeries {
        series: "KX5YRRATE15M",
        label: "US 5y yield",
        pyth: Some("InterestRate.US5Y"),
    },
    MacroSeries {
        series: "KX30YRRATE15M",
        label: "US 30y yield",
        pyth: Some("InterestRate.US30Y"),
    },
];
pub(crate) const LADDERS: [&str; 2] = ["KXBTCD", "KXBTC"];

/// Every 15-minute series this module follows.
pub(crate) fn fifteen_minute_series() -> impl Iterator<Item = &'static str> {
    COINS
        .iter()
        .map(|c| c.series)
        .chain(std::iter::once(LEAD))
        .chain(MACROS.iter().map(|m| m.series))
}

/// The 15-minute grid close after `now`: every 15m series closes on it.
pub(crate) fn grid_close(now: i64) -> i64 {
    (now.div_euclid(WINDOW_MS) + 1) * WINDOW_MS
}
/// The first top-of-hour close at or after `close`.
pub(crate) fn hour_close(close: i64) -> i64 {
    (close + 3_600_000 - 1).div_euclid(3_600_000) * 3_600_000
}
/// Hourly ladder event ticker: SERIES-YYMONDDHH of the close in US Eastern time.
pub(crate) fn hourly_event(series: &str, close_ms: i64) -> String {
    let utc = chrono::DateTime::from_timestamp_millis(close_ms).unwrap_or_default();
    let local = utc.naive_utc() + chrono::Duration::hours(crate::eastern_offset_hours(utc));
    format!(
        "{series}-{}",
        local.format("%y%b%d%H").to_string().to_ascii_uppercase()
    )
}

/// One market of a followed series, from REST and lifecycle frames.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Mkt {
    pub ticker: String,
    pub event: String,
    pub open_ms: i64,
    pub close_ms: i64,
    pub status: String,
    pub strike: Option<f64>,
    pub cap: Option<f64>,
    pub strike_type: String,
    /// "rest" or "websocket" (market_lifecycle_v2 metadata_updated).
    pub strike_source: Option<&'static str>,
    pub decimals: Option<u32>,
    /// custom_strike.Cryptocurrency for the coin race.
    pub label: Option<String>,
}
pub(crate) fn parse_mkt(v: &Value) -> Option<Mkt> {
    let ticker = v["ticker"].as_str()?;
    if !ticker
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return None;
    }
    let strike = number(&v["custom_strike"]["floor_strike"]).or_else(|| number(&v["floor_strike"]));
    let rd = &v["custom_strike"]["round_digits"];
    Some(Mkt {
        ticker: ticker.into(),
        event: v["event_ticker"].as_str().unwrap_or("").into(),
        open_ms: timestamp(&v["open_time"])?,
        close_ms: timestamp(&v["close_time"])?,
        status: v["status"].as_str().unwrap_or("").into(),
        strike,
        cap: number(&v["cap_strike"]),
        strike_type: v["strike_type"].as_str().unwrap_or("").into(),
        strike_source: strike.map(|_| "rest"),
        decimals: rd
            .as_str()
            .and_then(|d| d.parse().ok())
            .or_else(|| rd.as_u64().map(|d| d as u32)),
        label: v["custom_strike"]["Cryptocurrency"]
            .as_str()
            .map(str::to_owned),
    })
}

/// Best YES bid/ask in 1e-4 USD (absent sides are None) and sizes in 1e-2 contracts.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Quote {
    pub bid_e4: Option<i64>,
    pub ask_e4: Option<i64>,
    pub bid_size_c: Option<i64>,
    pub ask_size_c: Option<i64>,
    /// Kalshi's `ts_ms` for ticker frames; None for REST.
    pub ts_ms: Option<i64>,
    pub received_ms: i64,
    /// "ws" (ticker channel) or "rest".
    pub source: &'static str,
}
fn quote_from(v: &Value, ts_ms: Option<i64>, received_ms: i64, source: &'static str) -> Quote {
    // Kalshi reports an empty bid as 0 and an empty ask as 0 or 1.
    let bid = price(&v["yes_bid_dollars"]).filter(|p| *p > 0);
    let ask = price(&v["yes_ask_dollars"]).filter(|p| *p > 0 && *p < 10_000);
    Quote {
        bid_e4: bid,
        ask_e4: ask,
        bid_size_c: bid.and(fixed(&v["yes_bid_size_fp"], 2)),
        ask_size_c: ask.and(fixed(&v["yes_ask_size_fp"], 2)),
        ts_ms,
        received_ms,
        source,
    }
}

/// A CF index or Pyth value: exact 1e-8 units and the source time.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tick {
    pub value_e8: i64,
    pub ts_ms: i64,
    pub received_ms: i64,
}

#[derive(Default)]
pub(crate) struct Settled {
    pub ticker: String,
    pub close_ms: i64,
    pub strike: Option<f64>,
    pub settlement: Option<f64>,
    pub result: Option<String>,
}

/// Markets of one series by close time (the current and the next window).
#[derive(Default)]
pub(crate) struct Slot {
    pub by_close: BTreeMap<i64, Vec<Mkt>>,
    pub last_settled: Option<Settled>,
    /// Last per-series settled-list read (start-up only, for series that did
    /// not trade in the window before).
    pub settled_attempt_ms: i64,
}

/// REST bookkeeping of one read target.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fetch {
    pub attempt_ms: i64,
    pub ok_ms: Option<i64>,
    /// A settlement read found a followed market not yet settled.
    pub pending: bool,
}

/// The followed series of a market object: its event ticker up to the first '-'.
pub(crate) fn series_of(v: &Value) -> Option<&str> {
    v["event_ticker"].as_str()?.split('-').next()
}

#[derive(Default, Serialize, Clone)]
pub(crate) struct MoreDiagnostics {
    pub ticker_frames: u64,
    pub index_frames: u64,
    pub pyth_frames: u64,
    pub lifecycle_updates: u64,
    pub subscribe_commands: u64,
    pub subscribed_markets: usize,
    pub ws_errors: u64,
    pub last_ws_error: Option<String>,
    pub rest_requests: u64,
    pub rest_errors: u64,
    pub last_rest_error: Option<String>,
}

#[derive(Default)]
pub(crate) struct More {
    pub slots: BTreeMap<&'static str, Slot>,
    pub ladders: BTreeMap<&'static str, Slot>,
    pub quotes: HashMap<String, Quote>,
    pub index: HashMap<String, Tick>,
    pub pyth: HashMap<String, Tick>,
    /// Reads by ticker list of the next window's markets, by close.
    pub windows: BTreeMap<i64, Fetch>,
    /// Reads of a closed window's macro markets for their settlements, by close.
    pub settles: BTreeMap<i64, Fetch>,
    /// Event reads (15m series and ladders), by series and close.
    pub reads: BTreeMap<(&'static str, i64), Fetch>,
    /// Followed macro tickers of windows that have closed, by close.
    pub closed: BTreeMap<i64, Vec<String>>,
    /// Last re-read of current markets still without a strike.
    pub strike_read_ms: i64,
    pub diag: MoreDiagnostics,
    /// `diag` as last copied for the section (every 10 s), so the section
    /// does not change with every frame.
    pub diag_shown: MoreDiagnostics,
}

fn cents(e4: Option<i64>) -> Option<f64> {
    e4.map(|p| p as f64 / 100.)
}
fn round(x: f64, digits: i32) -> f64 {
    let p = 10_f64.powi(digits);
    (x * p).round() / p
}

impl More {
    pub(crate) fn current(&self, series: &str, close: i64) -> &[Mkt] {
        self.slots
            .get(series)
            .and_then(|s| s.by_close.get(&close))
            .map_or(&[], Vec::as_slice)
    }
    /// Stores REST markets for one series and close; quotes seed the table
    /// until the ticker channel reports.
    pub(crate) fn put_markets(
        &mut self,
        series: &'static str,
        close: i64,
        markets: Vec<Mkt>,
        raw: &[Value],
        received_ms: i64,
        ladder: bool,
    ) {
        for v in raw {
            if let Some(t) = v["ticker"].as_str()
                && self.quotes.get(t).is_none_or(|q| q.source == "rest")
            {
                self.quotes
                    .insert(t.into(), quote_from(v, None, received_ms, "rest"));
            }
        }
        let slot = if ladder {
            self.ladders.entry(series).or_default()
        } else {
            self.slots.entry(series).or_default()
        };
        // A websocket strike is newer than a cached REST reply without one.
        let old = slot.by_close.get(&close).cloned().unwrap_or_default();
        let merged = markets
            .into_iter()
            .map(|mut m| {
                if let Some(o) = old.iter().find(|o| o.ticker == m.ticker) {
                    // REST repeating a strike the lifecycle frame already gave
                    // keeps the first source.
                    if m.strike.is_none() && o.strike.is_some() || m.strike == o.strike {
                        m.strike = o.strike;
                        m.strike_source = o.strike_source.or(m.strike_source);
                        m.decimals = m.decimals.or(o.decimals);
                    }
                    if o.status != m.status
                        && matches!(m.status.as_str(), "initialized" | "unopened")
                    {
                        m.status = o.status.clone();
                    }
                }
                m
            })
            .collect();
        slot.by_close.insert(close, merged);
    }
    /// Stores a REST reply of markets of followed 15m series, per series and
    /// close. Returns the series it held.
    pub(crate) fn put_list(&mut self, list: &[Value], received_ms: i64) -> BTreeSet<&'static str> {
        type Group = (Vec<Mkt>, Vec<Value>);
        let mut groups: BTreeMap<(&'static str, i64), Group> = BTreeMap::new();
        for v in list {
            let Some(series) = fifteen_minute_series().find(|s| series_of(v) == Some(*s)) else {
                continue;
            };
            if let Some(m) = parse_mkt(v) {
                let e = groups.entry((series, m.close_ms)).or_default();
                e.0.push(m);
                e.1.push(v.clone());
            }
        }
        let mut held = BTreeSet::new();
        for ((series, close), (mk, raw)) in groups {
            held.insert(series);
            self.put_markets(series, close, mk, &raw, received_ms, false);
        }
        held
    }
    /// The next window's tickers, from each current market's ticker: the event
    /// is SERIES-YYMONDDHHMM of the next close (US Eastern). A suffix equal to
    /// the close minute may be the minute (coins, metals) or a fixed suffix
    /// that happens to match (FX "-30" at a :30 close), so both are asked for;
    /// another suffix is kept (FX, coin-race coins). Also returns the series
    /// with no current market.
    pub(crate) fn next_tickers(&self, close: i64) -> (Vec<String>, Vec<&'static str>) {
        let next = close + WINDOW_MS;
        let minute = |c: i64| {
            let u = chrono::DateTime::from_timestamp_millis(c).unwrap_or_default();
            (u.naive_utc() + chrono::Duration::hours(crate::eastern_offset_hours(u)))
                .format("%M")
                .to_string()
        };
        let mut tickers = Vec::new();
        let mut unknown = Vec::new();
        for series in fifteen_minute_series() {
            let cur = self.current(series, close);
            if cur.is_empty() {
                unknown.push(series);
            }
            let event = crate::series_ticker(series, next).0;
            for m in cur {
                let Some((_, suffix)) = m.ticker.rsplit_once('-') else {
                    continue;
                };
                if suffix == minute(close) {
                    tickers.push(format!("{event}-{}", minute(next)));
                }
                tickers.push(format!("{event}-{suffix}"));
            }
        }
        (tickers, unknown)
    }
    /// Takes the settlements of a closed window's read. Returns true while a
    /// followed macro market in it has no expiration value yet.
    pub(crate) fn put_settled(&mut self, list: &[Value]) -> bool {
        let mut pending = false;
        for v in list {
            let Some(series) = series_of(v) else { continue };
            let Some(m) = MACROS.iter().find(|m| m.series == series) else {
                continue;
            };
            let settled = Settled {
                ticker: v["ticker"].as_str().unwrap_or("").into(),
                close_ms: timestamp(&v["close_time"]).unwrap_or(0),
                strike: number(&v["custom_strike"]["floor_strike"])
                    .or_else(|| number(&v["floor_strike"])),
                settlement: number(&v["expiration_value"]),
                result: v["result"]
                    .as_str()
                    .filter(|r| !r.is_empty())
                    .map(str::to_owned),
            };
            if settled.settlement.is_none() {
                pending = true;
                continue;
            }
            let slot = self.slots.entry(m.series).or_default();
            if slot
                .last_settled
                .as_ref()
                .is_none_or(|l| l.close_ms <= settled.close_ms)
            {
                slot.last_settled = Some(settled);
            }
        }
        pending
    }
    /// Drops windows that closed before `close` (the current grid close),
    /// keeping their macro tickers for the settlement read.
    pub(crate) fn prune(&mut self, close: i64) {
        for (series, slot) in self.slots.iter_mut() {
            let old: Vec<i64> = slot.by_close.range(..close).map(|(c, _)| *c).collect();
            for c in old {
                let gone = slot.by_close.remove(&c).unwrap_or_default();
                if MACROS.iter().any(|m| m.series == *series) {
                    self.closed
                        .entry(c)
                        .or_default()
                        .extend(gone.into_iter().map(|m| m.ticker));
                }
            }
        }
        for slot in self.ladders.values_mut() {
            slot.by_close.retain(|c, _| *c >= close);
        }
        self.windows.retain(|c, _| *c >= close);
        self.settles.retain(|c, _| *c >= close - 2 * WINDOW_MS);
        self.closed.retain(|c, _| *c >= close - 2 * WINDOW_MS);
        self.reads.retain(|(_, c), _| *c >= close);
        let live: BTreeSet<&str> = self
            .slots
            .values()
            .chain(self.ladders.values())
            .flat_map(|s| s.by_close.values().flatten().map(|m| m.ticker.as_str()))
            .collect();
        self.quotes.retain(|t, _| live.contains(t.as_str()));
    }
    fn find_mut(&mut self, ticker: &str) -> Option<&mut Mkt> {
        self.slots
            .values_mut()
            .chain(self.ladders.values_mut())
            .flat_map(|s| s.by_close.values_mut().flatten())
            .find(|m| m.ticker == ticker)
    }
    /// A `market_lifecycle_v2` frame from the market socket (all markets).
    pub(crate) fn lifecycle(&mut self, frame: &Value) {
        let m = &frame["msg"];
        let Some(ticker) = m["market_ticker"].as_str() else {
            return;
        };
        let Some(mkt) = self.find_mut(ticker) else {
            return;
        };
        let meta = if m["additional_metadata"].is_object() {
            &m["additional_metadata"]
        } else {
            m
        };
        if let Some(s) =
            number(&meta["custom_strike"]["floor_strike"]).or_else(|| number(&meta["floor_strike"]))
        {
            mkt.strike = Some(s);
            mkt.strike_source = Some("websocket");
        }
        if let Some(d) = meta["custom_strike"]["round_digits"]
            .as_str()
            .and_then(|d| d.parse().ok())
        {
            mkt.decimals = Some(d);
        }
        match m["event_type"].as_str() {
            Some("activated") => mkt.status = "active".into(),
            Some("deactivated") => mkt.status = "inactive".into(),
            Some("determined") => mkt.status = "determined".into(),
            Some("settled") => mkt.status = "settled".into(),
            _ => {}
        }
        self.diag.lifecycle_updates += 1;
    }
    /// A frame routed here from the benchmark socket (see `Subscription::owns`).
    pub(crate) fn frame(&mut self, v: &Value, now: i64) {
        let m = &v["msg"];
        match v["type"].as_str() {
            Some("ticker") => {
                let Some(t) = m["market_ticker"].as_str() else {
                    return;
                };
                let ts = m["ts_ms"].as_i64();
                self.diag.ticker_frames += 1;
                let q = quote_from(m, ts, now, "ws");
                // Ticker frames also report volume and open interest; a frame
                // whose quote is unchanged keeps the time the quote was set.
                if self.quotes.get(t).is_some_and(|old| {
                    old.ts_ms.zip(ts).is_some_and(|(o, n)| n < o)
                        || old.source == "ws"
                            && (old.bid_e4, old.ask_e4, old.bid_size_c, old.ask_size_c)
                                == (q.bid_e4, q.ask_e4, q.bid_size_c, q.ask_size_c)
                }) {
                    return;
                }
                self.quotes.insert(t.into(), q);
            }
            Some("cfbenchmarks_value_5hz") => {
                if let (Some(id), Some(value_e8), Some(ts)) = (
                    m["index_id"].as_str(),
                    fixed(&m["value_usd"], 8),
                    m["source_ts_ms"].as_i64(),
                ) && self.index.get(id).is_none_or(|t| t.ts_ms < ts)
                {
                    self.index.insert(
                        id.into(),
                        Tick {
                            value_e8,
                            ts_ms: ts,
                            received_ms: now,
                        },
                    );
                    self.diag.index_frames += 1;
                }
            }
            Some("pyth_value") => {
                if let (Some(id), Some(value_e8), Some(ts)) = (
                    m["underlying_ticker"].as_str(),
                    fixed(&m["value_usd"], 8),
                    m["source_ts_ms"].as_i64(),
                ) && self.pyth.get(id).is_none_or(|t| t.ts_ms < ts)
                {
                    self.pyth.insert(
                        id.into(),
                        Tick {
                            value_e8,
                            ts_ms: ts,
                            received_ms: now,
                        },
                    );
                    self.diag.pyth_frames += 1;
                }
            }
            Some("error") => {
                self.diag.ws_errors += 1;
                self.diag.last_ws_error = Some(format!("id {} {}", v["id"], m));
            }
            _ => {}
        }
    }
    /// The ladder event used now: the one closing with the window at `close`
    /// when it exists, else the next listed close.
    pub(crate) fn ladder_event(&self, series: &str, close: i64) -> Option<(i64, &[Mkt])> {
        self.ladders
            .get(series)?
            .by_close
            .range(close..)
            .find(|(_, m)| !m.is_empty())
            .map(|(c, m)| (*c, m.as_slice()))
    }
    /// The ladder rungs nearest `brti`: `side` on each side of the closest one,
    /// ascending by strike.
    pub(crate) fn rungs(markets: &[Mkt], brti: f64, side: usize) -> Vec<&Mkt> {
        let level = |m: &Mkt| match (m.strike, m.cap) {
            (Some(f), Some(c)) => (f + c) / 2.,
            (Some(f), None) => f,
            (None, Some(c)) => c,
            (None, None) => f64::NAN,
        };
        let mut sorted: Vec<&Mkt> = markets.iter().filter(|m| level(m).is_finite()).collect();
        sorted.sort_by(|a, b| level(a).total_cmp(&level(b)));
        let Some(near) = sorted
            .iter()
            .enumerate()
            .min_by(|a, b| {
                (level(a.1) - brti)
                    .abs()
                    .total_cmp(&(level(b.1) - brti).abs())
            })
            .map(|(i, _)| i)
        else {
            return Vec::new();
        };
        let lo = near.saturating_sub(side);
        let hi = (near + side + 1).min(sorted.len());
        sorted[lo..hi].to_vec()
    }
    /// Markets that should be on the ticker channel now, and the wider set
    /// that may stay subscribed (ladder rungs drift with BRTI).
    pub(crate) fn wanted(
        &self,
        now: i64,
        brti: Option<f64>,
    ) -> (BTreeSet<String>, BTreeSet<String>) {
        let close = grid_close(now);
        let mut want: BTreeSet<String> = fifteen_minute_series()
            .flat_map(|s| self.current(s, close).iter().map(|m| m.ticker.clone()))
            .collect();
        let mut keep = want.clone();
        if let Some(b) = brti {
            for series in LADDERS {
                if let Some((_, markets)) = self.ladder_event(series, close) {
                    want.extend(
                        Self::rungs(markets, b, LADDER_SIDE)
                            .iter()
                            .map(|m| m.ticker.clone()),
                    );
                    keep.extend(
                        Self::rungs(markets, b, LADDER_KEEP)
                            .iter()
                            .map(|m| m.ticker.clone()),
                    );
                }
            }
        }
        (want, keep)
    }

    /// Quote columns for `tickers`, aligned with them (None = no market).
    fn quote_columns<'a>(&self, tickers: impl Iterator<Item = Option<&'a str>>) -> Value {
        let mut cols: [Vec<Value>; 7] = Default::default();
        for t in tickers {
            let q = t.and_then(|t| self.quotes.get(t));
            let bid = q.and_then(|q| q.bid_e4);
            let ask = q.and_then(|q| q.ask_e4);
            cols[0].push(json!(cents(bid)));
            cols[1].push(json!(cents(ask)));
            cols[2].push(json!(bid.zip(ask).map(|(b, a)| (b + a) as f64 / 200.)));
            cols[3].push(json!(q.and_then(|q| q.bid_size_c).map(|c| c as f64 / 100.)));
            cols[4].push(json!(q.and_then(|q| q.ask_size_c).map(|c| c as f64 / 100.)));
            cols[5].push(json!(q.map(|q| q.ts_ms.unwrap_or(q.received_ms))));
            cols[6].push(json!(q.map(|q| q.source)));
        }
        let [bid, ask, mid, bs, as_, ms, src] = cols;
        json!({"yes_bid": bid, "yes_ask": ask, "yes_mid": mid, "yes_bid_size": bs,
               "yes_ask_size": as_, "quote_ms": ms, "quote_source": src})
    }
    fn market_json(m: Option<&Mkt>) -> Value {
        m.map_or_else(
            || json!({"ticker": null}),
            |m| {
                json!({
                    "ticker": m.ticker,
                    "status": m.status,
                    "open_ms": m.open_ms,
                    "close_ms": m.close_ms,
                    "strike": m.strike,
                    "strike_source": m.strike_source,
                    "strike_decimals": m.decimals,
                })
            },
        )
    }

    /// `kalshi_coins` (markets and strikes) and `kalshi_coins_live` (CF
    /// indices against the strikes, and quotes, as columns in the same order)
    /// for the window closing at `close`.
    pub(crate) fn coins_sections(
        &self,
        close: i64,
        btc_distance_bp: Option<f64>,
    ) -> (Value, Value) {
        let markets: Vec<Option<&Mkt>> = COINS
            .iter()
            .map(|c| self.current(c.series, close).first())
            .collect();
        let race = self.current(LEAD, close);
        let slow = json!({
            "close_ms": close,
            "index_channel": "cfbenchmarks_value_5hz",
            "coins": COINS.iter().zip(&markets).map(|(c, m)| {
                let mut v = json!({"coin": c.coin, "series": c.series, "index_id": c.index});
                if let (Some(o), Value::Object(mk)) = (v.as_object_mut(), Self::market_json(*m)) {
                    o.extend(mk);
                }
                v
            }).collect::<Vec<_>>(),
            "coin_race": {
                "series": LEAD,
                "event_ticker": race.first().map(|m| m.event.clone()),
                "markets": race.iter().map(|m| json!({"ticker": m.ticker, "coin": m.label, "status": m.status})).collect::<Vec<_>>(),
            },
        });
        let (mut above, mut below, mut at) = (0, 0, 0);
        let (mut value, mut at_ms, mut distance, mut side) = (vec![], vec![], vec![], vec![]);
        for (c, m) in COINS.iter().zip(&markets) {
            let tick = self.index.get(c.index);
            let v = tick.map(|t| t.value_e8 as f64 / 1e8);
            let strike = m.and_then(|m| m.strike).filter(|s| *s > 0.);
            value.push(json!(v));
            at_ms.push(json!(tick.map(|t| t.ts_ms)));
            distance.push(json!(
                v.zip(strike).map(|(v, s)| round((v - s) / s * 1e4, 3))
            ));
            side.push(json!(v.zip(strike).map(|(v, s)| {
                if v > s {
                    above += 1;
                    "above"
                } else if v < s {
                    below += 1;
                    "below"
                } else {
                    at += 1;
                    "at"
                }
            })));
        }
        let mut coins = self.quote_columns(markets.iter().map(|m| m.map(|m| m.ticker.as_str())));
        if let Some(o) = coins.as_object_mut() {
            o.insert("index_value".into(), value.into());
            o.insert("index_ms".into(), at_ms.into());
            o.insert("distance_bp".into(), distance.into());
            o.insert("side".into(), side.into());
        }
        let live = json!({
            "close_ms": close,
            "coins": coins,
            "above_count": above,
            "below_count": below,
            "at_count": at,
            "known_count": above + below + at,
            "btc_distance_bp": btc_distance_bp.map(|d| round(d, 3)),
            "btc_side": btc_distance_bp.map(|d| if d > 0. { "above" } else if d < 0. { "below" } else { "at" }),
            "coin_race": self.quote_columns(race.iter().map(|m| Some(m.ticker.as_str()))),
        });
        (slow, live)
    }

    /// `kalshi_ladder` (rungs nearest BRTI of the KXBTCD and KXBTC event that
    /// closes with the window at `close`, or the next one) and
    /// `kalshi_ladder_quotes` (their quotes, as columns in rung order).
    pub(crate) fn ladder_sections(&self, close: i64, brti: Option<f64>) -> (Value, Value) {
        let mut slow = Vec::new();
        let mut live = Vec::new();
        for series in LADDERS {
            let Some((event_close, markets)) = self.ladder_event(series, close) else {
                slow.push(json!({"series": series, "event_ticker": null, "rungs": []}));
                live.push(json!({"series": series}));
                continue;
            };
            let rungs = brti
                .map(|b| Self::rungs(markets, b, LADDER_SIDE))
                .unwrap_or_default();
            slow.push(json!({
                "series": series,
                "event_ticker": markets.first().map(|m| m.event.clone()),
                "close_ms": event_close,
                "same_close_as_window": event_close == close,
                "markets_listed": markets.len(),
                "rungs": rungs.iter().map(|m| json!({
                    "ticker": m.ticker,
                    "strike_type": m.strike_type,
                    "floor_strike": m.strike,
                    "cap_strike": m.cap,
                })).collect::<Vec<_>>(),
            }));
            let mut q = self.quote_columns(rungs.iter().map(|m| Some(m.ticker.as_str())));
            if let Some(o) = q.as_object_mut() {
                o.insert("series".into(), json!(series));
            }
            live.push(q);
        }
        (
            json!({"window_close_ms": close, "ladders": slow}),
            json!({"ladders": live}),
        )
    }

    /// `kalshi_macro` (markets, strikes, underlying symbols, last settled
    /// moves) and `kalshi_macro_live` (quotes and the Pyth underlying against
    /// the strike, as columns in the same order) for the window closing at `close`.
    pub(crate) fn macro_sections(&self, close: i64) -> (Value, Value) {
        let markets: Vec<Option<&Mkt>> = MACROS
            .iter()
            .map(|s| self.current(s.series, close).first())
            .collect();
        let slow = json!({
            "close_ms": close,
            "underlying_channel": "pyth_value",
            "markets": MACROS.iter().zip(&markets).map(|(s, m)| {
                let settled = self.slots.get(s.series).and_then(|sl| sl.last_settled.as_ref()).map(|l| {
                    let mv = l.settlement.zip(l.strike).map(|(e, s)| e - s);
                    json!({
                        "ticker": l.ticker,
                        "close_ms": l.close_ms,
                        "strike": l.strike,
                        "settlement": l.settlement,
                        "result": l.result,
                        "move": mv.map(|d| round(d, 8)),
                        "move_bp": mv.zip(l.strike).filter(|(_, s)| *s != 0.).map(|(d, s)| round(d / s * 1e4, 3)),
                    })
                });
                let mut v = json!({"series": s.series, "label": s.label, "underlying_symbol": s.pyth, "last_settled": settled});
                if let (Some(o), Value::Object(mk)) = (v.as_object_mut(), Self::market_json(*m)) {
                    o.extend(mk);
                }
                v
            }).collect::<Vec<_>>(),
        });
        let (mut value, mut at_ms, mut dist, mut dist_bp) = (vec![], vec![], vec![], vec![]);
        for (s, m) in MACROS.iter().zip(&markets) {
            let u = s.pyth.and_then(|p| self.pyth.get(p));
            let v = u.map(|t| t.value_e8 as f64 / 1e8);
            let strike = m.and_then(|m| m.strike).filter(|s| *s > 0.);
            let d = v.zip(strike).map(|(v, s)| v - s);
            value.push(json!(v));
            at_ms.push(json!(u.map(|t| t.ts_ms)));
            dist.push(json!(d.map(|d| round(d, 8))));
            dist_bp.push(json!(d.zip(strike).map(|(d, s)| round(d / s * 1e4, 3))));
        }
        let mut live = self.quote_columns(markets.iter().map(|m| m.map(|m| m.ticker.as_str())));
        if let Some(o) = live.as_object_mut() {
            o.insert("close_ms".into(), json!(close));
            o.insert("underlying".into(), value.into());
            o.insert("underlying_ms".into(), at_ms.into());
            o.insert("underlying_distance".into(), dist.into());
            o.insert("underlying_distance_bp".into(), dist_bp.into());
        }
        (slow, live)
    }
}

/// Per-connection state of this module's subscriptions on the benchmark socket.
#[derive(Default)]
pub(crate) struct Subscription {
    sid: Option<u64>,
    pending: Option<u64>,
    subscribed: BTreeSet<String>,
    next_id: u64,
    broken: bool,
}
impl Subscription {
    pub(crate) fn new() -> Self {
        Self {
            next_id: ID_BASE + 10,
            ..Self::default()
        }
    }
    /// Sent once per connection: the other coins' CF indices and, only when
    /// `SIGNAL_DESK_PYTH` is set, the Pyth underlyings of the macro series.
    /// Kalshi sells `pyth_value` as a separate paid feed, so it stays off
    /// unless you have subscribed to it.
    pub(crate) fn initial(&self) -> Vec<Value> {
        self.initial_with(std::env::var_os("SIGNAL_DESK_PYTH").is_some())
    }
    pub(crate) fn initial_with(&self, pyth_enabled: bool) -> Vec<Value> {
        let indices: Vec<&str> = COINS.iter().map(|c| c.index).collect();
        let mut out = vec![
            json!({"id": INDEX_ID, "cmd": "subscribe", "params": {"channels": ["cfbenchmarks_value_5hz"], "index_ids": indices}}),
        ];
        if pyth_enabled {
            let pyth: Vec<&str> = MACROS.iter().filter_map(|m| m.pyth).collect();
            out.push(json!({"id": PYTH_ID, "cmd": "subscribe", "params": {"channels": ["pyth_value"], "underlying_tickers": pyth}}));
        }
        out
    }
    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }
    /// Commands that move the ticker subscription to `want`, deleting markets
    /// outside `keep`.
    pub(crate) fn sync(&mut self, want: &BTreeSet<String>, keep: &BTreeSet<String>) -> Vec<Value> {
        let mut out = Vec::new();
        if self.broken {
            if let Some(sid) = self.sid.take() {
                out.push(json!({"id": self.id(), "cmd": "unsubscribe", "params": {"sids": [sid]}}));
            }
            self.subscribed.clear();
            self.pending = None;
            self.broken = false;
        }
        if self.pending.is_some() {
            return out;
        }
        match self.sid {
            None if !want.is_empty() => {
                let id = self.id();
                out.push(json!({"id": id, "cmd": "subscribe", "params": {"channels": ["ticker"], "market_tickers": want, "send_initial_snapshot": true}}));
                self.pending = Some(id);
                self.subscribed = want.clone();
            }
            Some(sid) => {
                let add: Vec<String> = want.difference(&self.subscribed).cloned().collect();
                if !add.is_empty() {
                    let id = self.id();
                    out.push(json!({"id": id, "cmd": "update_subscription", "params": {"sid": sid, "action": "add_markets", "market_tickers": add, "send_initial_snapshot": true}}));
                }
                let delete: BTreeSet<String> = self
                    .subscribed
                    .iter()
                    .filter(|t| !keep.contains(*t) && !want.contains(*t))
                    .cloned()
                    .collect();
                if !delete.is_empty() {
                    let id = self.id();
                    out.push(json!({"id": id, "cmd": "update_subscription", "params": {"sid": sid, "action": "delete_markets", "market_tickers": delete}}));
                }
                self.subscribed.retain(|t| !delete.contains(t));
                self.subscribed.extend(want.iter().cloned());
            }
            None => {}
        }
        out
    }
    pub(crate) fn subscribed(&self) -> usize {
        self.subscribed.len()
    }
    /// Whether a benchmark-socket frame belongs to this module.
    pub(crate) fn owns(&self, v: &Value) -> bool {
        if v["id"].as_u64().is_some_and(|id| id >= ID_BASE) {
            return true;
        }
        match v["type"].as_str() {
            Some("ticker" | "pyth_value") => true,
            Some("cfbenchmarks_value_5hz") => v["msg"]["index_id"] != "BRTI",
            _ => false,
        }
    }
    /// Replies to this module's commands.
    pub(crate) fn reply(&mut self, v: &Value) {
        let id = v["id"].as_u64();
        match v["type"].as_str() {
            Some("subscribed" | "ok") if id.is_some() && id == self.pending => {
                self.sid = v["msg"]["sid"].as_u64().or_else(|| v["sid"].as_u64());
                self.pending = None;
                if self.sid.is_none() {
                    self.broken = true;
                }
            }
            Some("error") if id.is_some_and(|i| i != INDEX_ID && i != PYTH_ID) => {
                // A failed ticker command leaves the subscribed set unknown;
                // the next sync starts it again.
                self.broken = true;
                if id == self.pending {
                    self.pending = None;
                    self.subscribed.clear();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rest_market(ticker: &str, close: &str, strike: Option<f64>, bid: &str, ask: &str) -> Value {
        json!({"ticker": ticker, "event_ticker": ticker.rsplit_once('-').unwrap().0, "open_time": "2026-11-19T00:45:00Z",
               "close_time": close, "status": "active", "floor_strike": strike, "strike_type": "greater_or_equal",
               "custom_strike": {"round_digits": "2"}, "yes_bid_dollars": bid, "yes_ask_dollars": ask,
               "yes_bid_size_fp": "10.00", "yes_ask_size_fp": "20.00"})
    }

    #[test]
    fn pyth_feed_is_opt_in() {
        let sub = Subscription::new();
        let off = sub.initial_with(false);
        assert_eq!(off.len(), 1);
        assert!(!off[0].to_string().contains("pyth_value"));
        let on = sub.initial_with(true);
        assert_eq!(on.len(), 2);
        assert!(on[1].to_string().contains("pyth_value"));
    }
    #[test]
    fn event_tickers_and_grid_follow_eastern_time() {
        let ms = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s)
                .unwrap()
                .timestamp_millis()
        };
        assert_eq!(
            hourly_event("KXBTCD", ms("2026-11-19T01:00:00Z")),
            "KXBTCD-26NOV1820"
        );
        assert_eq!(
            hourly_event("KXBTCD", ms("2026-11-19T22:00:00Z")),
            "KXBTCD-26NOV1917"
        );
        assert_eq!(
            hourly_event("KXBTC", ms("2026-07-01T21:00:00Z")),
            "KXBTC-26JUL0117"
        );
        assert_eq!(
            grid_close(ms("2026-11-19T00:44:59.999Z")),
            ms("2026-11-19T00:45:00Z")
        );
        assert_eq!(
            grid_close(ms("2026-11-19T00:45:00Z")),
            ms("2026-11-19T01:00:00Z")
        );
        assert_eq!(
            hour_close(ms("2026-11-19T00:45:00Z")),
            ms("2026-11-19T01:00:00Z")
        );
        assert_eq!(
            hour_close(ms("2026-11-19T01:00:00Z")),
            ms("2026-11-19T01:00:00Z")
        );
        assert_eq!(
            crate::series_ticker("KXEURUSD15M", ms("2026-11-19T01:00:00Z")).0,
            "KXEURUSD15M-26NOV182000"
        );
    }

    #[test]
    fn coins_quotes_lifecycle_strike_and_side_counts() {
        let mut more = More::default();
        let close = chrono::DateTime::parse_from_rfc3339("2026-11-19T01:00:00Z")
            .unwrap()
            .timestamp_millis();
        let raw = vec![rest_market(
            "KXETH15M-26NOV182000-00",
            "2026-11-19T01:00:00Z",
            Some(1776.73),
            "0.8900",
            "0.9000",
        )];
        let mk: Vec<Mkt> = raw.iter().filter_map(parse_mkt).collect();
        more.put_markets("KXETH15M", close, mk, &raw, 1, false);
        // DOGE before the open: no strike yet, REST quotes 0/0 are absent sides.
        let raw = vec![rest_market(
            "KXDOGE15M-26NOV182000-00",
            "2026-11-19T01:00:00Z",
            None,
            "0.0000",
            "0.0000",
        )];
        let mk: Vec<Mkt> = raw.iter().filter_map(parse_mkt).collect();
        more.put_markets("KXDOGE15M", close, mk, &raw, 1, false);
        // The lifecycle frame posts DOGE's strike with full precision.
        more.lifecycle(&json!({"type":"market_lifecycle_v2","msg":{"event_type":"metadata_updated","market_ticker":"KXDOGE15M-26NOV182000-00","floor_strike":0.058212,"custom_strike":{"floor_strike":"0.0582122","round_digits":"7"}}}));
        // A cached REST reply without a strike does not erase it.
        let raw = vec![rest_market(
            "KXDOGE15M-26NOV182000-00",
            "2026-11-19T01:00:00Z",
            None,
            "0.4000",
            "0.4200",
        )];
        let mk: Vec<Mkt> = raw.iter().filter_map(parse_mkt).collect();
        more.put_markets("KXDOGE15M", close, mk, &raw, 2, false);
        assert_eq!(more.current("KXDOGE15M", close)[0].strike, Some(0.0582122));
        assert_eq!(
            more.current("KXDOGE15M", close)[0].strike_source,
            Some("websocket")
        );
        // Ticker frames replace REST quotes; older frames are ignored.
        more.frame(&json!({"type":"ticker","sid":5,"msg":{"market_ticker":"KXETH15M-26NOV182000-00","yes_bid_dollars":"0.9100","yes_ask_dollars":"0.9300","yes_bid_size_fp":"5.00","yes_ask_size_fp":"6.00","ts_ms":2000}}), 2010);
        more.frame(&json!({"type":"ticker","sid":5,"msg":{"market_ticker":"KXETH15M-26NOV182000-00","yes_bid_dollars":"0.5000","yes_ask_dollars":"0.6000","ts_ms":1000}}), 2020);
        more.frame(&json!({"type":"cfbenchmarks_value_5hz","sid":7,"msg":{"index_id":"ETHUSD_RTI","value_usd":"1780.28000000","source_ts_ms":2000}}), 2030);
        more.frame(&json!({"type":"cfbenchmarks_value_5hz","sid":7,"msg":{"index_id":"DOGEUSD_RTI","value_usd":"0.05800000","source_ts_ms":2000}}), 2030);
        // A frame that changes only volume keeps the time the quote was set.
        more.frame(&json!({"type":"ticker","sid":5,"msg":{"market_ticker":"KXETH15M-26NOV182000-00","yes_bid_dollars":"0.9100","yes_ask_dollars":"0.9300","yes_bid_size_fp":"5.00","yes_ask_size_fp":"6.00","volume_fp":"99.00","ts_ms":3000}}), 3010);
        let (slow, live) = more.coins_sections(close, Some(-3.5));
        assert_eq!(slow["coins"][0]["ticker"], "KXETH15M-26NOV182000-00");
        assert_eq!(slow["coins"][0]["strike"], 1776.73);
        assert_eq!(slow["coins"][3]["strike"], 0.0582122);
        assert_eq!(slow["coins"][1]["ticker"], Value::Null);
        let c = &live["coins"];
        assert_eq!(c["yes_bid"][0], 91.0);
        assert_eq!(c["yes_ask"][0], 93.0);
        assert_eq!(c["yes_mid"][0], 92.0);
        assert_eq!(c["yes_bid_size"][0], 5.0);
        assert_eq!(c["quote_ms"][0], 2000);
        assert_eq!(c["quote_source"][0], "ws");
        assert_eq!(c["index_value"][0], 1780.28);
        // (1780.28 − 1776.73) / 1776.73 × 10⁴ = 19.9805 bp.
        assert_eq!(c["distance_bp"][0], 19.981);
        assert_eq!(c["side"][0], "above");
        assert_eq!(c["side"][3], "below");
        assert_eq!(c["yes_bid"][3], 40.0);
        assert_eq!(c["quote_source"][3], "rest");
        assert_eq!(c["yes_bid"][1], Value::Null);
        assert_eq!(c["index_value"].as_array().unwrap().len(), 8);
        assert_eq!(
            (
                live["above_count"].clone(),
                live["below_count"].clone(),
                live["known_count"].clone()
            ),
            (json!(1), json!(1), json!(2))
        );
        assert_eq!(live["btc_side"], "below");
        // At the next window the old markets are pruned and quotes dropped.
        more.prune(close + WINDOW_MS);
        assert!(more.current("KXETH15M", close).is_empty());
        assert!(more.quotes.is_empty());
    }

    #[test]
    fn ladder_rungs_are_the_nearest_thirteen_and_subscription_diffs() {
        let mut more = More::default();
        let close = 1_795_050_000_000_i64; // 01:00Z
        let raw: Vec<Value> = (0..40)
            .map(|k| {
                let strike = 60_999.99 + 100. * k as f64;
                json!({"ticker": format!("KXBTCD-26NOV1820-T{strike:.2}"), "event_ticker": "KXBTCD-26NOV1820",
                       "open_time": "2026-11-19T00:00:00Z", "close_time": "2026-11-19T01:00:00Z", "status": "active",
                       "floor_strike": strike, "strike_type": "greater", "yes_bid_dollars": "0.5000", "yes_ask_dollars": "0.5100"})
            })
            .collect();
        let mk: Vec<Mkt> = raw.iter().filter_map(parse_mkt).collect();
        more.put_markets("KXBTCD", close, mk, &raw, 1, true);
        let now = close - 600_000;
        // In the 00:45 window the 01:00 event is the next one.
        let (s, q) = more.ladder_sections(close - WINDOW_MS, Some(62_550.0));
        let rungs = s["ladders"][0]["rungs"].as_array().unwrap();
        assert_eq!(q["ladders"][0]["yes_bid"].as_array().unwrap().len(), 13);
        assert_eq!(q["ladders"][0]["yes_mid"][6], 50.5);
        assert_eq!(q["ladders"][0]["series"], "KXBTCD");
        assert_eq!(rungs.len(), 13);
        // Nearest strike to 62,550 is 62,599.99 (49.99 away); six on each side.
        assert_eq!(rungs[6]["floor_strike"], 62_599.99);
        assert_eq!(rungs[0]["floor_strike"], 61_999.99);
        assert_eq!(rungs[12]["floor_strike"], 63_199.99);
        assert_eq!(s["ladders"][0]["same_close_as_window"], false);
        assert_eq!(s["ladders"][0]["close_ms"], close);
        assert_eq!(s["ladders"][0]["markets_listed"], 40);
        // In the 01:00 window the event closes with it.
        let (s, _) = more.ladder_sections(grid_close(now), Some(62_550.0));
        assert_eq!(s["ladders"][0]["same_close_as_window"], true);
        // Subscription: one subscribe, then diffs that keep ±10 rungs.
        let mut sub = Subscription::new();
        let (want, keep) = more.wanted(now, Some(62_550.0));
        assert_eq!(want.len(), 13);
        let c = sub.sync(&want, &keep);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0]["params"]["channels"][0], "ticker");
        assert_eq!(c[0]["params"]["send_initial_snapshot"], true);
        let id = c[0]["id"].as_u64().unwrap();
        assert!(sub.sync(&want, &keep).is_empty(), "waits for the reply");
        // Kalshi merges a second ticker subscribe into the existing sid and answers "ok".
        sub.reply(&json!({"id": id, "type": "ok", "sid": 2, "msg": {"market_tickers": []}}));
        assert!(sub.sync(&want, &keep).is_empty());
        // BRTI moves $300 up: three rungs added, none deleted (still within ±10).
        let (want2, keep2) = more.wanted(now, Some(62_850.0));
        let c = sub.sync(&want2, &keep2);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0]["params"]["action"], "add_markets");
        assert_eq!(
            c[0]["params"]["market_tickers"].as_array().unwrap().len(),
            3
        );
        // A $1,500 move deletes the rungs that left the ±10 band.
        let (want3, keep3) = more.wanted(now, Some(64_050.0));
        let c = sub.sync(&want3, &keep3);
        assert_eq!(
            c.iter()
                .filter(|c| c["params"]["action"] == "delete_markets")
                .count(),
            1
        );
        assert!(sub.subscribed() <= 21);
        // An error on a ticker command restarts the subscription.
        sub.reply(&json!({"id": ID_BASE + 99, "type": "error", "msg": {"code": 8, "msg": "x"}}));
        let c = sub.sync(&want3, &keep3);
        assert_eq!(c[0]["cmd"], "unsubscribe");
        assert_eq!(c[1]["cmd"], "subscribe");
        // Routing: BRTI frames stay with the benchmark code.
        assert!(!sub.owns(&json!({"type":"cfbenchmarks_value_5hz","msg":{"index_id":"BRTI"}})));
        assert!(
            sub.owns(&json!({"type":"cfbenchmarks_value_5hz","msg":{"index_id":"ETHUSD_RTI"}}))
        );
        assert!(sub.owns(&json!({"type":"error","id": INDEX_ID})));
        assert!(!sub.owns(&json!({"type":"error","id": 2})));
        assert!(sub.owns(&json!({"type":"pyth_value","msg":{}})));
    }

    #[test]
    fn next_window_tickers_and_closed_macro_tickers() {
        let ms = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s)
                .unwrap()
                .timestamp_millis()
        };
        let mut more = More::default();
        let close = ms("2026-11-19T01:30:00Z");
        let raw = vec![
            rest_market(
                "KXETH15M-26NOV182030-30",
                "2026-11-19T01:30:00Z",
                Some(1780.0),
                "0.5",
                "0.6",
            ),
            rest_market(
                "KXEURUSD15M-26NOV182030-30",
                "2026-11-19T01:30:00Z",
                Some(1.1),
                "0.5",
                "0.6",
            ),
            rest_market(
                "KXGOLD15M-26NOV182030-30",
                "2026-11-19T01:30:00Z",
                Some(3750.0),
                "0.5",
                "0.6",
            ),
            json!({"ticker": "KXCRYPTOLEAD15M-26NOV182030-BTC", "event_ticker": "KXCRYPTOLEAD15M-26NOV182030",
                   "open_time": "2026-11-19T01:15:00Z", "close_time": "2026-11-19T01:30:00Z", "status": "active",
                   "strike_type": "custom", "custom_strike": {"Cryptocurrency": "BTC"}}),
        ];
        let held = more.put_list(&raw, 1);
        assert_eq!(held.len(), 4);
        let (t, unknown) = more.next_tickers(close);
        // At a :30 close a "-30" suffix is either the minute or fixed: both asked.
        assert!(t.contains(&"KXETH15M-26NOV182045-45".to_string()));
        assert!(t.contains(&"KXEURUSD15M-26NOV182045-30".to_string()));
        assert!(t.contains(&"KXCRYPTOLEAD15M-26NOV182045-BTC".to_string()));
        assert!(
            !t.iter()
                .any(|x| x.ends_with("-BTC") && x.contains("2045-45"))
        );
        assert_eq!(unknown.len(), 25 - 4);
        assert!(unknown.contains(&"KXINX15M"));
        // When the window closes its macro tickers wait for the settlement read.
        more.prune(close + WINDOW_MS);
        let closed = &more.closed[&close];
        assert_eq!(closed.len(), 2);
        assert!(closed.contains(&"KXGOLD15M-26NOV182030-30".to_string()));
        assert!(more.current("KXETH15M", close).is_empty());
    }

    #[test]
    fn macro_underlying_distance_and_last_settled_move() {
        let mut more = More::default();
        let close = 1_795_050_000_000_i64;
        let raw = vec![
            json!({"ticker": "KXEURUSD15M-26NOV182000-30", "event_ticker": "KXEURUSD15M-26NOV182000",
            "open_time": "2026-11-19T00:45:00Z", "close_time": "2026-11-19T01:00:00Z", "status": "active",
            "floor_strike": 1.09709, "custom_strike": {"round_digits": "5"}, "yes_bid_dollars": "0.8800", "yes_ask_dollars": "0.9000"}),
        ];
        let mk: Vec<Mkt> = raw.iter().filter_map(parse_mkt).collect();
        more.put_markets("KXEURUSD15M", close, mk, &raw, 1, false);
        more.frame(&json!({"type":"pyth_value","sid":3,"msg":{"underlying_ticker":"FX.EUR/USD","value_usd":"1.09755000","source_ts_ms":5000}}), 5100);
        more.slots.get_mut("KXEURUSD15M").unwrap().last_settled = Some(Settled {
            ticker: "KXEURUSD15M-26NOV181945-30".into(),
            close_ms: close - WINDOW_MS,
            strike: Some(1.0976),
            settlement: Some(1.09709),
            result: Some("no".into()),
        });
        let (s, live) = more.macro_sections(close);
        let i = MACROS
            .iter()
            .position(|m| m.series == "KXEURUSD15M")
            .unwrap();
        let eur = &s["markets"][i];
        assert_eq!(eur["strike"], 1.09709);
        assert_eq!(eur["underlying_symbol"], "FX.EUR/USD");
        assert_eq!(live["underlying"][i], 1.09755);
        assert_eq!(live["underlying_distance"][i], 0.00046);
        assert_eq!(live["underlying_distance_bp"][i], 4.193);
        assert_eq!(live["yes_mid"][i], 89.0);
        assert_eq!(eur["last_settled"]["move"], -0.00051);
        assert_eq!(eur["last_settled"]["move_bp"], -4.647);
        let j = MACROS.iter().position(|m| m.series == "KXINX15M").unwrap();
        assert_eq!(s["markets"][j]["ticker"], Value::Null);
        assert_eq!(s["markets"][j]["underlying_symbol"], Value::Null);
        assert_eq!(live["underlying"][j], Value::Null);
        // A closed window's read: settled macro rows replace the last settled
        // move; an unsettled one reports pending.
        let list = vec![
            json!({"ticker": "KXEURUSD15M-26NOV182000-30", "event_ticker": "KXEURUSD15M-26NOV182000", "close_time": "2026-11-19T01:00:00Z",
                   "floor_strike": 1.09709, "expiration_value": "1.09801", "result": "yes"}),
            json!({"ticker": "KXGOLD15M-26NOV182000-00", "event_ticker": "KXGOLD15M-26NOV182000", "close_time": "2026-11-19T01:00:00Z",
                   "floor_strike": 3750.0, "expiration_value": "", "result": ""}),
            json!({"ticker": "KXBTC15M-26NOV182000-00", "event_ticker": "KXBTC15M-26NOV182000", "close_time": "2026-11-19T01:00:00Z",
                   "floor_strike": 62000.0, "expiration_value": "62001.00", "result": "yes"}),
        ];
        assert!(more.put_settled(&list));
        let (s, _) = more.macro_sections(close + WINDOW_MS);
        assert_eq!(s["markets"][i]["last_settled"]["settlement"], 1.09801);
        assert_eq!(s["markets"][i]["last_settled"]["move"], 0.00092);
        assert_eq!(s["markets"][0]["last_settled"], Value::Null);
    }
}
