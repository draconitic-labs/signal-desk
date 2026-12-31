//! Incremental delivery to the interface (CONTRACT.md, version 1): versioned
//! sections, sequence-numbered series and revisioned candles. Stateless on the
//! server: every reply is computed from the client's cursor.
//!
//! A poll builds the sections from a snapshot without the one-second histories,
//! trade lists and candle lists (those travel as series and candle parts), and
//! reuses what changes slowly: context horizons until a completed Kraken bar
//! changes or the minute turns, realized volatility and `source_clocks` once a
//! second, and candle parts only when their revision moved.
use crate::{
    Engine, Snapshot, Source, State,
    bars::BarsOut,
    context::Candle,
    now_ms,
    series::{KalshiTradeRec, Ring, SpotTradeRec},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    hash::{Hash, Hasher},
};

pub const CONTRACT_VERSION: u32 = 1;
const DEFAULT_HISTORY_MS: i64 = 30 * 60 * 1000;
const MAX_HISTORY_MS: i64 = 24 * 3600 * 1000;
const VERSION_MASK: u64 = (1 << 52) - 1;
/// Kalshi's 15-minute windows; trade series reset to the current and previous one.
const WINDOW_MS: i64 = 900_000;
/// When a held section is rebuilt.
#[derive(Clone, Copy)]
enum Hold {
    /// At most once per period (ms).
    Every(i64),
    /// After each publication of the round-2 publisher (once a second).
    Publication,
}
/// Sections that are not rebuilt on every poll: between rebuilds every poll
/// gets the same data and version without building it. The bound market's
/// book, quotes, flow and BRTI stay on every poll. Each pair in `PAIRS` lines
/// up by index and is rebuilt together.
const HELD: [(&str, Hold); 21] = [
    ("source_clocks", Hold::Every(1000)),
    ("diagnostics", Hold::Every(1000)),
    ("context", Hold::Every(1000)),
    ("context_horizons", Hold::Every(1000)),
    ("previous_windows", Hold::Every(1000)),
    ("time_of_day", Hold::Every(1000)),
    ("calendar", Hold::Every(1000)),
    ("calendar_countdown", Hold::Every(1000)),
    ("landmarks", Hold::Every(1000)),
    ("constituents", Hold::Every(500)),
    ("coinbase", Hold::Every(500)),
    ("kalshi_coins", Hold::Every(500)),
    ("kalshi_coins_live", Hold::Every(500)),
    ("kalshi_ladder", Hold::Every(500)),
    ("kalshi_ladder_quotes", Hold::Every(500)),
    ("kalshi_macro", Hold::Every(500)),
    ("kalshi_macro_live", Hold::Every(500)),
    ("binance", Hold::Publication),
    ("derivatives", Hold::Publication),
    ("implied_vol", Hold::Publication),
    ("macro", Hold::Publication),
];
/// Slow lists and the quote columns that line up with them.
const PAIRS: [(&str, &str); 3] = [
    ("kalshi_coins", "kalshi_coins_live"),
    ("kalshi_ladder", "kalshi_ladder_quotes"),
    ("kalshi_macro", "kalshi_macro_live"),
];
fn bucket(hold: Hold, now: i64, publication: u64) -> i64 {
    match hold {
        Hold::Every(period) => now.div_euclid(period),
        Hold::Publication => publication as i64,
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct DeltaRequest {
    pub session: Option<String>,
    pub history_ms: Option<i64>,
    pub sections: BTreeMap<String, u64>,
    pub series: BTreeMap<String, u64>,
    pub candles: Option<u64>,
    /// Revisions of the BRTI and Coinbase candle parts the client holds.
    pub candles_brti: Option<u64>,
    pub candles_coinbase: Option<u64>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SectionOut {
    pub version: u64,
    pub data: Value,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SeriesOut {
    pub reset: bool,
    pub last_seq: u64,
    pub columns: BTreeMap<&'static str, Vec<Value>>,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct CandlesOut {
    pub reset: bool,
    pub revision: u64,
    pub oldest: BTreeMap<u32, i64>,
    pub bars: Vec<Candle>,
    pub removed: Vec<(u32, i64)>,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct DeltaResponse {
    pub contract: u32,
    pub session: String,
    pub now_ms: i64,
    pub full: bool,
    pub sections: BTreeMap<&'static str, SectionOut>,
    pub series: BTreeMap<&'static str, SeriesOut>,
    pub candles: Option<CandlesOut>,
    pub candles_brti: Option<BarsOut>,
    pub candles_coinbase: Option<BarsOut>,
}

/// The `HELD` sections as last computed: (period number, version, data),
/// shared by every client.
#[derive(Default)]
pub(crate) struct DeltaCache {
    held: BTreeMap<&'static str, (i64, u64, Value)>,
}
impl DeltaCache {
    /// The held sections still current at `now`; a pair counts only when both
    /// of its sections are.
    fn fresh(&self, now: i64, publication: u64) -> BTreeSet<&'static str> {
        let mut fresh: BTreeSet<&'static str> = HELD
            .iter()
            .filter(|(name, hold)| {
                self.held
                    .get(name)
                    .is_some_and(|(b, _, _)| *b == bucket(*hold, now, publication))
            })
            .map(|(name, _)| *name)
            .collect();
        for (a, b) in PAIRS {
            if !(fresh.contains(a) && fresh.contains(b)) {
                fresh.remove(a);
                fresh.remove(b);
            }
        }
        fresh
    }
}

fn version(data: &Value) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_vec(data).unwrap_or_default().hash(&mut h);
    h.finish() & VERSION_MASK
}
fn without(mut v: Value, keys: &[&str]) -> Value {
    if let Some(o) = v.as_object_mut() {
        for k in keys {
            o.remove(*k);
        }
    }
    v
}

/// Builds one section's data on demand.
type Build<'a> = Box<dyn Fn() -> Value + 'a>;

/// The section objects of one snapshot, by name, except those in `skip`.
fn sections(snap: &Snapshot, skip: &BTreeSet<&str>) -> Vec<(&'static str, Value)> {
    let to = |v: &dyn erased::Ser| v.value();
    let market = snap.market.as_ref();
    let all: Vec<(&'static str, Build<'_>)> = vec![
        (
            "clock",
            Box::new(|| {
                json!({
                    "now_ms": snap.now_ms,
                    "remaining_ms": market.map(|m| m.remaining_ms),
                    "elapsed_fraction": market.map(|m| m.elapsed_fraction),
                })
            }),
        ),
        (
            "market",
            Box::new(|| without(to(&snap.market), &["remaining_ms", "elapsed_fraction"])),
        ),
        (
            "benchmark",
            Box::new(|| without(to(&snap.benchmark), &["horizons", "target_path"])),
        ),
        (
            "benchmark_horizons",
            Box::new(
                || json!({"horizons": to(&snap.benchmark.horizons), "target_path": to(&snap.benchmark.target_path)}),
            ),
        ),
        ("quotes", Box::new(|| to(&snap.quotes))),
        ("book", Box::new(|| to(&snap.book))),
        ("microstructure", Box::new(|| to(&snap.microstructure))),
        ("flow", Box::new(|| to(&snap.flow))),
        (
            "sources",
            Box::new(|| Value::Array(snap.sources.iter().map(source_row).collect())),
        ),
        ("previous_market", Box::new(|| to(&snap.previous_market))),
        ("rollover", Box::new(|| to(&snap.rollover))),
        ("diagnostics", Box::new(|| to(&snap.diagnostics))),
        (
            "context",
            Box::new(|| without(to(&snap.context), &["candles", "horizons", "deviation"])),
        ),
        (
            "context_horizons",
            Box::new(
                || json!({"horizons": to(&snap.context.horizons), "deviation": to(&snap.context.deviation)}),
            ),
        ),
        (
            "coinbase",
            Box::new(|| without(to(&snap.coinbase), &["trades", "windows"])),
        ),
        ("coinbase_windows", Box::new(|| to(&snap.coinbase.windows))),
        ("constituents", Box::new(|| to(&snap.feeds.constituents))),
        ("binance", Box::new(|| to(&snap.feeds.binance))),
        ("derivatives", Box::new(|| to(&snap.feeds.derivatives))),
        ("implied_vol", Box::new(|| to(&snap.feeds.implied_vol))),
        ("macro", Box::new(|| to(&snap.feeds.macro_))),
    ];
    all.into_iter()
        .filter(|(name, _)| !skip.contains(name))
        .map(|(name, build)| (name, build()))
        .collect()
}

/// A `sources` row without its clocks and quotes: it changes only when the
/// connection's state, counters or last error change. Clocks are in
/// `source_clocks`; quotes in the `venues` series and `constituents`.
fn source_row(s: &Source) -> Value {
    json!({
        "id": s.id,
        "label": s.label,
        "state": s.state,
        "reconnects": s.reconnects,
        "gaps": s.gaps,
        "time_semantics": s.time_semantics,
        "comparison_state": s.comparison_state,
        "last_error": s.last_error,
    })
}
/// `{id: [source_ms, received_ms]}` for every `sources` row.
fn source_clocks(sources: &[Source]) -> Value {
    Value::Object(
        sources
            .iter()
            .map(|s| (s.id.clone(), json!([s.source_ms, s.received_ms])))
            .collect(),
    )
}

/// serde_json::to_value through a trait object, so `sections` can list fields of
/// different types in one table.
mod erased {
    pub trait Ser {
        fn value(&self) -> serde_json::Value;
    }
    impl<T: serde::Serialize> Ser for T {
        fn value(&self) -> serde_json::Value {
            serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
        }
    }
}

/// A named output column computed from one series item.
type Column<'a, T> = (&'static str, &'a dyn Fn(&T) -> Value);

/// Columns of a series reply.
type Columns = BTreeMap<&'static str, Vec<Value>>;
/// Folds the rows of a reset into the columns sent.
type Fold<'a, T> = &'a dyn Fn(&[(u64, &T)]) -> Columns;

/// Whether a poll is a reset, and the sequence number the reply starts after.
fn reply_start<T>(
    ring: &Ring<T>,
    cursor: Option<u64>,
    full: bool,
    cutoff_ms: i64,
    ts: impl Fn(&T) -> i64,
) -> (bool, u64) {
    let held = cursor.filter(|c| !full && *c + 1 >= ring.first_seq() && *c <= ring.last_seq());
    match held {
        Some(c) => (false, c),
        None => {
            // The first kept point at or after the cutoff.
            let newer = ring.iter().rev().take_while(|t| ts(t) >= cutoff_ms).count() as u64;
            (true, ring.last_seq() - newer)
        }
    }
}

/// Points of one ring after `cursor`, or from `cutoff_ms` on a reset.
/// `fold`, when given, turns the rows of a reset into the columns sent instead
/// of one row per point.
fn series_out<T>(
    ring: &Ring<T>,
    cursor: Option<u64>,
    full: bool,
    cutoff_ms: i64,
    ts: impl Fn(&T) -> i64,
    columns: &[Column<'_, T>],
    fold: Option<Fold<'_, T>>,
) -> Option<SeriesOut> {
    let (reset, after) = reply_start(ring, cursor, full, cutoff_ms, ts);
    if !reset && after == ring.last_seq() {
        return None;
    }
    if let (true, Some(fold)) = (reset, fold) {
        let rows: Vec<(u64, &T)> = ring.since(after).collect();
        return Some(SeriesOut {
            reset,
            last_seq: ring.last_seq(),
            columns: fold(&rows),
        });
    }
    let mut out: BTreeMap<&'static str, Vec<Value>> = BTreeMap::new();
    out.insert("seq", Vec::new());
    for (name, _) in columns {
        out.insert(name, Vec::new());
    }
    for (seq, item) in ring.since(after) {
        out.get_mut("seq").expect("seq column").push(json!(seq));
        for (name, f) in columns {
            out.get_mut(name).expect("declared column").push(f(item));
        }
    }
    Some(SeriesOut {
        reset,
        last_seq: ring.last_seq(),
        columns: out,
    })
}

/// A reset of `kalshi_trades`: one row per (UTC second, ticker, taker side),
/// in time order. `yes` is the quantity-weighted mean; `seq` is that of the
/// group's last trade.
fn fold_kalshi_trades(rows: &[(u64, &KalshiTradeRec)]) -> BTreeMap<&'static str, Vec<Value>> {
    struct Acc {
        seq: u64,
        count: u64,
        qty_c: i64,
        yes_qty: f64,
        low: i64,
        high: i64,
        block: bool,
    }
    let mut groups: BTreeMap<(i64, &str, bool), Acc> = BTreeMap::new();
    for (seq, t) in rows {
        let a = groups
            .entry((t.ts_ms.div_euclid(1000), &*t.ticker, t.taker_yes))
            .or_insert(Acc {
                seq: 0,
                count: 0,
                qty_c: 0,
                yes_qty: 0.,
                low: i64::MAX,
                high: i64::MIN,
                block: false,
            });
        a.seq = a.seq.max(*seq);
        a.count += 1;
        a.qty_c += t.count_c;
        a.yes_qty += t.yes_price_e4 as f64 * t.count_c as f64;
        a.low = a.low.min(t.yes_price_e4);
        a.high = a.high.max(t.yes_price_e4);
        a.block |= t.block;
    }
    let mut out: BTreeMap<&'static str, Vec<Value>> = BTreeMap::new();
    for ((sec, ticker, taker_yes), a) in groups {
        let mut put = |k: &'static str, v: Value| out.entry(k).or_default().push(v);
        put("seq", json!(a.seq));
        put("ts", json!(sec * 1000));
        put("ticker", json!(ticker));
        put("id", Value::Null);
        let mean = if a.qty_c > 0 {
            a.yes_qty / a.qty_c as f64
        } else {
            a.low as f64
        };
        put("yes", json!(mean / 100.));
        put("qty", json!(a.qty_c as f64 / 100.));
        put("taker", json!(if taker_yes { "yes" } else { "no" }));
        put("block", json!(a.block));
        put("count", json!(a.count));
        put("low", json!(a.low as f64 / 100.));
        put("high", json!(a.high as f64 / 100.));
    }
    ensure_columns(
        &mut out,
        &[
            "seq", "ts", "ticker", "id", "yes", "qty", "taker", "block", "count", "low", "high",
        ],
    );
    out
}

/// A reset of `coinbase_trades`: one row per (UTC second, taker side).
fn fold_coinbase_trades(rows: &[(u64, &SpotTradeRec)]) -> BTreeMap<&'static str, Vec<Value>> {
    struct Acc {
        seq: u64,
        count: u64,
        size_e8: i64,
        price_size: f64,
        low: i64,
        high: i64,
    }
    let mut groups: BTreeMap<(i64, bool), Acc> = BTreeMap::new();
    for (seq, t) in rows {
        let a = groups
            .entry((t.ts_ms.div_euclid(1000), t.taker_buy))
            .or_insert(Acc {
                seq: 0,
                count: 0,
                size_e8: 0,
                price_size: 0.,
                low: i64::MAX,
                high: i64::MIN,
            });
        a.seq = a.seq.max(*seq);
        a.count += 1;
        a.size_e8 += t.size_e8;
        a.price_size += t.price_c as f64 * t.size_e8 as f64;
        a.low = a.low.min(t.price_c);
        a.high = a.high.max(t.price_c);
    }
    let mut out: BTreeMap<&'static str, Vec<Value>> = BTreeMap::new();
    for ((sec, taker_buy), a) in groups {
        let mut put = |k: &'static str, v: Value| out.entry(k).or_default().push(v);
        put("seq", json!(a.seq));
        put("ts", json!(sec * 1000));
        put("id", Value::Null);
        let mean = if a.size_e8 > 0 {
            a.price_size / a.size_e8 as f64
        } else {
            a.low as f64
        };
        put("price", json!(mean / 100.));
        put("size", json!(a.size_e8 as f64 / 1e8));
        put("taker", json!(if taker_buy { "buy" } else { "sell" }));
        put("count", json!(a.count));
        put("low", json!(a.low as f64 / 100.));
        put("high", json!(a.high as f64 / 100.));
    }
    ensure_columns(
        &mut out,
        &[
            "seq", "ts", "id", "price", "size", "taker", "count", "low", "high",
        ],
    );
    out
}

/// An empty reset still names every column.
fn ensure_columns(out: &mut BTreeMap<&'static str, Vec<Value>>, names: &[&'static str]) {
    for n in names {
        out.entry(n).or_default();
    }
}

fn opt_scaled(v: Option<i64>, scale: f64) -> Value {
    v.map_or(Value::Null, |v| json!(v as f64 / scale))
}

impl State {
    /// `cutoff` is where a reset of the 24 h series starts (`history_ms` back);
    /// `trade_cutoff` where a reset of the two trade series starts.
    fn series_delta(
        &self,
        req: &DeltaRequest,
        full: bool,
        cutoff: i64,
        trade_cutoff: i64,
    ) -> BTreeMap<&'static str, SeriesOut> {
        let c = |name: &str| req.series.get(name).copied();
        let mut out = BTreeMap::new();
        let mut put = |name, s: Option<SeriesOut>| {
            if let Some(s) = s {
                out.insert(name, s);
            }
        };
        put(
            "brti",
            series_out(
                &self.brti,
                c("brti"),
                full,
                cutoff,
                |t| t.ts_ms,
                &[
                    ("ts", &|t| json!(t.ts_ms)),
                    ("v", &|t| opt_scaled(t.value_e8, 1e8)),
                    ("a", &|t| opt_scaled(t.avg60_e8, 1e8)),
                ],
                None,
            ),
        );
        put(
            "quotes",
            series_out(
                &self.quote_series,
                c("quotes"),
                full,
                cutoff,
                |q| q.ts_ms,
                &[
                    ("ts", &|q| json!(q.ts_ms)),
                    ("ticker", &|q| json!(&*q.ticker)),
                    ("bid", &|q| opt_scaled(q.yes_bid_e4, 100.)),
                    ("ask", &|q| opt_scaled(q.yes_ask_e4, 100.)),
                    ("bid_size", &|q| opt_scaled(q.yes_bid_size_c, 100.)),
                    ("ask_size", &|q| opt_scaled(q.yes_ask_size_c, 100.)),
                ],
                None,
            ),
        );
        put(
            "kalshi_trades",
            series_out(
                &self.kalshi_trade_series,
                c("kalshi_trades"),
                full,
                trade_cutoff,
                |t| t.ts_ms,
                &[
                    ("ts", &|t| json!(t.ts_ms)),
                    ("ticker", &|t| json!(&*t.ticker)),
                    ("id", &|t| json!(t.id)),
                    ("yes", &|t| json!(t.yes_price_e4 as f64 / 100.)),
                    ("qty", &|t| json!(t.count_c as f64 / 100.)),
                    ("taker", &|t| json!(if t.taker_yes { "yes" } else { "no" })),
                    ("block", &|t| json!(t.block)),
                ],
                Some(&fold_kalshi_trades),
            ),
        );
        put(
            "coinbase_trades",
            series_out(
                &self.coinbase.trades,
                c("coinbase_trades"),
                full,
                trade_cutoff,
                |t| t.ts_ms,
                &[
                    ("ts", &|t| json!(t.ts_ms)),
                    ("id", &|t| json!(t.id)),
                    ("price", &|t| json!(t.price_c as f64 / 100.)),
                    ("size", &|t| json!(t.size_e8 as f64 / 1e8)),
                    ("taker", &|t| {
                        json!(if t.taker_buy { "buy" } else { "sell" })
                    }),
                ],
                Some(&fold_coinbase_trades),
            ),
        );
        put(
            "venues",
            series_out(
                &self.venue_series,
                c("venues"),
                full,
                cutoff,
                |v| v.ts_ms,
                &[
                    ("ts", &|v| json!(v.ts_ms)),
                    ("venue", &|v| json!(v.venue.id())),
                    ("bid", &|v| json!(v.bid)),
                    ("ask", &|v| json!(v.ask)),
                ],
                None,
            ),
        );
        out
    }
}

impl crate::feedhub::HubState {
    /// The round-2 series: forced liquidations and the Coinbase premium.
    fn series_delta(
        &self,
        req: &DeltaRequest,
        full: bool,
        cutoff: i64,
    ) -> Vec<(&'static str, SeriesOut)> {
        let c = |name: &str| req.series.get(name).copied();
        let mut out = Vec::new();
        if let Some(s) = series_out(
            &self.liquidations,
            c("liquidations"),
            full,
            cutoff,
            |l| l.ts_ms,
            &[
                ("ts", &|l| json!(l.ts_ms)),
                ("venue", &|l| json!(l.venue)),
                ("side", &|l| json!(if l.long { "long" } else { "short" })),
                ("qty", &|l| json!(l.qty_btc)),
                ("price", &|l| json!(l.price)),
                ("usd", &|l| json!(l.qty_btc * l.price)),
            ],
            None,
        ) {
            out.push(("liquidations", s));
        }
        if let Some(s) = series_out(
            &self.premium,
            c("premium"),
            full,
            cutoff,
            |p| p.ts_ms,
            &[
                ("ts", &|p| json!(p.ts_ms)),
                ("bp", &|p| json!(p.bp)),
                ("coinbase", &|p| json!(p.coinbase_mid)),
                ("binance_usd", &|p| json!(p.binance_usd)),
                ("usdt_usd", &|p| json!(p.usdt_usd)),
            ],
            None,
        ) {
            out.push(("premium", s));
        }
        out
    }
}

impl Engine {
    /// One `get_delta` reply for the client's cursor.
    pub fn delta(&self, req: &DeltaRequest) -> DeltaResponse {
        self.delta_at(req, now_ms())
    }
    pub(crate) fn delta_at(&self, req: &DeltaRequest, now: i64) -> DeltaResponse {
        let full = req.session.as_deref() != Some(self.session.as_str());
        let history = req
            .history_ms
            .unwrap_or(DEFAULT_HISTORY_MS)
            .clamp(0, MAX_HISTORY_MS);
        // Trades reset over `history_ms`, the client's 30-minute view, so the
        // 30m contracts strip is whole after a restart; never further back
        // than the start of the window two before the current one.
        let window_start = now.div_euclid(WINDOW_MS) * WINDOW_MS;
        let trade_cutoff = (now - history).max(window_start - 2 * WINDOW_MS);
        // Held sections still current are not built.
        let publication = self.hub.with(|h| h.publications);
        let fresh = self
            .delta_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .fresh(now, publication);
        let (mut snap, mut series, desk, candles_brti, candles_coinbase) = self.with_state(|s| {
            let snap = s.snapshot_with(now, false);
            let series = s.series_delta(req, full, now - history, trade_cutoff);
            let desk = s.desk_sections(now, &fresh);
            let brti = s.brti_bars.store.since(req.candles_brti.filter(|_| !full));
            let coinbase = s
                .coinbase
                .minutes
                .since(req.candles_coinbase.filter(|_| !full));
            (snap, series, desk, brti, coinbase)
        });
        snap.context = self.context.snapshot_with(now, false);
        self.hub.attach(&mut snap, now);
        series.extend(self.hub.with(|h| h.series_delta(req, full, now - history)));
        let mut built = self::sections(&snap, &fresh);
        if !fresh.contains("source_clocks") {
            built.push(("source_clocks", source_clocks(&snap.sources)));
        }
        built.extend(desk);
        let mut cache = self.delta_cache.lock().unwrap_or_else(|p| p.into_inner());
        let mut all: Vec<(&'static str, u64, Value)> =
            Vec::with_capacity(built.len() + fresh.len());
        for (name, data) in built {
            let v = version(&data);
            if let Some((_, hold)) = HELD.iter().find(|(n, _)| *n == name) {
                cache
                    .held
                    .insert(name, (bucket(*hold, now, publication), v, data.clone()));
            }
            all.push((name, v, data));
        }
        for name in &fresh {
            if let Some((_, v, data)) = cache.held.get(name) {
                all.push((name, *v, data.clone()));
            }
        }
        drop(cache);
        let mut sections = BTreeMap::new();
        for (name, v, data) in all {
            if full || req.sections.get(name) != Some(&v) {
                sections.insert(name, SectionOut { version: v, data });
            }
        }
        let (reset, revision, bars, removed, oldest) = self
            .context
            .candles_since(req.candles.filter(|_| !full), now);
        let candles = (reset || !bars.is_empty() || !removed.is_empty()).then_some(CandlesOut {
            reset,
            revision,
            oldest,
            bars,
            removed,
        });
        let changed =
            |b: BarsOut| (b.reset || !b.bars.is_empty() || !b.removed.is_empty()).then_some(b);
        DeltaResponse {
            contract: CONTRACT_VERSION,
            session: self.session.clone(),
            now_ms: now,
            full,
            sections,
            series,
            candles,
            candles_brti: changed(candles_brti),
            candles_coinbase: changed(candles_coinbase),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, context::Candle, series::*};

    const PARTS: [&str; 3] = ["candles", "candles_brti", "candles_coinbase"];
    /// One candle part as the client holds it: bars by key, and the revision.
    type Part = (BTreeMap<(u32, i64), Value>, Option<u64>);

    /// The CONTRACT.md reducer, in Rust.
    #[derive(Default, Debug, PartialEq)]
    struct Client {
        session: Option<String>,
        sections: BTreeMap<String, Value>,
        versions: BTreeMap<String, u64>,
        series: BTreeMap<String, (u64, BTreeMap<String, Vec<Value>>)>,
        parts: BTreeMap<&'static str, Part>,
    }
    impl Client {
        fn cursor(&self, history_ms: i64) -> DeltaRequest {
            let rev = |k: &str| self.parts.get(k).and_then(|p| p.1);
            DeltaRequest {
                session: self.session.clone(),
                history_ms: Some(history_ms),
                sections: self.versions.clone(),
                series: self.series.iter().map(|(k, v)| (k.clone(), v.0)).collect(),
                candles: rev("candles"),
                candles_brti: rev("candles_brti"),
                candles_coinbase: rev("candles_coinbase"),
            }
        }
        fn apply(&mut self, r: DeltaResponse) {
            let r: Value = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
            if r["full"] == true {
                *self = Client::default();
            }
            self.session = r["session"].as_str().map(str::to_owned);
            for (name, s) in r["sections"].as_object().unwrap() {
                self.sections.insert(name.clone(), s["data"].clone());
                self.versions
                    .insert(name.clone(), s["version"].as_u64().unwrap());
            }
            for (name, d) in r["series"].as_object().unwrap() {
                let entry = self.series.entry(name.clone()).or_default();
                if d["reset"] == true {
                    entry.1.clear();
                }
                for (col, vals) in d["columns"].as_object().unwrap() {
                    entry
                        .1
                        .entry(col.clone())
                        .or_default()
                        .extend(vals.as_array().unwrap().iter().cloned());
                }
                entry.0 = d["last_seq"].as_u64().unwrap();
            }
            for part in PARTS {
                let Some(c) = r[part].as_object() else {
                    continue;
                };
                let (bars, revision) = self.parts.entry(part).or_default();
                if c["reset"] == true {
                    bars.clear();
                }
                for b in c["bars"].as_array().unwrap() {
                    bars.insert(
                        (
                            b["interval_seconds"].as_u64().unwrap() as u32,
                            b["start_ms"].as_i64().unwrap(),
                        ),
                        b.clone(),
                    );
                }
                for k in c["removed"].as_array().unwrap() {
                    bars.remove(&(k[0].as_u64().unwrap() as u32, k[1].as_i64().unwrap()));
                }
                for (g, t) in c["oldest"].as_object().unwrap() {
                    let g: u32 = g.parse().unwrap();
                    let t = t.as_i64().unwrap();
                    bars.retain(|(grid, start), _| *grid != g || *start >= t);
                }
                *revision = c["revision"].as_u64();
            }
        }
    }

    fn bar(interval: u32, start: i64, close: f64, complete: bool) -> Candle {
        Candle {
            interval_seconds: interval,
            start_ms: start,
            open: 62000.,
            high: close.max(62000.),
            low: close.min(62000.),
            close,
            vwap: Some(62000.),
            volume_btc: 1.,
            trades: 3,
            complete,
        }
    }

    #[test]
    fn increments_rebuild_the_same_state_as_a_full_reply() {
        let engine = Engine::new(Config::load());
        let start = 1_795_043_700_000_i64; // a 15-minute boundary
        let mut client = Client::default();
        let mut polls = 0;
        let mut bytes_incremental = 0;
        for step in 0..600_i64 {
            let now = start + step * 200;
            engine.with_state(|s| {
                let v = format!("{}.{:02}000000", 62000 + step / 7, step % 100);
                let frame = json!({"type":"cfbenchmarks_value_5hz","sid":1,"seq":step+1,"msg":{"index_id":"BRTI","value_usd":v,"source_ts_ms":now,"received_at":now+15,"data":"{}"}});
                s.brti_frame(&frame, now + 20);
                if step % 5 == 0 {
                    let one = json!({"type":"cfbenchmarks_value","msg":{"index_id":"BRTI","data":{"time":now,"value":v},"avg_60s_data":{"value":"62001.00000000","window_size":60,"window_start_ts_ms":now-60000,"window_end_ts_exclusive":now}}});
                    s.brti_frame(&one, now + 60);
                    s.sample_venues(now, (Some(62000.5), Some(62001.5)), &[]);
                }
                if step % 37 == 0 {
                    s.coinbase.trades.push(SpotTradeRec { ts_ms: now, id: step as u64, price_c: 6_200_000 + step, size_e8: 1_000_000, taker_buy: step % 2 == 0 });
                }
                if step == 300 {
                    // Evict the oldest venue samples as a full ring would.
                    s.venue_series.prune_front(|v| v.ts_ms < start + 10_000);
                }
                s.update_bars(now);
            });
            if step % 25 == 0 {
                engine.context.insert_bar(
                    bar(60, start + step / 300 * 60_000, 62000. + step as f64, false),
                    now,
                    true,
                );
                engine
                    .context
                    .insert_bar(bar(300, start, 62000. + step as f64, false), now, true);
            }
            if step % 3 == 0 {
                let r = engine.delta_at(&client.cursor(86_400_000), now);
                bytes_incremental += serde_json::to_vec(&r).unwrap().len();
                if polls > 0 {
                    assert!(!r.full);
                }
                client.apply(r);
                polls += 1;
            }
        }
        let end = start + 600 * 200;
        let last = engine.delta_at(&client.cursor(86_400_000), end);
        client.apply(last);
        let full = engine.delta_at(
            &DeltaRequest {
                history_ms: Some(86_400_000),
                ..DeltaRequest::default()
            },
            end,
        );
        assert!(full.full);
        let mut rebuilt = Client::default();
        rebuilt.apply(full);
        // Compare everything except the clock-dependent sections, which the last
        // two calls computed at the same `now` anyway.
        assert_eq!(client.sections, rebuilt.sections);
        assert_eq!(client.parts, rebuilt.parts);
        for part in PARTS {
            assert!(!rebuilt.parts[part].0.is_empty(), "{part}");
        }
        // BRTI bars: two whole minutes of 5 Hz ticks and the forming third.
        let brti = &rebuilt.parts["candles_brti"].0;
        assert_eq!(brti[&(60, start)]["trades"], 300);
        assert_eq!(brti[&(60, start)]["complete"], true);
        assert_eq!(brti[&(60, start)]["volume_btc"], Value::Null);
        // Bars fold new ticks once a second: the last fold (at step 595) held
        // 296 ticks of the second minute.
        assert_eq!(brti[&(900, start)]["trades"], 300 + 296);
        // Coinbase bars carry the BTC volume of the trades pushed above.
        let cb = &rebuilt.parts["candles_coinbase"].0;
        assert_eq!(cb[&(60, start)]["volume_btc"], json!(0.09));
        // Series: the increments client keeps points the full reply no longer
        // has (evicted venue samples); everything the full reply has matches.
        for (name, (last_seq, cols)) in &rebuilt.series {
            let (inc_seq, inc) = &client.series[name];
            assert_eq!(last_seq, inc_seq, "{name}");
            // A reset of a trade series is folded per second and side; the
            // rows are compared in `trade_reset_rows_are_folded_per_second_and_side`.
            if name.ends_with("_trades") {
                continue;
            }
            let n = cols["seq"].len();
            for (col, vals) in cols {
                let tail = &inc[col][inc[col].len() - n..];
                assert_eq!(tail, &vals[..], "{name}.{col}");
            }
        }
        assert!(client.series["brti"].1["seq"].len() >= 600);
        assert!(polls > 100 && bytes_incremental > 0);
        // A reply for an unchanged cursor carries no sections except the clock.
        let quiet = engine.delta_at(&client.cursor(86_400_000), end);
        assert!(quiet.series.is_empty() && quiet.candles.is_none());
        assert!(quiet.candles_brti.is_none() && quiet.candles_coinbase.is_none());
        assert_eq!(
            quiet.sections.keys().copied().collect::<Vec<_>>(),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn contract_request_shapes_deserialize() {
        // The CONTRACT.md example, as the interface sends it through invoke().
        let r: DeltaRequest = serde_json::from_value(json!({
            "session": "5f1c0d9a2b7e4410",
            "history_ms": 1800000,
            "sections": {"market": 4417270365812_u64, "benchmark": 991204511},
            "series": {"brti": 18235, "quotes": 3611},
            "candles": 1442
        }))
        .unwrap();
        assert_eq!(r.series["brti"], 18235);
        assert_eq!(r.candles, Some(1442));
        let empty: DeltaRequest = serde_json::from_value(json!({})).unwrap();
        assert!(empty.session.is_none() && empty.sections.is_empty());
        let nulls: DeltaRequest =
            serde_json::from_value(json!({"session": null, "candles": null})).unwrap();
        assert!(nulls.candles.is_none());
        // Versions fit a JavaScript number exactly.
        let engine = Engine::new(Config::load());
        let full = engine.delta_at(&empty, 1_795_043_700_000);
        assert!(full.sections.values().all(|s| s.version < (1 << 53)));
    }
    #[test]
    fn stale_session_or_evicted_cursor_resets() {
        let engine = Engine::new(Config::load());
        let now = 1_795_043_700_000;
        let full = engine.delta_at(&DeltaRequest::default(), now);
        assert!(full.full && full.candles.as_ref().unwrap().reset);
        let mut req = DeltaRequest {
            session: Some("not-this-run".into()),
            ..DeltaRequest::default()
        };
        assert!(engine.delta_at(&req, now).full);
        req.session = Some(engine.session.clone());
        engine.with_state(|s| {
            for n in 0..10 {
                s.brti.push(BrtiTick {
                    ts_ms: now - 10_000 + n * 1000,
                    value_e8: Some(1),
                    avg60_e8: None,
                });
            }
            s.brti.prune_front(|t| t.ts_ms < now - 5000);
        });
        req.series.insert("brti".into(), 2);
        let r = engine.delta_at(&req, now);
        assert!(!r.full);
        let brti = &r.series["brti"];
        assert!(brti.reset);
        assert_eq!(brti.columns["seq"].len(), 5);
        req.series.insert("brti".into(), 8);
        let r = engine.delta_at(&req, now);
        assert!(!r.series["brti"].reset);
        assert_eq!(r.series["brti"].columns["seq"], vec![json!(9), json!(10)]);
    }

    /// Held sections are reused within their period; a list and its quote
    /// columns are rebuilt together.
    #[test]
    fn held_sections_and_pairs() {
        let mut c = DeltaCache::default();
        let now = 1_795_043_700_100;
        for (name, _) in HELD {
            c.held
                .insert(name, (bucket(Hold::Every(500), now, 0), 1, Value::Null));
        }
        let fresh = c.fresh(now, 0);
        assert!(fresh.contains("constituents") && fresh.contains("kalshi_ladder_quotes"));
        // Once-a-second sections stored with a 500 ms period number are not current.
        assert!(!fresh.contains("source_clocks"));
        // One half of a pair out of date: both are rebuilt.
        c.held.insert("kalshi_ladder_quotes", (0, 1, Value::Null));
        let fresh = c.fresh(now, 0);
        assert!(!fresh.contains("kalshi_ladder") && !fresh.contains("kalshi_ladder_quotes"));
        assert!(fresh.contains("kalshi_macro") && fresh.contains("kalshi_macro_live"));
        // The next half second: nothing held at 500 ms is current.
        assert!(!c.fresh(now + 400, 0).contains("constituents"));
        // Published sections follow the publication count.
        c.held.insert("derivatives", (7, 1, Value::Null));
        assert!(c.fresh(now, 7).contains("derivatives"));
        assert!(!c.fresh(now, 8).contains("derivatives"));
    }

    /// A reset of the trade series covers `history_ms` (the
    /// 30m view), at most back to the window two before the current one; the
    /// 24 h series keep `history_ms`.
    #[test]
    fn trade_series_reset_covers_the_30m_view() {
        let engine = Engine::new(Config::load());
        let window = 1_795_043_700_000_i64;
        let now = window + 400_000;
        let min = 60_000;
        engine.with_state(|s| {
            for ago in [40, 25, 20, 1] {
                let ticker = s.intern("KXBTC15M-TEST");
                s.kalshi_trade_series.push(KalshiTradeRec {
                    ts_ms: now - ago * min,
                    ticker,
                    id: format!("t{ago}"),
                    yes_price_e4: 5000,
                    count_c: 100,
                    taker_yes: true,
                    block: false,
                });
                s.coinbase.trades.push(SpotTradeRec {
                    ts_ms: now - ago * min,
                    id: ago as u64,
                    price_c: 6_200_000,
                    size_e8: 1,
                    taker_buy: true,
                });
            }
            for ago in [29, 25] {
                s.brti.push(BrtiTick {
                    ts_ms: now - ago * min,
                    value_e8: Some(1),
                    avg60_e8: None,
                });
            }
        });
        let ts = |r: &DeltaResponse, name: &str| r.series[name].columns["ts"].clone();
        let full = engine.delta_at(&DeltaRequest::default(), now);
        // 30 minutes back, so the trade 25 minutes ago (before the previous
        // window's open at now − 21 min 40 s) is in the reset.
        let recent = vec![
            json!(now - 25 * min),
            json!(now - 20 * min),
            json!(now - min),
        ];
        assert_eq!(ts(&full, "kalshi_trades"), recent);
        assert_eq!(ts(&full, "coinbase_trades"), recent);
        // A longer history_ms stops at window − 30 min = now − 36 min 40 s.
        let long = engine.delta_at(
            &DeltaRequest {
                history_ms: Some(24 * 60 * min),
                ..DeltaRequest::default()
            },
            now,
        );
        assert_eq!(ts(&long, "kalshi_trades"), recent);
        assert_eq!(
            ts(&full, "brti"),
            vec![json!(now - 29 * min), json!(now - 25 * min)]
        );
        // A shorter history_ms shortens the trade reset too.
        let short = engine.delta_at(
            &DeltaRequest {
                history_ms: Some(10 * min),
                ..DeltaRequest::default()
            },
            now,
        );
        assert_eq!(ts(&short, "kalshi_trades"), vec![json!(now - min)]);
        assert!(short.series["brti"].reset && ts(&short, "brti").is_empty());
    }

    /// T4: a reset of the trade series carries one row per (second, taker
    /// side) with the same count, quantity, price-weighted sum, low, high and
    /// block as the raw rows; the next delta continues from the cursor.
    #[test]
    fn trade_reset_rows_are_folded_per_second_and_side() {
        let engine = Engine::new(Config::load());
        let window = 1_795_043_700_000_i64;
        let now = window + 400_000;
        let s0 = now - 30_000;
        // (ms offset in the second, ticker, yes price e4, qty c, taker_yes, block)
        let kalshi = [
            (10, "KXA", 4000, 100, true, false),
            (400, "KXA", 4200, 300, true, true),
            (900, "KXA", 4100, 200, false, false),
            (950, "KXB", 7000, 500, true, false),
            (1100, "KXA", 4300, 100, true, false),
        ];
        let spot = [
            (5, 6_200_000, 50_000_000, true),
            (500, 6_200_100, 150_000_000, true),
            (800, 6_199_900, 100_000_000, false),
            (1500, 6_200_200, 10_000_000, false),
        ];
        let push = |s: &mut crate::State, upto: usize| {
            for (i, (off, tk, y, q, ty, b)) in kalshi.iter().enumerate().take(upto) {
                let ticker = s.intern(tk);
                s.kalshi_trade_series.push(KalshiTradeRec {
                    ts_ms: s0 + off,
                    ticker,
                    id: format!("t{i}"),
                    yes_price_e4: *y,
                    count_c: *q,
                    taker_yes: *ty,
                    block: *b,
                });
            }
        };
        engine.with_state(|s| {
            push(s, 4);
            for (i, (off, p, z, tb)) in spot.iter().enumerate().take(3) {
                s.coinbase.trades.push(SpotTradeRec {
                    ts_ms: s0 + off,
                    id: i as u64,
                    price_c: *p,
                    size_e8: *z,
                    taker_buy: *tb,
                });
            }
        });
        let full = engine.delta_at(&DeltaRequest::default(), now);
        let k = &full.series["kalshi_trades"];
        assert!(k.reset);
        let col = |name: &str| k.columns[name].clone();
        // Three groups: (KXA, yes), (KXA, no), (KXB, yes), all in second s0.
        assert_eq!(col("ts").len(), 3);
        assert!(col("ts").iter().all(|t| *t == json!(s0)));
        assert!(col("id").iter().all(Value::is_null));
        let row = |tk: &str, taker: &str| {
            (0..3)
                .find(|i| col("ticker")[*i] == json!(tk) && col("taker")[*i] == json!(taker))
                .expect("group present")
        };
        let a_yes = row("KXA", "yes");
        // Raw: 2 trades, qty 4.0, sum qty*yes = 1*40 + 3*42 = 166, low 40, high 42, block.
        assert_eq!(col("count")[a_yes], json!(2));
        assert_eq!(col("qty")[a_yes], json!(4.0));
        let mean = col("yes")[a_yes].as_f64().unwrap();
        assert!((mean * 4.0 - 166.0).abs() < 1e-9, "{mean}");
        assert_eq!(col("low")[a_yes], json!(40.0));
        assert_eq!(col("high")[a_yes], json!(42.0));
        assert_eq!(col("block")[a_yes], json!(true));
        assert_eq!(col("seq")[a_yes], json!(2));
        let a_no = row("KXA", "no");
        assert_eq!(col("count")[a_no], json!(1));
        assert_eq!(col("block")[a_no], json!(false));
        assert_eq!(col("seq")[a_no], json!(3));
        let b_yes = row("KXB", "yes");
        assert_eq!(col("qty")[b_yes], json!(5.0));
        assert_eq!(col("seq")[b_yes], json!(4));
        assert_eq!(k.last_seq, 4);

        let c = &full.series["coinbase_trades"];
        assert!(c.reset && c.columns["ts"].len() == 2);
        let cc = |name: &str, i: usize| c.columns[name][i].clone();
        let buy = (0..2).find(|i| cc("taker", *i) == json!("buy")).unwrap();
        assert_eq!(cc("count", buy), json!(2));
        assert_eq!(cc("size", buy), json!(2.0));
        let sum = cc("price", buy).as_f64().unwrap() * 2.0;
        // 0.5 * 62000.00 + 1.5 * 62001.00 = 124001.50
        assert!((sum - 124_001.5).abs() < 1e-6, "{sum}");
        assert_eq!(cc("low", buy), json!(62000.0));
        assert_eq!(cc("high", buy), json!(62001.0));
        assert!(c.columns["id"].iter().all(Value::is_null));

        // The next poll continues from the cursor with raw rows: one new
        // Kalshi trade, one new Coinbase trade, nothing lost or doubled.
        engine.with_state(|s| {
            let ticker = s.intern("KXA");
            s.kalshi_trade_series.push(KalshiTradeRec {
                ts_ms: s0 + 1100,
                ticker,
                id: "t4".into(),
                yes_price_e4: 4300,
                count_c: 100,
                taker_yes: true,
                block: false,
            });
            s.coinbase.trades.push(SpotTradeRec {
                ts_ms: s0 + 1500,
                id: 3,
                price_c: 6_200_200,
                size_e8: 10_000_000,
                taker_buy: false,
            });
        });
        let next = engine.delta_at(
            &DeltaRequest {
                session: Some(full.session.clone()),
                series: [
                    ("kalshi_trades".to_string(), k.last_seq),
                    ("coinbase_trades".to_string(), c.last_seq),
                ]
                .into(),
                ..DeltaRequest::default()
            },
            now + 1000,
        );
        let nk = &next.series["kalshi_trades"];
        assert!(!nk.reset);
        assert_eq!(nk.columns["seq"], vec![json!(5)]);
        assert_eq!(nk.columns["id"], vec![json!("t4")]);
        assert!(!nk.columns.contains_key("count") && !nk.columns.contains_key("low"));
        let nc = &next.series["coinbase_trades"];
        assert!(!nc.reset && nc.columns["seq"].len() == 1);
        assert!(!nc.columns.contains_key("count") && !nc.columns.contains_key("high"));
    }

    /// C1: `sources` rows carry no clocks or quotes and are resent only when a
    /// row changes; `source_clocks` carries the clocks, at most once a second.
    #[test]
    fn sources_rows_and_clocks_are_separate_sections() {
        let engine = Engine::new(Config::load());
        let now = 1_795_043_700_000_i64;
        engine.with_state(|s| {
            let k = s.source("kraken");
            k.state = "live".into();
            k.bid = Some(62000.);
            k.ask = Some(62001.);
            k.source_ms = Some(now - 300);
            k.received_ms = Some(now - 200);
        });
        let full = engine.delta_at(&DeltaRequest::default(), now);
        let rows = full.sections["sources"].data.as_array().unwrap();
        let kraken = rows.iter().find(|r| r["id"] == "kraken").unwrap();
        let mut keys: Vec<_> = kraken.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "comparison_state",
                "gaps",
                "id",
                "label",
                "last_error",
                "reconnects",
                "state",
                "time_semantics"
            ]
        );
        assert_eq!(
            full.sections["source_clocks"].data["kraken"],
            json!([now - 300, now - 200])
        );
        let mut cursor = DeltaRequest {
            session: Some(full.session.clone()),
            sections: full
                .sections
                .iter()
                .map(|(k, v)| (k.to_string(), v.version))
                .collect(),
            ..DeltaRequest::default()
        };
        // A new receipt: no `sources` resend; clocks wait for the next second.
        engine.with_state(|s| s.source("kraken").received_ms = Some(now + 100));
        let r = engine.delta_at(&cursor, now + 150);
        assert!(!r.sections.contains_key("sources"));
        assert!(!r.sections.contains_key("source_clocks"));
        let r = engine.delta_at(&cursor, now + 1_000);
        assert!(!r.sections.contains_key("sources"));
        assert_eq!(
            r.sections["source_clocks"].data["kraken"],
            json!([now - 300, now + 100])
        );
        cursor
            .sections
            .insert("source_clocks".into(), r.sections["source_clocks"].version);
        // A state change resends the row.
        engine.with_state(|s| s.source("kraken").reconnects += 1);
        let r = engine.delta_at(&cursor, now + 1_200);
        assert_eq!(
            r.sections["sources"]
                .data
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == "kraken")
                .unwrap()["reconnects"],
            1
        );
        // get_snapshot keeps the full rows.
        let snap = serde_json::to_value(engine.snapshot()).unwrap();
        let row = snap["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "kraken")
            .cloned()
            .unwrap();
        assert!(row.get("bid").is_some() && row.get("received_ms").is_some());
    }
}
