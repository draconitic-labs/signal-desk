//! Read-only BTC15m observations. Fixed-point integers own book and tape arithmetic.
mod bars;
mod coinbase;
pub mod context;
mod context_feeds;
mod feeds;
mod history;
mod series;
mod stream;
// Round-2 public feeds: BRTI constituents, Binance, derivatives, live macro.
mod derivs;
mod feedhub;
mod macro_live;
mod venues;
mod wsfeed;
// Package B2b: other Kalshi markets, previous windows, time of day, calendar, landmarks.
mod desk;
mod kalshi_more;
mod reference;
mod windows;
pub use coinbase::{CoinbaseView, SpotTrade, WindowVolume};
pub use feeds::{KalshiSocket, connect_kalshi};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use series::{BrtiTick, KalshiTradeRec, QuoteSample, Ring, Venue, VenueSample};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
pub use stream::{CONTRACT_VERSION, DeltaRequest, DeltaResponse};
use tokio::sync::Notify;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[derive(Clone)]
pub struct Config {
    credential_path: PathBuf,
    private_key_path: PathBuf,
    /// Where the rolling 24 h history lives; None keeps everything in memory.
    history_dir: Option<PathBuf>,
}
impl Config {
    pub fn load() -> Self {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
            .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
            .unwrap_or_default()
            .join("signal-desk");
        Self {
            credential_path: std::env::var_os("SIGNAL_DESK_CREDENTIAL_FILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| base.join("key-id.json")),
            private_key_path: std::env::var_os("SIGNAL_DESK_PRIVATE_KEY_FILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| base.join("private-key.pem")),
            history_dir: std::env::var_os("SIGNAL_DESK_HISTORY_DIR")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute()),
        }
    }
    pub fn with_history_dir(mut self, dir: PathBuf) -> Self {
        self.history_dir = Some(dir);
        self
    }
}
impl Default for Config {
    fn default() -> Self {
        Self::load()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Market {
    pub ticker: String,
    pub event_ticker: String,
    pub title: String,
    pub open_ms: i64,
    pub close_ms: i64,
    pub strike: Option<f64>,
    pub strike_type: String,
    pub status: String,
    pub remaining_ms: i64,
    pub elapsed_fraction: f64,
    pub price_ranges: Vec<Value>,
    pub selection_state: String,
    pub volume_received_ms: Option<i64>,
    pub open_interest_received_ms: Option<i64>,
    pub volume_source: Option<String>,
    pub open_interest_source: Option<String>,
    pub volume: Option<f64>,
    pub open_interest: Option<f64>,
    /// "confirmed" when Kalshi REST or WebSocket supplied the strike, "computed"
    /// when it is the predecessor's settlement average computed here.
    #[serde(default)]
    pub strike_source: Option<String>,
    /// The strike computed from the predecessor's final minute, kept after confirmation.
    #[serde(default)]
    pub computed_strike: Option<f64>,
    #[serde(default)]
    pub computed_strike_count: Option<u32>,
    /// Local receipt time of the confirming REST response or WebSocket frame.
    #[serde(default)]
    pub strike_confirmed_ms: Option<i64>,
    /// Decimal places Kalshi rounds this series' strike to (custom_strike.round_digits).
    #[serde(default)]
    pub strike_decimals: Option<u32>,
    /// "rest" for a market listed by Kalshi REST, "computed" for the successor
    /// ticker derived from the series schedule at the close.
    #[serde(default)]
    pub identity_source: Option<String>,
}
#[derive(Clone, Debug, Serialize, Default)]
pub struct Average {
    pub value: Option<f64>,
    pub count: u64,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Range {
    pub low: f64,
    pub high: f64,
    pub range: f64,
}
#[derive(Clone, Debug, Serialize, Default)]
pub struct Benchmark {
    pub state: String,
    pub horizons: Vec<BenchmarkHorizon>,
    pub target_path: TargetPath,
    pub value: Option<f64>,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
    pub kalshi_received_ms: Option<i64>,
    pub sending_ms: Option<i64>,
    pub trailing: Option<Average>,
    pub final_minute: Option<Average>,
    pub delta_10s: Option<f64>,
    pub delta_30s: Option<f64>,
    pub delta_60s: Option<f64>,
    pub range_60s: Option<Range>,
    pub difference_from_strike: Option<f64>,
    pub difference_from_strike_bps: Option<f64>,
    /// Channel that delivered `value`: "5hz" (cfbenchmarks_value_5hz) or "1hz".
    pub channel: Option<String>,
    /// The current window's settlement average so far: one-second BRTI ticks in
    /// [close − 60 s, close), mean rounded half-up to the strike's decimals.
    pub settlement: Option<SettlementWindow>,
}
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct SettlementWindow {
    pub start_ms: i64,
    pub end_ms_exclusive: i64,
    pub count: u32,
    pub complete: bool,
    pub decimals: u32,
    pub mean: Option<f64>,
    pub rounded: Option<f64>,
}
/// BRTI's one-second samples against the target: the last 60 outside the final
/// minute (`basis` "last_60s"), the settlement samples of [close − 60 s, close)
/// inside it ("final_minute").
#[derive(Clone, Debug, Serialize, Default)]
pub struct TargetPath {
    pub basis: String,
    pub window_seconds: u32,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub count: u64,
    pub complete: bool,
    pub above_count: Option<u32>,
    pub below_count: Option<u32>,
    pub at_target_count: Option<u32>,
    pub crossings: Option<u32>,
    pub last_cross_ms: Option<i64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct BenchmarkHorizon {
    pub seconds: u32,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub count: u64,
    pub complete: bool,
    pub change_usd: Option<f64>,
    pub change_bps: Option<f64>,
    pub low: Option<f64>,
    pub high: Option<f64>,
    pub travel_usd: Option<f64>,
    pub range_usd: Option<f64>,
    pub range_position: Option<f64>,
    pub target_position: Option<f64>,
    pub below_high: Option<f64>,
    pub above_low: Option<f64>,
}
#[derive(Clone, Debug, Serialize, Default)]
pub struct Microstructure {
    pub top_bid_quantity: Option<f64>,
    pub top_ask_quantity: Option<f64>,
    pub top_imbalance: Option<f64>,
    pub band_cents: u32,
    pub band_bid_quantity: Option<f64>,
    pub band_ask_quantity: Option<f64>,
    pub band_imbalance: Option<f64>,
}
#[derive(Clone, Debug, Serialize, Default)]
pub struct Quotes {
    pub yes_bid_cents: Option<f64>,
    pub yes_ask_cents: Option<f64>,
    pub no_bid_cents: Option<f64>,
    pub no_ask_cents: Option<f64>,
    pub yes_bid_size: Option<f64>,
    pub yes_ask_size: Option<f64>,
    pub no_bid_size: Option<f64>,
    pub no_ask_size: Option<f64>,
    pub spread_cents: Option<f64>,
    pub valid: bool,
    pub last_received_ms: Option<i64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Level {
    pub price_cents: f64,
    pub quantity: f64,
    pub cumulative_quantity: f64,
}
#[derive(Clone, Debug, Serialize, Default)]
pub struct Book {
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
    pub synced: bool,
}
#[derive(Clone, Debug, Serialize, Default)]
pub struct Flow {
    pub window_seconds: u32,
    pub observed_seconds: f64,
    pub gross_quantity: f64,
    pub signed_quantity: f64,
    pub imbalance: Option<f64>,
    pub yes_quantity: f64,
    pub no_quantity: f64,
    pub yes_count: u64,
    pub no_count: u64,
    pub trade_count: u64,
    pub complete: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct Trade {
    pub id: String,
    pub ts_ms: i64,
    pub yes_price_cents: f64,
    pub no_price_cents: f64,
    pub quantity: f64,
    pub taker_side: String,
    pub is_block: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct Source {
    pub id: String,
    pub label: String,
    pub state: String,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
    pub reconnects: u64,
    pub gaps: u64,
    pub bid: Option<f64>,
    pub ask: Option<f64>,
    pub difference_from_brti: Option<f64>,
    pub time_semantics: String,
    pub comparison_state: String,
    /// The connection's most recent error (connect failure, server close, idle timeout).
    pub last_error: Option<String>,
}
impl Source {
    fn new(id: &str, label: &str) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            state: "connecting".into(),
            source_ms: None,
            received_ms: None,
            reconnects: 0,
            gaps: 0,
            bid: None,
            ask: None,
            difference_from_brti: None,
            time_semantics: match id {
                "coinbase" => "level2_batch engine time of the newest book change",
                "kraken" => "reported ticker time; may repeat on BBO updates",
                _ => "provider observation time",
            }
            .into(),
            comparison_state: "unavailable".into(),
            last_error: None,
        }
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct BenchmarkPoint {
    pub distance_from_strike: Option<f64>,
    pub avg60_distance_from_strike: Option<f64>,
    pub ts_ms: i64,
    pub value: Option<f64>,
    pub avg60: Option<f64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct QuotePoint {
    pub market_ticker: String,
    pub ts_ms: i64,
    pub bid_cents: Option<f64>,
    pub ask_cents: Option<f64>,
}
#[derive(Clone, Debug, Serialize, Default)]
pub struct History {
    pub benchmark: Vec<BenchmarkPoint>,
    pub quotes: Vec<QuotePoint>,
}
#[derive(Clone, Debug, Serialize)]
pub struct PreviousMarket {
    pub ticker: String,
    pub close_ms: i64,
    pub strike: Option<f64>,
    pub expiration_value: Option<f64>,
    pub result: Option<String>,
    pub status: String,
    /// [close − 60 s, close) one-second BRTI mean, rounded half-up, computed here.
    pub computed_expiration_value: Option<f64>,
    pub computed_count: Option<u32>,
}
/// The latest rollover: when the successor was bound, where its identity and
/// strike came from, and when Kalshi's first book and strike arrived.
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct Rollover {
    pub from_ticker: String,
    pub to_ticker: String,
    pub close_ms: i64,
    pub bound_ms: i64,
    /// "rest" when Kalshi listed the successor before the close, else "computed".
    pub identity_source: String,
    pub computed_strike: Option<f64>,
    pub computed_count: u32,
    pub first_book_ms: Option<i64>,
    pub strike_confirmed_ms: Option<i64>,
    pub confirmed_strike: Option<f64>,
    /// "websocket" (market_lifecycle_v2) or "rest".
    pub confirmed_by: Option<String>,
}
#[derive(Clone, Debug, Serialize, Default)]
pub struct Diagnostics {
    pub book_snapshots: u64,
    pub book_deltas: u64,
    pub trades: u64,
    pub benchmark_values: u64,
    pub benchmark_values_5hz: u64,
    pub rejected_messages: u64,
    pub subscription_errors: u64,
    pub history_loaded_records: u64,
    pub history_bytes_written: u64,
    pub history_write_errors: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub context: context::ContextSnapshot,
    pub microstructure: Microstructure,
    pub schema_version: u32,
    pub now_ms: i64,
    pub market: Option<Market>,
    pub benchmark: Benchmark,
    pub quotes: Quotes,
    pub book: Book,
    pub flow: Flow,
    pub trades: Vec<Trade>,
    pub sources: Vec<Source>,
    pub history: History,
    pub previous_market: Option<PreviousMarket>,
    pub diagnostics: Diagnostics,
    pub rollover: Option<Rollover>,
    pub coinbase: CoinbaseView,
    /// constituents, binance, derivatives, implied_vol, macro (CONTRACT.md).
    #[serde(flatten)]
    pub feeds: feedhub::FeedsView,
}

#[derive(Clone)]
pub struct Engine {
    config: Config,
    context: context::ContextEngine,
    state: Arc<Mutex<State>>,
    stopped: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    wake: Arc<Notify>,
    metadata_wake: Arc<Notify>,
    /// Wakes the market socket when the bound market changes.
    market_wake: Arc<Notify>,
    /// Identifies this run to `get_delta` clients (CONTRACT.md).
    session: String,
    hub: feedhub::Hub,
    /// Sections `get_delta` recomputes at most once a second.
    delta_cache: Arc<Mutex<stream::DeltaCache>>,
}
impl Engine {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            context: context::ContextEngine::new(),
            state: Arc::new(Mutex::new(State::new())),
            stopped: Arc::new(AtomicBool::new(false)),
            running: Arc::new(AtomicBool::new(false)),
            wake: Arc::new(Notify::new()),
            metadata_wake: Arc::new(Notify::new()),
            market_wake: Arc::new(Notify::new()),
            session: format!("{:016x}", rand::random::<u64>()),
            hub: feedhub::Hub::new(),
            delta_cache: Arc::new(Mutex::new(stream::DeltaCache::default())),
        }
    }
    pub async fn run(self) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let store = self.config.history_dir.clone().map(|dir| {
            let mut store = history::HistoryStore::new(dir);
            let loaded = self.with_state(|s| {
                let now = now_ms();
                let n = store.load(s, now);
                s.diagnostics.history_loaded_records = n as u64;
                // The saved 24 h becomes BRTI bars before the first reply.
                s.update_bars(now);
                n
            });
            eprintln!(
                "signal-desk history: loaded {loaded} records from {}",
                store.dir().display()
            );
            store
        });
        tokio::join!(
            feeds::run(self.clone()),
            self.context.clone().run(),
            history_writer(self.clone(), store),
            Box::pin(feedhub::run(self.clone())),
            desk::run(self.clone())
        );
        self.running.store(false, Ordering::SeqCst);
    }
    pub fn snapshot(&self) -> Snapshot {
        let now = now_ms();
        let mut snapshot = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot(now);
        snapshot.context = self.context.snapshot(now);
        self.hub.attach(&mut snapshot, now);
        snapshot
    }
    /// Connection counters of the round-2 feeds (measurement binaries).
    pub fn feed_stats(&self) -> Vec<feedhub::FeedStat> {
        self.hub.feed_stats(now_ms())
    }
    pub fn shutdown(&self) {
        self.context.shutdown();
        self.hub.shutdown();
        self.stopped.store(true, Ordering::SeqCst);
        self.wake.notify_waiters();
        self.metadata_wake.notify_waiters();
    }
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
    async fn pause(&self, millis: u64) {
        if !self.stopped() {
            tokio::select! { _ = tokio::time::sleep(std::time::Duration::from_millis(millis)) => {}, _ = self.wake.notified() => {} }
        }
    }
    fn with_state<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.state.lock().unwrap_or_else(|p| p.into_inner()))
    }
}

/// Appends new observations to the hour file once a second and keeps the
/// in-memory series to the last 24 h.
async fn history_writer(engine: Engine, store: Option<history::HistoryStore>) {
    let Some(mut store) = store else { return };
    while !engine.stopped() {
        engine.pause(1000).await;
        let now = now_ms();
        let text = engine.with_state(|s| {
            s.prune_series(now - history::RETAIN_MS);
            store.collect(s, now)
        });
        store.write(&text, now);
        engine.with_state(|s| {
            s.diagnostics.history_bytes_written = store.bytes_written;
            s.diagnostics.history_write_errors = store.write_errors;
        });
    }
    let text = engine.with_state(|s| store.collect(s, i64::MAX / 2));
    store.write(&text, now_ms());
}

/// Parse a decimal without floating-point rounding. Excess precision is rejected.
fn fixed(value: &Value, digits: u32) -> Option<i64> {
    let owned;
    let s = if let Some(s) = value.as_str() {
        s
    } else {
        owned = value.to_string();
        &owned
    };
    let (negative, s) = s.strip_prefix('-').map_or((false, s), |s| (true, s));
    let mut parts = s.split('.');
    let whole = parts.next()?;
    let fraction = parts.next().unwrap_or("");
    if parts.next().is_some()
        || whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    if fraction.len() > digits as usize && fraction[digits as usize..].bytes().any(|b| b != b'0') {
        return None;
    }
    let fraction = &fraction[..fraction.len().min(digits as usize)];
    let mut n = whole
        .parse::<i64>()
        .ok()?
        .checked_mul(10_i64.checked_pow(digits)?)?;
    if !fraction.is_empty() {
        n = n.checked_add(
            fraction
                .parse::<i64>()
                .ok()?
                .checked_mul(10_i64.checked_pow(digits - fraction.len() as u32)?)?,
        )?;
    }
    if negative { n.checked_neg() } else { Some(n) }
}
fn number(v: &Value) -> Option<f64> {
    let n = v.as_f64().or_else(|| v.as_str()?.parse().ok())?;
    n.is_finite().then_some(n)
}
fn timestamp(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| {
        chrono::DateTime::parse_from_rfc3339(v.as_str()?)
            .ok()
            .map(|d| d.timestamp_millis())
    })
}
fn price(v: &Value) -> Option<i64> {
    fixed(v, 4).filter(|n| (0..=10000).contains(n))
}
const HISTORY_LIMIT: usize = 1800;
// A small source/local clock skew may be observed, but future samples never
// qualify for current comparisons until the local clock reaches their source time.
const BRTI_FUTURE_TOLERANCE_MS: i64 = 1000;
const TAPE_LIMIT: usize = 20000;
const DEDUP_LIMIT: usize = 50000;
/// One BTC profile owns series, benchmark and public pairs; no runtime selector.
struct Profile {
    series: &'static str,
    index: &'static str,
    coinbase_pair: &'static str,
    kraken_pair: &'static str,
    _spot_currency: &'static str,
    _quantity_unit: &'static str,
}
const BTC: Profile = Profile {
    series: "KXBTC15M",
    index: "BRTI",
    coinbase_pair: "BTC-USD",
    kraken_pair: "BTC/USD",
    _spot_currency: "USD",
    _quantity_unit: "contracts",
};
fn push_bounded<T>(q: &mut VecDeque<T>, v: T, limit: usize) {
    q.push_back(v);
    while q.len() > limit {
        q.pop_front();
    }
}

#[derive(Default)]
struct ExactBook {
    bids: BTreeMap<i64, i64>,
    asks: BTreeMap<i64, i64>,
    sid: Option<u64>,
    seq: Option<u64>,
    synced: bool,
    received: Option<i64>,
}
impl ExactBook {
    fn replace(&mut self, frame: &Value, yes_scale: bool, received: i64) -> Result<(), ()> {
        let m = &frame["msg"];
        let mut bids = BTreeMap::new();
        let mut asks = BTreeMap::new();
        for (name, map) in [("yes_dollars_fp", &mut bids), ("no_dollars_fp", &mut asks)] {
            // Kalshi omits a side's key when that side has no levels (docs:
            // "This key will not exist if there are no Yes offers").
            let rows = match &m[name] {
                Value::Null => &Vec::new(),
                v => v.as_array().ok_or(())?,
            };
            for row in rows {
                let mut p = price(&row[0]).ok_or(())?;
                let q = fixed(&row[1], 2).filter(|q| *q >= 0).ok_or(())?;
                if name == "no_dollars_fp" && !yes_scale {
                    p = 10000 - p;
                }
                if q > 0 {
                    map.insert(p, q);
                }
            }
        }
        if bids
            .last_key_value()
            .zip(asks.first_key_value())
            .is_some_and(|((b, _), (a, _))| b > a)
        {
            return Err(());
        }
        self.bids = bids;
        self.asks = asks;
        self.sid = Some(frame["sid"].as_u64().ok_or(())?);
        self.seq = Some(frame["seq"].as_u64().ok_or(())?);
        self.synced = true;
        self.received = Some(received);
        Ok(())
    }
    fn delta(&mut self, frame: &Value, yes_scale: bool, received: i64) -> Result<(), ()> {
        let seq = frame["seq"].as_u64().ok_or(())?;
        if !self.synced
            || frame["sid"].as_u64() != self.sid
            || self.seq.and_then(|n| n.checked_add(1)) != Some(seq)
        {
            return Err(());
        }
        let m = &frame["msg"];
        let mut p = price(&m["price_dollars"]).ok_or(())?;
        let map = match m["side"].as_str() {
            Some("yes") => &mut self.bids,
            Some("no") => {
                if !yes_scale {
                    p = 10000 - p;
                }
                &mut self.asks
            }
            _ => return Err(()),
        };
        let q = map
            .get(&p)
            .copied()
            .unwrap_or(0)
            .checked_add(fixed(&m["delta_fp"], 2).ok_or(())?)
            .filter(|q| *q >= 0)
            .ok_or(())?;
        if q == 0 {
            map.remove(&p);
        } else {
            map.insert(p, q);
        }
        if self
            .bids
            .last_key_value()
            .zip(self.asks.first_key_value())
            .is_some_and(|((b, _), (a, _))| b > a)
        {
            return Err(());
        }
        self.seq = Some(seq);
        self.received = Some(received);
        Ok(())
    }
    fn microstructure(&self, valid: bool) -> Microstructure {
        let mut result = Microstructure {
            band_cents: 2,
            ..Microstructure::default()
        };
        if !valid || !self.synced {
            return result;
        }
        let bid = self.bids.last_key_value();
        let ask = self.asks.first_key_value();
        let bid_band = bid.map(|(&touch, _)| {
            self.bids
                .range(touch.saturating_sub(200)..=touch)
                .map(|(_, q)| i128::from(*q))
                .sum::<i128>()
        });
        let ask_band = ask.map(|(&touch, _)| {
            self.asks
                .range(touch..=touch.saturating_add(200))
                .map(|(_, q)| i128::from(*q))
                .sum::<i128>()
        });
        let imbalance = |b: i128, a: i128| {
            if b + a > 0 {
                Some((b - a) as f64 / (b + a) as f64)
            } else {
                None
            }
        };
        result.top_bid_quantity = bid.map(|(_, q)| *q as f64 / 100.);
        result.top_ask_quantity = ask.map(|(_, q)| *q as f64 / 100.);
        result.top_imbalance = bid
            .zip(ask)
            .and_then(|((_, b), (_, a))| imbalance(i128::from(*b), i128::from(*a)));
        result.band_bid_quantity = bid_band.map(|q| q as f64 / 100.);
        result.band_ask_quantity = ask_band.map(|q| q as f64 / 100.);
        result.band_imbalance = bid_band.zip(ask_band).and_then(|(b, a)| imbalance(b, a));
        result
    }
    fn quotes(&self, valid: bool) -> Quotes {
        if !valid || !self.synced {
            return Quotes::default();
        }
        let b = self.bids.last_key_value();
        let a = self.asks.first_key_value();
        Quotes {
            yes_bid_cents: b.map(|(p, _)| *p as f64 / 100.),
            yes_ask_cents: a.map(|(p, _)| *p as f64 / 100.),
            no_bid_cents: a.map(|(p, _)| (10000 - *p) as f64 / 100.),
            no_ask_cents: b.map(|(p, _)| (10000 - *p) as f64 / 100.),
            yes_bid_size: b.map(|(_, q)| *q as f64 / 100.),
            yes_ask_size: a.map(|(_, q)| *q as f64 / 100.),
            no_bid_size: a.map(|(_, q)| *q as f64 / 100.),
            no_ask_size: b.map(|(_, q)| *q as f64 / 100.),
            spread_cents: b.zip(a).map(|((b, _), (a, _))| (a - b) as f64 / 100.),
            valid: true,
            last_received_ms: self.received,
        }
    }
    fn view(&self, valid: bool) -> Book {
        if !valid || !self.synced {
            return Book::default();
        }
        fn levels<'a>(it: impl Iterator<Item = (&'a i64, &'a i64)>) -> Vec<Level> {
            let mut sum = 0_i128;
            it.take(12)
                .map(|(p, q)| {
                    sum += i128::from(*q);
                    Level {
                        price_cents: *p as f64 / 100.,
                        quantity: *q as f64 / 100.,
                        cumulative_quantity: sum as f64 / 100.,
                    }
                })
                .collect()
        }
        Book {
            bids: levels(self.bids.iter().rev()),
            asks: levels(self.asks.iter()),
            synced: true,
        }
    }
}
struct TapeEntry {
    trade: Trade,
    quantity: i64,
    received_ms: i64,
}
struct State {
    market: Option<Market>,
    previous: Option<PreviousMarket>,
    book: ExactBook,
    benchmark: Benchmark,
    benchmark_history: VecDeque<BenchmarkPoint>,
    /// Every BRTI value received (5 Hz, or 1 Hz when 5 Hz is absent) plus gap markers.
    brti: Ring<BrtiTick>,
    /// Source time of the newest 1 Hz frame whose averages were applied.
    last_average_ms: Option<i64>,
    quote_history: VecDeque<QuotePoint>,
    quote_series: Ring<QuoteSample>,
    kalshi_trade_series: Ring<KalshiTradeRec>,
    venue_series: Ring<VenueSample>,
    last_venue_sample_ms: i64,
    last_ticker: Option<Arc<str>>,
    sources: Vec<Source>,
    trades: VecDeque<Trade>,
    tape: VecDeque<TapeEntry>,
    ids: HashMap<String, i64>,
    coverage_start: Option<i64>,
    trade_seq: Option<(u64, u64)>,
    diagnostics: Diagnostics,
    lifecycle_until: i64,
    lifecycle_source_ms: Option<i64>,
    stream_volume_received_ms: Option<i64>,
    stream_oi_received_ms: Option<i64>,
    /// The successor Kalshi lists before the close (REST detail of the next ticker).
    upcoming: Option<Market>,
    /// A next ticker Kalshi answered 404 for: no successor to roll into.
    successor_absent: Option<String>,
    rollover: Option<Rollover>,
    rollover_hold_until: i64,
    coinbase: coinbase::CoinbaseState,
    desk: desk::Desk,
    /// One-minute BRTI bars with their 5- and 15-minute aggregates.
    brti_bars: bars::BrtiBars,
    bars_updated_ms: i64,
}
impl State {
    fn new() -> Self {
        Self {
            market: None,
            previous: None,
            book: ExactBook::default(),
            benchmark: Benchmark::default(),
            benchmark_history: VecDeque::new(),
            brti: Ring::new(series::BRTI_SERIES_LIMIT),
            last_average_ms: None,
            quote_history: VecDeque::new(),
            quote_series: Ring::new(series::SAMPLE_SERIES_LIMIT),
            kalshi_trade_series: Ring::new(series::KALSHI_TRADE_SERIES_LIMIT),
            venue_series: Ring::new(series::VENUE_SERIES_LIMIT),
            last_venue_sample_ms: i64::MIN / 2,
            last_ticker: None,
            sources: vec![
                Source::new("kalshi", "Kalshi book / tape"),
                Source::new("brti", "CF BRTI"),
                Source::new("coinbase", "Coinbase BTC-USD level2_batch"),
                Source::new("kraken", "Kraken BTC/USD BBO ticker"),
                Source::new("metadata", "Kalshi market metadata"),
            ],
            trades: VecDeque::new(),
            tape: VecDeque::new(),
            ids: HashMap::new(),
            coverage_start: None,
            trade_seq: None,
            diagnostics: Diagnostics::default(),
            lifecycle_until: 0,
            lifecycle_source_ms: None,
            stream_volume_received_ms: None,
            stream_oi_received_ms: None,
            upcoming: None,
            successor_absent: None,
            rollover: None,
            rollover_hold_until: 0,
            coinbase: coinbase::CoinbaseState::new(),
            desk: desk::Desk::default(),
            brti_bars: bars::BrtiBars::new(),
            bars_updated_ms: i64::MIN / 2,
        }
    }
    /// At most once a second: folds new BRTI ticks and Coinbase trades into
    /// their one-minute bars and publishes the changed bars.
    fn update_bars(&mut self, now: i64) {
        if now - self.bars_updated_ms < 1000 {
            return;
        }
        self.bars_updated_ms = now;
        self.brti_bars.update(&self.brti, now);
        self.coinbase.update_minutes(now);
    }
    fn source(&mut self, id: &str) -> &mut Source {
        self.sources
            .iter_mut()
            .find(|s| s.id == id)
            .expect("fixed source")
    }
    fn current(&self, now: i64) -> bool {
        self.market.as_ref().is_some_and(|m| {
            m.selection_state == "current"
                && m.open_ms <= now
                && now < m.close_ms
                && (m.status == "active" || m.status == "open")
        })
    }
    fn bind_market(&mut self, mut market: Market, now: i64) {
        if self
            .market
            .as_ref()
            .is_none_or(|m| m.ticker != market.ticker)
        {
            if let Some(m) = self.market.take() {
                let settled = self.settlement_window(m.close_ms, m.strike_decimals.unwrap_or(2));
                self.previous = Some(PreviousMarket {
                    ticker: m.ticker,
                    close_ms: m.close_ms,
                    strike: m.strike,
                    expiration_value: None,
                    result: None,
                    status: m.status,
                    computed_expiration_value: settled.rounded.filter(|_| settled.complete),
                    computed_count: Some(settled.count),
                });
            }
            self.lifecycle_until = 0;
            self.lifecycle_source_ms = None;
            self.stream_volume_received_ms = None;
            self.stream_oi_received_ms = None;
            self.book = ExactBook::default();
            self.trades.clear();
            self.tape.clear();
            self.ids.clear();
            self.coverage_start = None;
            self.trade_seq = None;
            let ticker = market.ticker.clone();
            self.push_quote(&ticker, now, None);
            self.source("kalshi").state = "connecting".into();
        }
        if now < self.lifecycle_until
            && let Some(previous) = self.market.as_ref().filter(|m| m.ticker == market.ticker)
        {
            market.close_ms = previous.close_ms;
            market.open_ms = previous.open_ms;
            market.strike = previous.strike;
            market.strike_type = previous.strike_type.clone();
            market.status = previous.status.clone();
        }
        let mut rest_confirmed = false;
        if let Some(previous) = self.market.as_ref().filter(|m| m.ticker == market.ticker) {
            market.computed_strike = previous.computed_strike;
            market.computed_strike_count = previous.computed_strike_count;
            market.strike_decimals = market.strike_decimals.or(previous.strike_decimals);
            if market.strike_type.is_empty() {
                // Kalshi reports no strike_type until the strike is set.
                market.strike_type = previous.strike_type.clone();
            }
            if now < self.lifecycle_until || market.strike.is_none() {
                // A newer lifecycle observation, or the computed strike while REST
                // still reports none, stays in place.
                market.strike = previous.strike;
                market.strike_source = previous.strike_source.clone();
                market.strike_confirmed_ms = previous.strike_confirmed_ms;
            } else if previous.strike_source.as_deref() == Some("confirmed") {
                market.strike_confirmed_ms = previous.strike_confirmed_ms;
            } else {
                market.strike_confirmed_ms = Some(now);
                rest_confirmed = true;
            }
            // REST caches responses; a pre-open status read before the open
            // cannot undo the rollover to a market that has opened.
            if matches!(market.status.as_str(), "initialized" | "unopened")
                && now >= market.open_ms
                && now < self.rollover_hold_until
                && matches!(previous.status.as_str(), "active" | "open")
            {
                market.status = previous.status.clone();
            }
        }
        if rest_confirmed {
            self.note_confirmation(&market.ticker, market.strike, "rest", now);
        }
        // REST is cached and does not establish a newer observation than a
        // ticker frame. Stream ownership is per field and resets on rollover.
        if let Some(previous) = self.market.as_ref().filter(|m| m.ticker == market.ticker) {
            if self
                .stream_volume_received_ms
                .is_some_and(|t| now - t <= 20000)
            {
                market.volume = previous.volume;
                market.volume_received_ms = previous.volume_received_ms;
                market.volume_source = previous.volume_source.clone();
            }
            if self.stream_oi_received_ms.is_some_and(|t| now - t <= 20000) {
                market.open_interest = previous.open_interest;
                market.open_interest_received_ms = previous.open_interest_received_ms;
                market.open_interest_source = previous.open_interest_source.clone();
            }
        }
        market.selection_state = if market.open_ms <= now
            && now < market.close_ms
            && matches!(market.status.as_str(), "active" | "open")
        {
            "current"
        } else if now >= market.close_ms {
            "expired"
        } else {
            "inactive"
        }
        .into();
        self.market = Some(market);
    }
    /// At the close, bind the successor at once: Kalshi's pre-listed market when
    /// known, else the ticker derived from the series schedule. Its strike is
    /// the [close − 60 s, close) settlement average until Kalshi confirms one.
    fn roll_over(&mut self, now: i64) -> bool {
        let Some(old) = self.market.as_ref() else {
            return false;
        };
        let close = old.close_ms;
        if now < close || now >= close + 900_000 {
            return false;
        }
        let next_close = close + 900_000;
        let (event, ticker) = series_ticker(BTC.series, next_close);
        if self.successor_absent.as_deref() == Some(ticker.as_str()) {
            return false;
        }
        let decimals = old.strike_decimals.unwrap_or(2);
        let mut next = match self.upcoming.take() {
            Some(m) if m.ticker == ticker && m.open_ms == close => m,
            _ => Market {
                ticker: ticker.clone(),
                event_ticker: event,
                title: old.title.clone(),
                open_ms: close,
                close_ms: next_close,
                strike_type: old.strike_type.clone(),
                price_ranges: old.price_ranges.clone(),
                identity_source: Some("computed".into()),
                ..Market::default()
            },
        };
        let from = old.ticker.clone();
        let settled = self.settlement_window(close, decimals);
        next.status = "active".into();
        next.strike_decimals = next.strike_decimals.or(Some(decimals));
        if next.strike_type.is_empty() {
            next.strike_type = old.strike_type.clone();
        }
        next.computed_strike = settled.rounded.filter(|_| settled.complete);
        next.computed_strike_count = Some(settled.count);
        if next.strike.is_none() {
            next.strike = next.computed_strike;
            next.strike_source = next.strike.map(|_| "computed".into());
        }
        let identity = next.identity_source.clone().unwrap_or_default();
        self.rollover_hold_until = close + 60_000;
        self.bind_market(next, now);
        self.rollover = Some(Rollover {
            from_ticker: from,
            to_ticker: ticker,
            close_ms: close,
            bound_ms: now,
            identity_source: identity,
            computed_strike: settled.rounded.filter(|_| settled.complete),
            computed_count: settled.count,
            ..Rollover::default()
        });
        log_rollover("bound", self.rollover.as_ref());
        true
    }
    fn note_confirmation(&mut self, ticker: &str, strike: Option<f64>, by: &str, now: i64) {
        if let Some(r) = self
            .rollover
            .as_mut()
            .filter(|r| r.to_ticker == ticker && r.strike_confirmed_ms.is_none())
        {
            r.strike_confirmed_ms = Some(now);
            r.confirmed_strike = strike;
            r.confirmed_by = Some(by.into());
            log_rollover("strike confirmed", self.rollover.as_ref());
        }
    }
    fn metadata_received(&mut self, market: Option<Market>, received_ms: i64) {
        if let Some(market) = market {
            let mut market = market;
            if market.volume.is_some() {
                market.volume_received_ms = Some(received_ms);
                market.volume_source = Some("kalshi_rest".into());
            }
            if market.open_interest.is_some() {
                market.open_interest_received_ms = Some(received_ms);
                market.open_interest_source = Some("kalshi_rest".into());
            }
            self.bind_market(market, received_ms);
        } else if let Some(market) = self.market.as_mut() {
            market.selection_state = "unavailable".into();
            self.book.synced = false;
            self.coverage_start = None;
        }
        let available = self
            .market
            .as_ref()
            .is_some_and(|m| m.selection_state == "current");
        let source = self.source("metadata");
        source.state = if available {
            "live"
        } else {
            "selection unavailable"
        }
        .into();
        source.received_ms = Some(received_ms);
    }
    fn disconnect(&mut self, id: &str, now: i64) {
        let s = self.source(id);
        s.state = "reconnecting".into();
        s.reconnects += 1;
        if id == "kalshi" {
            self.stream_volume_received_ms = None;
            self.stream_oi_received_ms = None;
            self.book.synced = false;
            self.coverage_start = None;
            self.trade_seq = None;
            let ticker = self
                .market
                .as_ref()
                .map_or_else(String::new, |m| m.ticker.clone());
            self.push_quote(&ticker, now, None);
        }
        if id == "brti" {
            self.benchmark_gap();
        }
        if id == "coinbase" {
            self.coinbase_disconnected(now);
        }
    }
    fn sample_quotes(&mut self, now: i64) {
        if self
            .quote_history
            .back()
            .is_none_or(|p| now - p.ts_ms >= 1000)
        {
            let valid = self.current(now) && self.source_is_live("kalshi", now, 10000);
            let top = (valid && self.book.synced).then(|| {
                (
                    self.book.bids.last_key_value().map(|(p, q)| (*p, *q)),
                    self.book.asks.first_key_value().map(|(p, q)| (*p, *q)),
                )
            });
            let ticker = self
                .market
                .as_ref()
                .map_or_else(String::new, |m| m.ticker.clone());
            self.push_quote(&ticker, now, top);
        }
    }
    /// One quote sample (best YES bid and ask with sizes, exact units) into the
    /// get_snapshot history and the 24 h series; `None` records an absent book.
    #[allow(clippy::type_complexity)]
    fn push_quote(
        &mut self,
        ticker: &str,
        now: i64,
        top: Option<(Option<(i64, i64)>, Option<(i64, i64)>)>,
    ) {
        let (bid, ask) = top.unwrap_or((None, None));
        push_bounded(
            &mut self.quote_history,
            QuotePoint {
                market_ticker: ticker.into(),
                ts_ms: now,
                bid_cents: bid.map(|(p, _)| p as f64 / 100.),
                ask_cents: ask.map(|(p, _)| p as f64 / 100.),
            },
            HISTORY_LIMIT,
        );
        let ticker = self.intern(ticker);
        self.quote_series.push(QuoteSample {
            ts_ms: now,
            ticker,
            yes_bid_e4: bid.map(|(p, _)| p),
            yes_ask_e4: ask.map(|(p, _)| p),
            yes_bid_size_c: bid.map(|(_, q)| q),
            yes_ask_size_c: ask.map(|(_, q)| q),
        });
    }
    fn intern(&mut self, ticker: &str) -> Arc<str> {
        match &self.last_ticker {
            Some(t) if &**t == ticker => t.clone(),
            _ => {
                let t: Arc<str> = ticker.into();
                self.last_ticker = Some(t.clone());
                t
            }
        }
    }
    fn prune_series(&mut self, oldest: i64) {
        self.brti.prune_front(|t| t.ts_ms < oldest);
        self.quote_series.prune_front(|q| q.ts_ms < oldest);
        self.kalshi_trade_series.prune_front(|t| t.ts_ms < oldest);
        self.venue_series.prune_front(|v| v.ts_ms < oldest);
        self.coinbase.trades.prune_front(|t| t.ts_ms < oldest);
    }
    /// One-second best bid/ask per BRTI constituent for the 24 h `venues` series;
    /// `streamed` holds the venues of the round-2 feeds.
    pub(crate) fn sample_venues(
        &mut self,
        now: i64,
        bitstamp: (Option<f64>, Option<f64>),
        streamed: &[(Venue, Option<f64>, Option<f64>)],
    ) {
        if now - self.last_venue_sample_ms < 1000 {
            return;
        }
        self.last_venue_sample_ms = now;
        for venue in [Venue::Coinbase, Venue::Kraken] {
            let id = venue.id();
            let live = self.source_is_live(id, now, 10_000);
            let s = self.sources.iter().find(|s| s.id == id);
            let (bid, ask) = s.filter(|_| live).map_or((None, None), |s| (s.bid, s.ask));
            self.venue_series.push(VenueSample {
                ts_ms: now,
                venue,
                bid,
                ask,
            });
        }
        self.venue_series.push(VenueSample {
            ts_ms: now,
            venue: Venue::Bitstamp,
            bid: bitstamp.0,
            ask: bitstamp.1,
        });
        for (venue, bid, ask) in streamed {
            self.venue_series.push(VenueSample {
                ts_ms: now,
                venue: *venue,
                bid: *bid,
                ask: *ask,
            });
        }
    }
    fn source_is_live(&self, id: &str, now: i64, max_age: i64) -> bool {
        self.sources
            .iter()
            .find(|s| s.id == id)
            .is_some_and(|s| s.state == "live" && s.received_ms.is_some_and(|t| now - t <= max_age))
    }
    /// Returns false when caller must reconnect to obtain a new replacement snapshot.
    fn market_frame(&mut self, frame: &Value, bound: &str, now: i64) -> bool {
        let kind = frame["type"].as_str().unwrap_or("");
        if kind == "error" {
            self.diagnostics.subscription_errors += 1;
            return false;
        }
        if kind == "subscribed" {
            if frame["msg"]["channel"].as_str() == Some("trade") {
                self.coverage_start = Some(now);
            }
            return true;
        }
        if kind == "market_lifecycle_v2" {
            self.lifecycle_frame(frame, bound, now);
            return true;
        }
        if !["orderbook_snapshot", "orderbook_delta", "trade", "ticker"].contains(&kind) {
            return true;
        }
        if !self.current(now)
            || self.market.as_ref().is_none_or(|m| m.ticker != bound)
            || frame["msg"]["market_ticker"].as_str() != Some(bound)
        {
            self.diagnostics.rejected_messages += 1;
            return true;
        }
        let m = &frame["msg"];
        match kind {
            "orderbook_snapshot" | "orderbook_delta" => {
                let result = if kind == "orderbook_snapshot" {
                    self.book.replace(frame, true, now)
                } else {
                    self.book.delta(frame, true, now)
                };
                if result.is_err() {
                    self.book.synced = false;
                    self.source("kalshi").gaps += 1;
                    self.source("kalshi").state = "resyncing".into();
                    self.coverage_start = None;
                    self.push_quote(bound, now, None);
                    return false;
                }
                if kind == "orderbook_snapshot" {
                    self.diagnostics.book_snapshots += 1;
                    if let Some(r) = self
                        .rollover
                        .as_mut()
                        .filter(|r| r.to_ticker == bound && r.first_book_ms.is_none())
                    {
                        r.first_book_ms = Some(now);
                        log_rollover("first book", self.rollover.as_ref());
                    }
                } else {
                    self.diagnostics.book_deltas += 1;
                }
                let s = self.source("kalshi");
                s.state = "live".into();
                s.received_ms = Some(now);
                s.source_ms = m["ts_ms"].as_i64();
            }
            "trade" if !self.trade_frame(frame, now) => return false,
            // A ticker is not authoritative depth and must not refresh book observation age.
            // Its `volume_fp` and `open_interest_fp` count each contract twice:
            // live, every change of `volume_fp` was exactly twice the summed
            // `count_fp` of the trade channel over the same span, and both fields
            // are exactly twice `dollar_volume`/`dollar_open_interest` (also in
            // Kalshi's documented example). REST `volume_fp` counts contracts once.
            "ticker" => {
                if let Some(market) = self.market.as_mut() {
                    if let Some(volume) = fixed(&m["volume_fp"], 2).filter(|q| *q >= 0) {
                        market.volume = Some(volume as f64 / 200.);
                        market.volume_received_ms = Some(now);
                        market.volume_source = Some("kalshi_ticker".into());
                        self.stream_volume_received_ms = Some(now);
                    }
                    if let Some(oi) = fixed(&m["open_interest_fp"], 2).filter(|q| *q >= 0) {
                        market.open_interest = Some(oi as f64 / 200.);
                        market.open_interest_received_ms = Some(now);
                        market.open_interest_source = Some("kalshi_ticker".into());
                        self.stream_oi_received_ms = Some(now);
                    }
                }
            }
            _ => {}
        }
        true
    }
    fn lifecycle_frame(&mut self, frame: &Value, bound: &str, now: i64) {
        let m = &frame["msg"];
        if m["market_ticker"].as_str() != Some(bound)
            || self.market.as_ref().is_none_or(|m| m.ticker != bound)
        {
            return;
        }
        let source = frame["sending_ts_ms"].as_i64();
        if source
            .zip(self.lifecycle_source_ms)
            .is_some_and(|(new, old)| new < old)
        {
            self.diagnostics.rejected_messages += 1;
            return;
        }
        self.lifecycle_source_ms = source;
        self.lifecycle_until = now + 20000;
        let market = self.market.as_mut().expect("bound market");
        if let Some(close) = m["close_ts"]
            .as_i64()
            .and_then(|t| t.checked_mul(1000))
            .filter(|t| *t > market.open_ms)
        {
            market.close_ms = close;
        }
        if let Some(open) = m["open_ts"]
            .as_i64()
            .and_then(|t| t.checked_mul(1000))
            .filter(|t| *t < market.close_ms)
        {
            market.open_ms = open;
        }
        let metadata = if m["additional_metadata"].is_object() {
            &m["additional_metadata"]
        } else {
            m
        };
        let mut ws_confirmed = None;
        if let Some(strike) = number(&metadata["floor_strike"]) {
            market.strike = Some(strike);
            if market.strike_source.as_deref() != Some("confirmed") {
                market.strike_confirmed_ms = Some(now);
            }
            market.strike_source = Some("confirmed".into());
            ws_confirmed = Some(strike);
        }
        if let Some(kind) = metadata["strike_type"].as_str() {
            market.strike_type = kind.into();
        }
        match m["event_type"].as_str() {
            Some("activated") => market.status = "active".into(),
            Some("deactivated") => market.status = "inactive".into(),
            Some("determined") => market.status = "determined".into(),
            Some("settled") => market.status = "settled".into(),
            _ => {}
        }
        market.selection_state = if now >= market.close_ms {
            "expired"
        } else if matches!(market.status.as_str(), "active" | "open") {
            "current"
        } else {
            "inactive"
        }
        .into();
        if !self.current(now) {
            self.book.synced = false;
            self.coverage_start = None;
        }
        if let Some(strike) = ws_confirmed {
            self.note_confirmation(bound, Some(strike), "websocket", now);
        }
    }
    fn trade_frame(&mut self, frame: &Value, now: i64) -> bool {
        if let (Some(sid), Some(seq)) = (frame["sid"].as_u64(), frame["seq"].as_u64()) {
            if self
                .trade_seq
                .is_some_and(|(s, q)| s != sid || q.checked_add(1) != Some(seq))
            {
                self.coverage_start = None;
                self.source("kalshi").gaps += 1;
                return false;
            }
            self.trade_seq = Some((sid, seq));
        }
        if self.coverage_start.is_none() {
            self.coverage_start = Some(now);
        }
        let m = &frame["msg"];
        let Some(id) = m["trade_id"].as_str() else {
            self.diagnostics.rejected_messages += 1;
            self.coverage_start = Some(now);
            return true;
        };
        self.ids.retain(|_, t| now - *t <= 35000);
        if self.ids.contains_key(id) {
            return true;
        }
        let parsed = (
            price(&m["yes_price_dollars"]),
            fixed(&m["count_fp"], 2),
            m["ts_ms"]
                .as_i64()
                .or_else(|| m["ts"].as_i64().map(|t| t * 1000)),
            m["taker_outcome_side"]
                .as_str()
                .or_else(|| m["taker_side"].as_str()),
        );
        let (Some(p), Some(q), Some(ts), Some(side)) = parsed else {
            self.diagnostics.rejected_messages += 1;
            self.coverage_start = Some(now);
            return true;
        };
        if q <= 0 || !["yes", "no"].contains(&side) {
            self.diagnostics.rejected_messages += 1;
            self.coverage_start = Some(now);
            return true;
        }
        let trade = Trade {
            id: id.into(),
            ts_ms: ts,
            yes_price_cents: p as f64 / 100.,
            no_price_cents: (10000 - p) as f64 / 100.,
            quantity: q as f64 / 100.,
            taker_side: side.into(),
            is_block: m["is_block_trade"].as_bool().unwrap_or(false),
        };
        if self.ids.len() >= DEDUP_LIMIT {
            self.ids.clear();
            self.coverage_start = Some(now);
        }
        if self.tape.len() >= TAPE_LIMIT
            && self
                .tape
                .front()
                .is_some_and(|t| t.trade.ts_ms > now - 30000)
        {
            self.coverage_start = Some(now);
        }
        self.ids.insert(id.into(), now);
        let ticker = self
            .market
            .as_ref()
            .map_or_else(String::new, |m| m.ticker.clone());
        let ticker = self.intern(&ticker);
        self.kalshi_trade_series.push(KalshiTradeRec {
            ts_ms: ts,
            ticker,
            id: id.into(),
            yes_price_e4: p,
            count_c: q,
            taker_yes: side == "yes",
            block: trade.is_block,
        });
        push_bounded(&mut self.trades, trade.clone(), 100);
        push_bounded(
            &mut self.tape,
            TapeEntry {
                trade,
                quantity: q,
                received_ms: now,
            },
            TAPE_LIMIT,
        );
        self.diagnostics.trades += 1;
        true
    }
    fn benchmark_gap(&mut self) {
        if let Some(ts) = self.benchmark.source_ms
            && self
                .benchmark_history
                .back()
                .is_some_and(|p| p.value.is_some())
        {
            push_bounded(
                &mut self.benchmark_history,
                BenchmarkPoint {
                    distance_from_strike: None,
                    avg60_distance_from_strike: None,
                    ts_ms: ts + 1,
                    value: None,
                    avg60: None,
                },
                HISTORY_LIMIT,
            );
        }
        if let Some(last) = self.brti.back().filter(|t| t.value_e8.is_some()) {
            let ts = last.ts_ms + 1;
            self.brti.push(BrtiTick {
                ts_ms: ts,
                value_e8: None,
                avg60_e8: None,
            });
        }
    }
    /// Kalshi relays BRTI on two channels. `cfbenchmarks_value_5hz` carries every
    /// 200 ms value; `cfbenchmarks_value` carries the top-of-second value plus the
    /// trailing and quarter-hour averages. The 5 Hz ticks feed the series; a 1 Hz
    /// frame supplies a value only when no newer tick has arrived.
    fn brti_frame(&mut self, frame: &Value, now: i64) -> bool {
        match frame["type"].as_str() {
            Some("error") => {
                self.diagnostics.subscription_errors += 1;
                return false;
            }
            Some("cfbenchmarks_value_5hz") => {
                let m = &frame["msg"];
                if m["index_id"] != BTC.index {
                    return true;
                }
                let (Some(value_e8), Some(ts)) =
                    (fixed(&m["value_usd"], 8), m["source_ts_ms"].as_i64())
                else {
                    self.diagnostics.rejected_messages += 1;
                    return true;
                };
                if self.brti_value(
                    ts,
                    value_e8,
                    m["received_at"].as_i64(),
                    frame["sending_ts_ms"].as_i64(),
                    now,
                    true,
                    (None, None),
                ) {
                    self.diagnostics.benchmark_values_5hz += 1;
                }
                return true;
            }
            Some("cfbenchmarks_value") => {}
            _ => return true,
        }
        let m = &frame["msg"];
        if m["index_id"] != BTC.index {
            return true;
        }
        let parsed: Value = if let Some(s) = m["data"].as_str() {
            serde_json::from_str(s).unwrap_or(Value::Null)
        } else {
            m["data"].clone()
        };
        let (Some(value_e8), Some(ts)) = (fixed(&parsed["value"], 8), timestamp(&parsed["time"]))
        else {
            self.diagnostics.rejected_messages += 1;
            return true;
        };
        if ts > now.saturating_add(BRTI_FUTURE_TOLERANCE_MS)
            || self.last_average_ms.is_some_and(|prev| ts <= prev)
        {
            self.diagnostics.rejected_messages += 1;
            return true;
        }
        fn average(v: &Value) -> Option<Average> {
            if v.is_null() {
                return None;
            }
            Some(Average {
                value: number(&v["value"]),
                count: v["window_size"].as_u64()?,
                start_ms: v["window_start_ts_ms"].as_i64(),
                end_ms: v["window_end_ts_exclusive"].as_i64(),
            })
        }
        self.last_average_ms = Some(ts);
        self.benchmark.trailing = average(&m["avg_60s_data"]);
        self.benchmark.final_minute = average(&m["last_60s_windowed_average_15min"]);
        let avg60 = self
            .benchmark
            .trailing
            .as_ref()
            .filter(|a| a.count > 0)
            .and_then(|a| a.value);
        let avg60_e8 = avg60.and_then(|_| fixed(&m["avg_60s_data"]["value"], 8));
        if self.benchmark.source_ms.is_some_and(|prev| ts <= prev) {
            // The 5 Hz tick with this source time is already in the series; attach
            // the trailing average the 1 Hz channel alone carries.
            if let Some(p) = self
                .benchmark_history
                .iter_mut()
                .rev()
                .find(|p| p.ts_ms == ts)
            {
                p.avg60 = avg60;
            }
            if let Some(t) = self
                .brti
                .iter_mut_rev()
                .take(32)
                .find(|t| t.ts_ms == ts && t.value_e8.is_some())
            {
                t.avg60_e8 = avg60_e8;
            }
            return true;
        }
        self.brti_value(
            ts,
            value_e8,
            m["received_at"].as_i64(),
            frame["sending_ts_ms"].as_i64(),
            now,
            false,
            (avg60, avg60_e8),
        );
        true
    }
    /// Applies one BRTI value; false when it is rejected.
    #[allow(clippy::too_many_arguments)]
    fn brti_value(
        &mut self,
        ts: i64,
        value_e8: i64,
        kalshi_received: Option<i64>,
        sending: Option<i64>,
        now: i64,
        five_hz: bool,
        (avg60, avg60_e8): (Option<f64>, Option<i64>),
    ) -> bool {
        if ts > now.saturating_add(BRTI_FUTURE_TOLERANCE_MS) {
            self.diagnostics.rejected_messages += 1;
            return false;
        }
        // Source timestamps identify BRTI samples; older revisions never reorder a live chart.
        let last = self
            .benchmark
            .source_ms
            .or(self.brti.back().map(|t| t.ts_ms));
        if last.is_some_and(|prev| ts <= prev) {
            // The 1 Hz frame for this second can arrive before its 5 Hz twin; an
            // identical value at the same source time is a duplicate, not a rejection.
            let duplicate = self
                .brti
                .iter()
                .rev()
                .take(8)
                .any(|t| t.ts_ms == ts && t.value_e8 == Some(value_e8));
            if !duplicate {
                self.diagnostics.rejected_messages += 1;
            }
            return false;
        }
        if self
            .benchmark
            .source_ms
            .is_some_and(|prev| ts - prev > 1500)
        {
            self.benchmark_gap();
            self.source("brti").gaps += 1;
        }
        let value = value_e8 as f64 / 1e8;
        self.benchmark.value = Some(value);
        self.benchmark.source_ms = Some(ts);
        self.benchmark.received_ms = Some(now);
        self.benchmark.kalshi_received_ms = kalshi_received;
        self.benchmark.sending_ms = sending;
        self.benchmark.channel = Some(if five_hz { "5hz" } else { "1hz" }.into());
        self.brti.push(BrtiTick {
            ts_ms: ts,
            value_e8: Some(value_e8),
            avg60_e8,
        });
        // The one-second series drives horizons, target path and the snapshot history.
        if !five_hz || ts.rem_euclid(1000) == 0 {
            push_bounded(
                &mut self.benchmark_history,
                BenchmarkPoint {
                    distance_from_strike: None,
                    avg60_distance_from_strike: None,
                    ts_ms: ts,
                    value: Some(value),
                    avg60,
                },
                HISTORY_LIMIT,
            );
        }
        let s = self.source("brti");
        s.state = "live".into();
        s.received_ms = Some(now);
        s.source_ms = Some(ts);
        self.diagnostics.benchmark_values += 1;
        true
    }
    /// One-second BRTI ticks in [close − 60 s, close): Kalshi's posted
    /// expiration_value is their mean rounded half-up (exact integer arithmetic).
    fn settlement_window(&self, close_ms: i64, decimals: u32) -> SettlementWindow {
        let start = close_ms - 60_000;
        let mut count = 0_u32;
        let mut sum = 0_i128;
        for t in self.brti.iter().rev() {
            if t.ts_ms < start {
                break;
            }
            if t.ts_ms < close_ms
                && t.ts_ms.rem_euclid(1000) == 0
                && let Some(v) = t.value_e8
            {
                count += 1;
                sum += i128::from(v);
            }
        }
        let decimals = decimals.min(8);
        let rounded = (count > 0 && sum >= 0).then(|| {
            let unit = 10_i128.pow(8 - decimals) * i128::from(count);
            ((2 * sum + unit) / (2 * unit)) as f64 / 10_f64.powi(decimals as i32)
        });
        SettlementWindow {
            start_ms: start,
            end_ms_exclusive: close_ms,
            count,
            complete: count == 60,
            decimals,
            mean: (count > 0).then(|| sum as f64 / f64::from(count) / 1e8),
            rounded,
        }
    }
    fn spot_frame(&mut self, id: &str, frame: &Value, now: i64) {
        if id != "kraken" || frame["channel"] != "ticker" {
            return;
        }
        let m = &frame["data"][0];
        if m["symbol"] != BTC.kraken_pair {
            return;
        }
        if let (Some(bid), Some(ask)) = (number(&m["bid"]), number(&m["ask"])) {
            self.set_spot_quote(id, bid, ask, timestamp(&m["timestamp"]), now);
        }
    }
    /// A venue's best bid/ask with its reported time; out-of-order, future or
    /// (for Coinbase) untimed quotes leave the previous quote in place.
    fn set_spot_quote(&mut self, id: &str, bid: f64, ask: f64, reported: Option<i64>, now: i64) {
        if bid <= 0. || ask < bid {
            return;
        }
        let s = self.source(id);
        let invalid = reported.is_some_and(|t| t > now.saturating_add(1000))
            || reported
                .zip(s.source_ms)
                .is_some_and(|(new, old)| new < old)
            || (id == "coinbase" && reported.is_none());
        if invalid {
            s.comparison_state = "time uncertain".into();
            return;
        }
        s.bid = Some(bid);
        s.ask = Some(ask);
        s.source_ms = reported;
        s.received_ms = Some(now);
        s.state = "live".into();
        s.comparison_state = "observed".into();
    }
    /// Source time of the newest one-second BRTI point. Horizons, deltas and the
    /// target path use the one-second grid, so they end on a whole second even
    /// while 5 Hz ticks arrive in between.
    fn second_end(&self) -> Option<i64> {
        self.benchmark_history
            .back()
            .filter(|p| p.value.is_some())
            .map(|p| p.ts_ms)
    }
    fn benchmark_horizon(
        &self,
        seconds: u32,
        fresh: bool,
        strike: Option<f64>,
    ) -> BenchmarkHorizon {
        let end = self.second_end();
        let start = end.map(|t| t - i64::from(seconds) * 1000);
        let points: Vec<_> = self
            .benchmark_history
            .iter()
            .filter(|p| {
                start
                    .zip(end)
                    .is_some_and(|(a, b)| p.ts_ms >= a && p.ts_ms <= b)
            })
            .collect();
        let complete = fresh
            && points.first().is_some_and(|p| Some(p.ts_ms) == start)
            && points.last().is_some_and(|p| Some(p.ts_ms) == end)
            && points.len() == seconds as usize + 1
            && points.iter().all(|p| p.value.is_some())
            && points.windows(2).all(|p| p[1].ts_ms - p[0].ts_ms == 1000);
        let mut h = BenchmarkHorizon {
            seconds,
            start_ms: start,
            end_ms: end,
            count: points.iter().filter(|p| p.value.is_some()).count() as u64,
            complete,
            change_usd: None,
            change_bps: None,
            low: None,
            high: None,
            travel_usd: None,
            range_usd: None,
            range_position: None,
            target_position: None,
            below_high: None,
            above_low: None,
        };
        if complete {
            let first = points
                .first()
                .and_then(|p| p.value)
                .expect("complete endpoint");
            let last = points
                .last()
                .and_then(|p| p.value)
                .expect("complete endpoint");
            let low = points
                .iter()
                .filter_map(|p| p.value)
                .reduce(f64::min)
                .expect("complete values");
            let high = points
                .iter()
                .filter_map(|p| p.value)
                .reduce(f64::max)
                .expect("complete values");
            let range = high - low;
            h.travel_usd = Some(
                points
                    .windows(2)
                    .map(|p| {
                        (p[1].value.expect("complete value") - p[0].value.expect("complete value"))
                            .abs()
                    })
                    .sum(),
            );
            h.range_usd = Some(range);
            h.range_position = (range > 0.).then(|| (last - low) / range);
            h.target_position = strike.filter(|_| range > 0.).map(|s| (s - low) / range);
            h.change_usd = Some(last - first);
            h.change_bps = if first != 0. {
                Some((last - first) / first * 10000.)
            } else {
                None
            };
            h.low = Some(low);
            h.high = Some(high);
            h.below_high = Some(high - last);
            h.above_low = Some(last - low);
        }
        h
    }
    /// One-second BRTI samples against the strike. In the current market's final
    /// minute: the settlement samples [close − 60 s, now], as `settlement_window`
    /// counts them; otherwise the last 60 one-second samples up to the newest
    /// one. Counts cover the samples present; `complete` means all 60 are.
    fn target_path(&self, now: i64, fresh: bool, strike: Option<f64>) -> TargetPath {
        let final_close = self
            .market
            .as_ref()
            .filter(|m| self.current(now) && now >= m.close_ms - 60_000 && now < m.close_ms)
            .map(|m| m.close_ms);
        let (basis, start, end_exclusive) = match final_close {
            Some(close) => ("final_minute", close - 60_000, close),
            None => match self.second_end() {
                Some(end) => ("last_60s", end - 59_000, end + 1),
                None => {
                    return TargetPath {
                        basis: "last_60s".into(),
                        window_seconds: 60,
                        ..TargetPath::default()
                    };
                }
            },
        };
        let mut samples: Vec<(i64, f64)> = self
            .brti
            .iter()
            .rev()
            .skip_while(|t| t.ts_ms >= end_exclusive)
            .take_while(|t| t.ts_ms >= start)
            .filter(|t| t.ts_ms.rem_euclid(1000) == 0)
            .filter_map(|t| t.value_e8.map(|v| (t.ts_ms, v as f64 / 1e8)))
            .collect();
        samples.reverse();
        let count = samples.len() as u64;
        let mut path = TargetPath {
            basis: basis.into(),
            window_seconds: 60,
            start_ms: Some(start),
            // The newest second of the 60 (last_60s), or the newest settlement sample so far.
            end_ms: if final_close.is_some() {
                samples.last().map(|p| p.0)
            } else {
                Some(end_exclusive - 1)
            },
            count,
            complete: count == 60 && strike.is_some() && (fresh || basis == "final_minute"),
            ..TargetPath::default()
        };
        if let Some(strike) = strike.filter(|_| count > 0) {
            let (mut above, mut below, mut equal, mut crossings) = (0, 0, 0, 0);
            let mut previous = 0;
            for (ts, value) in samples {
                let side = if value > strike {
                    above += 1;
                    1
                } else if value < strike {
                    below += 1;
                    -1
                } else {
                    equal += 1;
                    0
                };
                if side != 0 {
                    if previous != 0 && previous != side {
                        crossings += 1;
                        path.last_cross_ms = Some(ts);
                    }
                    previous = side;
                }
            }
            path.above_count = Some(above);
            path.below_count = Some(below);
            path.at_target_count = Some(equal);
            path.crossings = Some(crossings);
        }
        path
    }
    fn snapshot(&mut self, now: i64) -> Snapshot {
        self.snapshot_with(now, true)
    }
    /// The snapshot; without `lists`, the one-second histories and the trade
    /// lists (which `get_delta` sends as series) are left empty.
    fn snapshot_with(&mut self, now: i64, lists: bool) -> Snapshot {
        self.sample_quotes(now);
        while self
            .tape
            .front()
            .is_some_and(|t| now - t.received_ms > 35000)
        {
            self.tape.pop_front();
        }
        self.ids.retain(|_, t| now - *t <= 35000);
        let valid = self.current(now) && self.source_is_live("kalshi", now, 10000);
        let mut market = self.market.clone();
        if let Some(m) = market.as_mut() {
            if now >= m.close_ms {
                m.selection_state = "expired".into();
            }
            m.remaining_ms = (m.close_ms - now).max(0);
            m.elapsed_fraction =
                ((now - m.open_ms) as f64 / (m.close_ms - m.open_ms).max(1) as f64).clamp(0., 1.);
        }
        let mut benchmark = self.benchmark.clone();
        benchmark.state = self
            .sources
            .iter()
            .find(|s| s.id == "brti")
            .map_or("unavailable", |s| s.state.as_str())
            .into();
        benchmark.settlement = self
            .market
            .as_ref()
            .filter(|m| now >= m.close_ms - 60_000)
            .map(|m| self.settlement_window(m.close_ms, m.strike_decimals.unwrap_or(2)));
        benchmark.final_minute = benchmark.final_minute.filter(|a| {
            self.market.as_ref().is_some_and(|m| {
                a.start_ms == Some(m.close_ms - 60000)
                    && a.end_ms.is_some_and(|end| {
                        end > m.close_ms - 60000
                            && end <= m.close_ms
                            && benchmark.source_ms.is_some_and(|ts| end <= ts)
                    })
                    && now >= m.close_ms - 60000
            })
        });
        let fresh = self.source_is_live("brti", now, 5000)
            && benchmark
                .source_ms
                .is_some_and(|t| (0..=5000).contains(&now.saturating_sub(t)));
        if !fresh && benchmark.state == "live" {
            benchmark.state = "stale".into();
        }
        let strike = self
            .market
            .as_ref()
            .filter(|_| self.current(now))
            .and_then(|m| m.strike)
            .filter(|s| s.is_finite() && *s > 0.);
        benchmark.horizons = [60, 300, 900]
            .into_iter()
            .map(|seconds| self.benchmark_horizon(seconds, fresh, strike))
            .collect();
        benchmark.target_path = self.target_path(now, fresh, strike);
        // The change between the newest one-second tick and the tick exactly N s
        // earlier. Both ticks must exist; a gap between them (a restart or a lost
        // feed, with the history restored from disk) does not change the difference.
        let delta = |seconds: i64| -> Option<f64> {
            if !fresh {
                return None;
            }
            let end = self.second_end()?;
            let target = end - seconds * 1000;
            let at = |ts: i64| {
                self.benchmark_history
                    .iter()
                    .rev()
                    .find(|p| p.ts_ms <= ts)
                    .filter(|p| p.ts_ms == ts)
                    .and_then(|p| p.value)
            };
            Some(at(end)? - at(target)?)
        };
        benchmark.delta_10s = delta(10);
        benchmark.delta_30s = delta(30);
        benchmark.delta_60s = delta(60);
        benchmark.range_60s = benchmark.delta_60s.and_then(|_| {
            let end = self.second_end()?;
            let values: Vec<_> = self
                .benchmark_history
                .iter()
                .filter(|p| p.ts_ms >= end - 60000 && p.ts_ms <= end)
                .filter_map(|p| p.value)
                .collect();
            let low = values.iter().copied().reduce(f64::min)?;
            let high = values.iter().copied().reduce(f64::max)?;
            Some(Range {
                low,
                high,
                range: high - low,
            })
        });
        if fresh && self.current(now) {
            benchmark.difference_from_strike = benchmark
                .value
                .zip(self.market.as_ref().and_then(|m| m.strike))
                .map(|(v, s)| v - s);
            benchmark.difference_from_strike_bps = benchmark
                .difference_from_strike
                .zip(self.market.as_ref().and_then(|m| m.strike))
                .filter(|(_, s)| *s != 0.)
                .map(|(d, s)| d / s * 10000.);
        }
        let observed = self
            .coverage_start
            .map_or(0., |t| ((now - t).max(0) as f64 / 1000.).min(30.));
        let mut flow = Flow {
            window_seconds: 30,
            observed_seconds: observed,
            complete: observed >= 30. && valid,
            ..Flow::default()
        };
        let (mut yes, mut no) = (0_i128, 0_i128);
        for t in self
            .tape
            .iter()
            .filter(|t| t.trade.ts_ms > now - 30000 && t.trade.ts_ms <= now)
        {
            if t.trade.taker_side == "yes" {
                yes += i128::from(t.quantity);
                flow.yes_count += 1;
            } else {
                no += i128::from(t.quantity);
                flow.no_count += 1;
            }
        }
        flow.yes_quantity = yes as f64 / 100.;
        flow.no_quantity = no as f64 / 100.;
        flow.trade_count = flow.yes_count + flow.no_count;
        flow.gross_quantity = flow.yes_quantity + flow.no_quantity;
        flow.signed_quantity = flow.yes_quantity - flow.no_quantity;
        flow.imbalance =
            (flow.gross_quantity > 0.).then(|| flow.signed_quantity / flow.gross_quantity);
        let mut sources = self.sources.clone();
        for s in &mut sources {
            let age = if s.id == "metadata" {
                45000
            } else if s.id == "brti" {
                5000
            } else {
                10000
            };
            if s.state == "live" && s.received_ms.is_some_and(|t| now - t > age) {
                s.state = "stale".into();
            }
            let spot_clock_ok = match s.id.as_str() {
                "coinbase" => s
                    .source_ms
                    .is_some_and(|t| (0..=10000).contains(&now.saturating_sub(t))),
                // Kraken reported ticker time is not an exact BBO-change clock.
                "kraken" => s.source_ms.is_none_or(|t| t <= now.saturating_add(1000)),
                _ => false,
            };
            if s.id == "kraken" || s.id == "coinbase" {
                s.comparison_state = if s.comparison_state == "time uncertain" {
                    "time uncertain"
                } else if s.state != "live" || !fresh {
                    "stale"
                } else if !spot_clock_ok {
                    "source stale"
                } else {
                    "available"
                }
                .into();
            }
            if (s.id == "kraken" || s.id == "coinbase") && s.comparison_state == "available" {
                s.difference_from_brti = s
                    .bid
                    .zip(s.ask)
                    .zip(benchmark.value)
                    .map(|((b, a), v)| (b + a) / 2. - v);
            }
            if s.id == "kalshi" && !self.current(now) {
                s.state = "awaiting current market".into();
            }
        }
        Snapshot {
            context: context::ContextSnapshot::default(),
            microstructure: self.book.microstructure(valid),
            schema_version: 1,
            now_ms: now,
            market,
            benchmark,
            quotes: self.book.quotes(valid),
            book: self.book.view(valid),
            flow,
            trades: if lists {
                self.trades.iter().rev().cloned().collect()
            } else {
                Vec::new()
            },
            sources,
            history: History {
                benchmark: self
                    .benchmark_history
                    .iter()
                    .filter(|_| lists)
                    .cloned()
                    .map(|mut p| {
                        let strike = self
                            .market
                            .as_ref()
                            .filter(|_| self.current(now))
                            .and_then(|m| m.strike);
                        p.distance_from_strike = p.value.zip(strike).map(|(v, t)| v - t);
                        p.avg60_distance_from_strike = p.avg60.zip(strike).map(|(v, t)| v - t);
                        p
                    })
                    .collect(),
                quotes: self
                    .quote_history
                    .iter()
                    .filter(|_| lists)
                    .cloned()
                    .collect(),
            },
            previous_market: self.previous.clone(),
            diagnostics: self.diagnostics.clone(),
            rollover: self.rollover.clone(),
            coinbase: self.coinbase_view(now, lists),
            feeds: feedhub::FeedsView::default(),
        }
    }
}

fn log_rollover(event: &str, r: Option<&Rollover>) {
    if let Some(r) = r {
        eprintln!(
            "signal-desk rollover {event}: {}",
            serde_json::to_string(r).unwrap_or_default()
        );
    }
}

/// US Eastern offset in hours for a UTC instant: daylight time from the second
/// Sunday of March 07:00 UTC to the first Sunday of November 06:00 UTC.
fn eastern_offset_hours(utc: chrono::DateTime<chrono::Utc>) -> i64 {
    use chrono::{Datelike, NaiveDate, TimeZone, Weekday};
    let year = utc.year();
    let nth_sunday = |month: u32, n: u8| {
        NaiveDate::from_weekday_of_month_opt(year, month, Weekday::Sun, n).expect("calendar date")
    };
    let start =
        chrono::Utc.from_utc_datetime(&nth_sunday(3, 2).and_hms_opt(7, 0, 0).expect("time"));
    let end = chrono::Utc.from_utc_datetime(&nth_sunday(11, 1).and_hms_opt(6, 0, 0).expect("time"));
    if utc >= start && utc < end { -4 } else { -5 }
}
/// Kalshi names a 15-minute market by its close in US Eastern time:
/// SERIES-YYMONDDHHMM, and the market adds -MM.
fn series_ticker(series: &str, close_ms: i64) -> (String, String) {
    let utc = chrono::DateTime::from_timestamp_millis(close_ms).unwrap_or_default();
    let local = utc.naive_utc() + chrono::Duration::hours(eastern_offset_hours(utc));
    let event = format!(
        "{series}-{}",
        local.format("%y%b%d%H%M").to_string().to_ascii_uppercase()
    );
    let ticker = format!("{event}-{}", local.format("%M"));
    (event, ticker)
}

fn select_market(value: &Value, received_ms: i64) -> Option<Market> {
    value["markets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(parse_market)
        .filter(|m| {
            m.open_ms <= received_ms
                && received_ms < m.close_ms
                && (m.status == "active" || m.status == "open")
        })
        .max_by_key(|m| m.open_ms)
}

fn parse_market(v: &Value) -> Option<Market> {
    let ticker = v["ticker"].as_str()?;
    let event = v["event_ticker"].as_str()?;
    if !ticker.starts_with("KXBTC15M-")
        || !event.starts_with("KXBTC15M-")
        || !ticker
            .bytes()
            .chain(event.bytes())
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    let open = timestamp(&v["open_time"])?;
    let close = timestamp(&v["close_time"])?;
    if close <= open {
        return None;
    }
    // custom_strike.floor_strike carries the full precision; the top-level
    // number is rounded for low-priced coins.
    let strike = number(&v["custom_strike"]["floor_strike"]).or_else(|| number(&v["floor_strike"]));
    Some(Market {
        ticker: ticker.into(),
        event_ticker: event.into(),
        title: v["title"].as_str().unwrap_or("Bitcoin 15 minute").into(),
        open_ms: open,
        close_ms: close,
        strike,
        strike_source: strike.map(|_| "confirmed".into()),
        strike_decimals: v["custom_strike"]["round_digits"]
            .as_str()
            .and_then(|d| d.parse().ok())
            .or_else(|| {
                v["custom_strike"]["round_digits"]
                    .as_u64()
                    .map(|d| d as u32)
            }),
        identity_source: Some("rest".into()),
        strike_type: v["strike_type"].as_str().unwrap_or("").into(),
        status: v["status"].as_str().unwrap_or("unknown").into(),
        selection_state: "current".into(),
        volume_received_ms: None,
        open_interest_received_ms: None,
        volume_source: None,
        open_interest_source: None,
        remaining_ms: 0,
        elapsed_fraction: 0.,
        price_ranges: v["price_ranges"].as_array().cloned().unwrap_or_default(),
        volume: fixed(&v["volume_fp"], 2)
            .filter(|q| *q >= 0)
            .map(|q| q as f64 / 100.),
        open_interest: fixed(&v["open_interest_fp"], 2)
            .filter(|q| *q >= 0)
            .map(|q| q as f64 / 100.),
        ..Market::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn market(ticker: &str, close: i64) -> Market {
        Market {
            ticker: ticker.into(),
            event_ticker: ticker.into(),
            title: "Bitcoin".into(),
            open_ms: close - 900000,
            close_ms: close,
            strike: Some(64000.),
            strike_type: "greater_or_equal".into(),
            status: "active".into(),
            selection_state: "current".into(),
            volume_received_ms: None,
            open_interest_received_ms: None,
            volume_source: None,
            open_interest_source: None,
            remaining_ms: 0,
            elapsed_fraction: 0.,
            price_ranges: vec![],
            volume: None,
            open_interest: None,
            strike_source: Some("confirmed".into()),
            strike_decimals: Some(2),
            identity_source: Some("rest".into()),
            ..Market::default()
        }
    }
    fn state() -> State {
        let mut s = State::new();
        s.bind_market(market("KXBTC15M-TEST", 1_000_000), 100_000);
        s
    }
    fn snapshot(seq: u64, yes: Value, no: Value) -> Value {
        json!({"type":"orderbook_snapshot","sid":1,"seq":seq,"msg":{"market_ticker":"KXBTC15M-TEST","yes_dollars_fp":yes,"no_dollars_fp":no,"clock":11}})
    }
    fn delta(seq: u64, side: &str, p: &str, q: &str) -> Value {
        json!({"type":"orderbook_delta","sid":1,"seq":seq,"msg":{"market_ticker":"KXBTC15M-TEST","side":side,"price_dollars":p,"delta_fp":q,"clock":11,"ts_ms":100_000}})
    }
    fn brti(ts: i64, v: f64, count: u64) -> Value {
        json!({"type":"cfbenchmarks_value","sending_ts_ms":ts+60,"msg":{"index_id":"BRTI","received_at":ts+40,"data":{"time":ts,"value":v},"avg_60s_data":{"value":"64000.12345678","window_size":count,"window_start_ts_ms":ts-60000,"window_end_ts_exclusive":ts}}})
    }
    fn trade(id: &str, seq: u64, ts: i64, side: &str, qty: &str) -> Value {
        json!({"type":"trade","sid":3,"seq":seq,"msg":{"trade_id":id,"market_ticker":"KXBTC15M-TEST","yes_price_dollars":"0.1234","count_fp":qty,"ts_ms":ts,"taker_side":side,"is_block_trade":true}})
    }
    #[test]
    fn exact_decimal_units_and_no_float_dust() {
        assert_eq!(fixed(&json!("-0.01"), 2), Some(-1));
        assert_eq!(price(&json!("0.1234")), Some(1234));
        assert_eq!(fixed(&json!("1.001"), 2), None);
        assert_eq!(fixed(&json!("NaN"), 2), None);
        let mut b = ExactBook::default();
        b.replace(
            &snapshot(1, json!([["0.1234", "0.30"]]), json!([])),
            true,
            1,
        )
        .unwrap();
        for (seq, q) in [(2, "-0.10"), (3, "-0.20")] {
            b.delta(&delta(seq, "yes", "0.1234", q), true, seq as i64)
                .unwrap();
        }
        assert!(b.bids.is_empty());
        assert!(b.quotes(true).yes_bid_cents.is_none());
        assert!(b.synced);
    }
    #[test]
    fn native_and_yes_scale_books_have_identical_sorted_geometry() {
        let mut a = ExactBook::default();
        let mut b = ExactBook::default();
        a.replace(
            &snapshot(
                1,
                json!([["0.1200", "1.25"]]),
                json!([["0.9000", "2.50"], ["0.1300", "3.75"]]),
            ),
            true,
            1,
        )
        .unwrap();
        b.replace(
            &snapshot(
                1,
                json!([["0.1200", "1.25"]]),
                json!([["0.1000", "2.50"], ["0.8700", "3.75"]]),
            ),
            false,
            1,
        )
        .unwrap();
        assert_eq!(a.asks, b.asks);
        let q = a.quotes(true);
        assert_eq!(q.yes_ask_cents, Some(13.));
        assert_eq!(q.no_bid_cents, Some(87.));
        assert_eq!(a.view(true).asks[1].cumulative_quantity, 6.25);
    }
    #[test]
    fn one_sided_empty_and_replacement_are_valid() {
        let mut b = ExactBook::default();
        b.replace(
            &snapshot(1, json!([["0.5000", "1.00"]]), json!([])),
            true,
            1,
        )
        .unwrap();
        assert!(b.quotes(true).valid);
        assert_eq!(b.quotes(true).yes_ask_cents, None);
        b.replace(&snapshot(8, json!([]), json!([])), true, 2)
            .unwrap();
        assert!(b.synced);
        assert!(b.bids.is_empty());
        assert!(b.asks.is_empty());
    }
    #[test]
    fn snapshot_with_an_omitted_side_is_a_valid_one_sided_book() {
        // A just-opened market at the 19:00 close sent a snapshot that failed
        // validation and forced a reconnect; Kalshi omits an empty side's key.
        let mut s = state();
        let frame = json!({"type":"orderbook_snapshot","sid":4,"seq":1,"msg":{"market_ticker":"KXBTC15M-TEST","yes_dollars_fp":[["0.4300","10.00"]]}});
        assert!(s.market_frame(&frame, "KXBTC15M-TEST", 100_000));
        let q = s.snapshot(100_001).quotes;
        assert!(q.valid);
        assert_eq!((q.yes_bid_cents, q.yes_ask_cents), (Some(43.), None));
        let bad = json!({"type":"orderbook_snapshot","sid":4,"seq":1,"msg":{"market_ticker":"KXBTC15M-TEST","yes_dollars_fp":"x"}});
        assert!(!s.market_frame(&bad, "KXBTC15M-TEST", 100_002));
    }
    #[test]
    fn same_clock_deltas_apply_and_seq_gap_forces_fresh_snapshot() {
        let mut s = state();
        assert!(s.market_frame(
            &snapshot(1, json!([["0.5000", "1.00"]]), json!([])),
            "KXBTC15M-TEST",
            100_000
        ));
        assert!(s.market_frame(&delta(2, "yes", "0.5000", "0.25"), "KXBTC15M-TEST", 100_001));
        assert!(s.market_frame(&delta(3, "yes", "0.5000", "0.25"), "KXBTC15M-TEST", 100_002));
        assert_eq!(s.book.bids[&5000], 150);
        assert!(!s.market_frame(&delta(5, "yes", "0.5000", "0.25"), "KXBTC15M-TEST", 100_003));
        assert!(!s.snapshot(100_004).quotes.valid);
        assert!(s.market_frame(
            &snapshot(1, json!([["0.5000", "4.00"]]), json!([])),
            "KXBTC15M-TEST",
            100_005
        ));
        assert_eq!(s.snapshot(100_006).quotes.yes_bid_size, Some(4.));
    }
    #[test]
    fn invalid_negative_and_crossed_book_never_publish() {
        let mut s = state();
        s.market_frame(
            &snapshot(1, json!([["0.5000", "1.00"]]), json!([["0.6000", "2.00"]])),
            "KXBTC15M-TEST",
            100_000,
        );
        assert!(!s.market_frame(
            &delta(2, "yes", "0.5000", "-1.01"),
            "KXBTC15M-TEST",
            100_001
        ));
        assert!(!s.snapshot(100_002).book.synced);
        assert!(!s.market_frame(
            &snapshot(1, json!([["0.7000", "1.00"]]), json!([["0.6000", "2.00"]])),
            "KXBTC15M-TEST",
            100_003
        ));
        assert!(s.snapshot(100_004).quotes.spread_cents.is_none());
    }
    #[test]
    fn ticker_cannot_refresh_or_repair_book_and_expired_quotes_absent() {
        let mut s = state();
        s.market_frame(
            &snapshot(1, json!([["0.5000", "1.00"]]), json!([])),
            "KXBTC15M-TEST",
            100_000,
        );
        let tick = json!({"type":"ticker","msg":{"market_ticker":"KXBTC15M-TEST","ts_ms":111000,"yes_bid_dollars":"0.9"}});
        s.market_frame(&tick, "KXBTC15M-TEST", 111000);
        assert!(!s.snapshot(111000).quotes.valid);
        assert_eq!(s.source("kalshi").received_ms, Some(100000));
        assert!(!s.snapshot(1_000_000).quotes.valid);
    }
    #[test]
    fn rollover_rejects_predecessor_resets_tape_and_keeps_benchmark() {
        let mut s = state();
        s.brti_frame(&brti(100000, 64001., 0), 100080);
        s.market_frame(
            &trade("a", 1, 100000, "yes", "2.50"),
            "KXBTC15M-TEST",
            100001,
        );
        s.bind_market(market("KXBTC15M-NEXT", 1_900_000), 1_000_000);
        assert!(!s.snapshot(1_000_000).quotes.valid);
        assert!(s.trades.is_empty());
        assert!(s.ids.is_empty());
        assert_eq!(s.benchmark.value, Some(64001.));
        assert_eq!(s.previous.as_ref().unwrap().ticker, "KXBTC15M-TEST");
        s.market_frame(
            &trade("b", 2, 100000, "yes", "3.00"),
            "KXBTC15M-TEST",
            1_000_001,
        );
        assert!(s.trades.is_empty());
    }
    #[test]
    fn changed_metadata_strike_and_close_are_authoritative() {
        let mut s = state();
        let mut m = market("KXBTC15M-TEST", 900000);
        m.strike = Some(65000.);
        s.bind_market(m, 100000);
        s.brti_frame(&brti(100000, 65010., 1), 100080);
        let snap = s.snapshot(100080);
        assert_eq!(snap.market.unwrap().close_ms, 900000);
        assert_eq!(snap.benchmark.difference_from_strike, Some(10.));
        assert!(s.previous.is_none());
    }
    #[test]
    fn literal_average_zero_count_and_distinct_clocks() {
        let mut s = state();
        s.brti_frame(&brti(100000, 64001., 0), 100090);
        let b = s.snapshot(100100).benchmark;
        assert_eq!(
            (
                b.source_ms,
                b.kalshi_received_ms,
                b.sending_ms,
                b.received_ms
            ),
            (Some(100000), Some(100040), Some(100060), Some(100090))
        );
        let avg = b.trailing.unwrap();
        assert_eq!(avg.count, 0);
        assert_eq!(avg.value, Some(64000.12345678));
        assert_eq!(s.benchmark_history[0].avg60, None);
        assert!(b.delta_10s.is_none());
    }
    #[test]
    fn final_minute_matches_current_bounds_in_progress_and_rollover() {
        let mut s = state();
        let mut frame = brti(950000, 64001., 10);
        frame["msg"]["last_60s_windowed_average_15min"] = json!({"value":"64000.00000000","window_size":10,"window_start_ts_ms":940000,"window_end_ts_exclusive":950000});
        s.brti_frame(&frame, 950080);
        assert_eq!(s.snapshot(950100).benchmark.final_minute.unwrap().count, 10);
        s.bind_market(market("KXBTC15M-NEXT", 1900000), 1000000);
        assert!(s.snapshot(1000001).benchmark.final_minute.is_none());
    }
    #[test]
    fn changes_use_the_two_endpoint_ticks_across_a_gap() {
        let mut s = state();
        for n in 0..=60 {
            s.brti_frame(
                &brti(100000 + n * 1000, 64000. + n as f64, n as u64),
                100080 + n * 1000,
            );
        }
        let snap = s.snapshot(160080);
        assert_eq!(snap.benchmark.delta_60s, Some(60.));
        assert_eq!(snap.benchmark.range_60s.unwrap().range, 60.);
        // 161 s is missing: the ticks at 152 s and 162 s still give the 10 s change,
        // and the 60 s range covers the ticks received.
        s.brti_frame(&brti(162000, 64062., 60), 162080);
        let b = s.snapshot(162080).benchmark;
        assert_eq!(b.delta_10s, Some(10.));
        assert_eq!(b.delta_60s, Some(60.));
        assert_eq!(b.range_60s.unwrap().range, 60.);
        assert_eq!(s.source("brti").gaps, 1);
        // At 191 s the tick 30 s earlier (161 s) is the missing one: no 30 s change.
        for n in 163..=191 {
            s.brti_frame(&brti(n * 1000, 64000. + n as f64 - 100., 60), n * 1000 + 80);
        }
        let b = s.snapshot(191_080).benchmark;
        assert_eq!(b.delta_30s, None);
        assert_eq!(b.delta_10s, Some(10.));
        assert_eq!(s.snapshot(170000).benchmark.difference_from_strike, None);
    }
    #[test]
    fn reconnect_gap_uses_source_axis_not_local_receipt() {
        let mut s = state();
        s.brti_frame(&brti(100000, 64000., 1), 105000);
        s.disconnect("brti", 105100);
        s.brti_frame(&brti(101000, 64001., 2), 105200);
        assert!(
            s.benchmark_history
                .iter()
                .zip(s.benchmark_history.iter().skip(1))
                .all(|(a, b)| a.ts_ms < b.ts_ms)
        );
        assert_eq!(s.benchmark_history[1].ts_ms, 100001);
    }
    #[test]
    fn unique_trade_flow_is_event_time_rolling_sum_with_partial_coverage() {
        let mut s = state();
        s.market_frame(&snapshot(1, json!([]), json!([])), "KXBTC15M-TEST", 100000);
        for (id, seq, ts, side, q) in [
            ("a", 1, 100000, "yes", "1.25"),
            ("a", 2, 100000, "yes", "1.25"),
            ("b", 3, 100001, "no", "2.50"),
            ("old", 4, 60000, "yes", "100.00"),
        ] {
            s.market_frame(&trade(id, seq, ts, side, q), "KXBTC15M-TEST", 100002);
        }
        let f = s.snapshot(100003).flow;
        assert_eq!(f.trade_count, 2);
        assert_eq!(f.yes_quantity, 1.25);
        assert_eq!(f.no_quantity, 2.5);
        assert!(!f.complete);
        assert_eq!(s.snapshot(130002).flow.trade_count, 0);
        s.disconnect("kalshi", 130003);
        assert_eq!(s.snapshot(130004).flow.observed_seconds, 0.);
    }
    #[test]
    fn modern_taker_outcome_is_authoritative() {
        let mut s = state();
        let mut t = trade("a", 1, 100000, "no", "1.00");
        t["msg"]["taker_outcome_side"] = json!("yes");
        s.market_frame(&t, "KXBTC15M-TEST", 100000);
        assert_eq!(s.snapshot(100000).flow.yes_quantity, 1.);
    }
    #[test]
    fn kraken_repeated_timestamp_updates_receipt_but_heartbeat_does_not() {
        let mut s = state();
        let mut f = json!({"channel":"ticker","data":[{"symbol":"BTC/USD","bid":64000.,"ask":64001.,"timestamp":"2026-11-17T02:54:46.096841Z"}]});
        let received = timestamp(&f["data"][0]["timestamp"]).unwrap() + 80;
        s.spot_frame("kraken", &f, received);
        let source = s.source("kraken").source_ms;
        f["data"][0]["bid"] = json!(64000.5);
        s.spot_frame("kraken", &f, received + 100);
        assert_eq!(s.source("kraken").bid, Some(64000.5));
        assert_eq!(s.source("kraken").source_ms, source);
        assert_eq!(s.source("kraken").received_ms, Some(received + 100));
        s.spot_frame("kraken", &json!({"channel":"heartbeat"}), received + 200);
        assert_eq!(s.source("kraken").received_ms, Some(received + 100));
    }
    #[test]
    fn history_and_dedup_are_bounded_and_no_initial_fake_values() {
        let mut s = state();
        let initial = s.snapshot(100000);
        assert!(initial.benchmark.value.is_none());
        assert!(initial.quotes.yes_bid_cents.is_none());
        assert!(initial.history.benchmark.is_empty());
        for n in 0..2000 {
            s.brti_frame(&brti(100000 + n * 1000, 64000., 0), 100080 + n * 1000);
            s.sample_quotes(100080 + n * 1000);
        }
        assert_eq!(s.benchmark_history.len(), HISTORY_LIMIT);
        assert_eq!(s.quote_history.len(), HISTORY_LIMIT);
        for n in 0..DEDUP_LIMIT {
            s.ids.insert(n.to_string(), 100000);
        }
        s.market_frame(
            &trade("overflow", 1, 100000, "yes", "1.00"),
            "KXBTC15M-TEST",
            100000,
        );
        assert!(s.ids.len() <= DEDUP_LIMIT);
        assert_eq!(s.coverage_start, Some(100000));
    }
    #[test]
    fn metadata_uses_close_not_expiration_and_rejects_other_series() {
        let v = json!({"ticker":"KXBTC15M-TEST","event_ticker":"KXBTC15M-TEST","open_time":"2026-11-17T02:30:00Z","close_time":"2026-11-17T02:45:00Z","expiration_time":"2026-11-18T02:45:00Z","floor_strike":"64000.12","status":"active"});
        let m = parse_market(&v).unwrap();
        assert_eq!(m.close_ms - m.open_ms, 900000);
        assert_eq!(m.strike, Some(64000.12));
        let mut invalid = v;
        invalid["ticker"] = json!("OTHER-TEST");
        assert!(parse_market(&invalid).is_none());
    }
    #[test]
    fn lifecycle_pauses_immediately_and_cached_rest_cannot_undo_newer_event() {
        let mut s = state();
        s.market_frame(
            &snapshot(1, json!([["0.5000", "1.00"]]), json!([])),
            "KXBTC15M-TEST",
            100000,
        );
        let event = json!({"type":"market_lifecycle_v2","sending_ts_ms":100010,"msg":{"market_ticker":"KXBTC15M-TEST","event_type":"deactivated"}});
        s.market_frame(&event, "KXBTC15M-TEST", 100020);
        assert!(!s.snapshot(100021).quotes.valid);
        assert_eq!(s.market.as_ref().unwrap().status, "inactive");
        s.bind_market(market("KXBTC15M-TEST", 1000000), 110000);
        assert_eq!(s.market.as_ref().unwrap().status, "inactive");
        let update = json!({"type":"market_lifecycle_v2","sending_ts_ms":110001,"msg":{"market_ticker":"KXBTC15M-TEST","event_type":"metadata_updated","floor_strike":65000.25,"strike_type":"greater","close_ts":950}});
        s.market_frame(&update, "KXBTC15M-TEST", 110002);
        assert_eq!(s.market.as_ref().unwrap().close_ms, 950000);
        assert_eq!(s.market.as_ref().unwrap().strike, Some(65000.25));
        s.market_frame(&event, "KXBTC15M-TEST", 110003);
        assert_eq!(s.lifecycle_source_ms, Some(110001));
        let activate = json!({"type":"market_lifecycle_v2","sending_ts_ms":110004,"msg":{"market_ticker":"KXBTC15M-TEST","event_type":"activated"}});
        s.market_frame(&activate, "KXBTC15M-TEST", 110005);
        assert!(s.current(110005));
        assert!(!s.book.synced);
    }
    #[test]
    fn delayed_metadata_response_selects_market_at_actual_receipt_boundary() {
        let old = json!({"ticker":"KXBTC15M-OLD","event_ticker":"KXBTC15M-OLD","status":"active","open_time":"2026-11-17T02:30:00Z","close_time":"2026-11-17T02:45:00Z"});
        let new = json!({"ticker":"KXBTC15M-NEW","event_ticker":"KXBTC15M-NEW","status":"active","open_time":"2026-11-17T02:45:00Z","close_time":"2026-11-17T03:00:00Z"});
        let boundary = parse_market(&old).unwrap().close_ms;
        let response = json!({"markets":[old,new]});
        assert_eq!(
            select_market(&response, boundary - 1).unwrap().ticker,
            "KXBTC15M-OLD"
        );
        assert_eq!(
            select_market(&response, boundary).unwrap().ticker,
            "KXBTC15M-NEW"
        );
    }
    #[test]
    fn ticker_updates_contract_volume_without_quote_age_and_gap_is_not_duplicated() {
        let mut s = state();
        s.market_frame(&snapshot(1, json!([]), json!([])), "KXBTC15M-TEST", 100000);
        s.market_frame(&json!({"type":"ticker","msg":{"market_ticker":"KXBTC15M-TEST","volume_fp":"2469.12","open_interest_fp":"1578.02"}}),"KXBTC15M-TEST",101000);
        assert_eq!(s.market.as_ref().unwrap().volume, Some(1234.56));
        assert_eq!(s.market.as_ref().unwrap().open_interest, Some(789.01));
        assert_eq!(s.source("kalshi").received_ms, Some(100000));
        s.brti_frame(&brti(100000, 64000., 1), 100080);
        s.disconnect("brti", 105000);
        s.disconnect("brti", 106000);
        s.brti_frame(&brti(110000, 64001., 1), 110080);
        assert_eq!(s.benchmark_history.len(), 3);
        assert!(s.benchmark_history[1].value.is_none());
    }
    /// The ticker's volume and open interest count each
    /// contract twice, so the market reads half of them, and the volume added
    /// between two ticker frames equals the contracts the trade channel printed.
    #[test]
    fn ticker_volume_and_open_interest_match_the_trade_channel_count() {
        let rec: Value =
            serde_json::from_str(include_str!("../tests/fixtures/kalshi-ticker-volume.json"))
                .unwrap();
        let ticker = "KXBTC15M-26NOV182130-30";
        let close = 1_795_055_400_000; // 2026-11-19T02:30:00Z
        let mut s = State::new();
        let mut m = market(ticker, close);
        m.event_ticker = "KXBTC15M-26NOV182130".into();
        s.bind_market(m, close - 720_000);
        let at = |f: &Value| f["msg"]["ts_ms"].as_i64().unwrap() + 30;
        let (a, b) = (&rec["ticker"][0], &rec["ticker"][1]);
        s.market_frame(a, ticker, at(a));
        let first = s.market.as_ref().unwrap().clone();
        assert_eq!(first.volume, Some(500_000.14)); // volume_fp 1000000.28
        assert_eq!(first.open_interest, Some(250_000.19)); // open_interest_fp 500000.38
        assert_eq!(a["msg"]["dollar_volume"], 500_000);
        let mut contracts = 0_i64;
        for t in rec["trades"].as_array().unwrap() {
            assert!(s.market_frame(t, ticker, at(t)));
            contracts += fixed(&t["msg"]["count_fp"], 2).unwrap();
        }
        s.market_frame(b, ticker, at(b));
        let second = s.market.as_ref().unwrap();
        let added = second.volume.unwrap() - first.volume.unwrap();
        assert_eq!(contracts, 248_348);
        assert!((added - 2483.48).abs() < 1e-6, "{added}");
        assert_eq!(second.volume_source.as_deref(), Some("kalshi_ticker"));
    }
    #[test]
    fn final_close_tick_average_survives_receipt_delay_and_overflow_marks_partial() {
        let mut s = state();
        let mut f = brti(1000000, 64001., 60);
        f["msg"]["last_60s_windowed_average_15min"] = json!({"value":"64000.00000000","window_size":60,"window_start_ts_ms":940000,"window_end_ts_exclusive":1000000});
        s.brti_frame(&f, 1000080);
        assert_eq!(
            s.snapshot(1000090).benchmark.final_minute.unwrap().count,
            60
        );
        s.coverage_start = Some(60000);
        let t = Trade {
            id: "old".into(),
            ts_ms: 100000,
            yes_price_cents: 50.,
            no_price_cents: 50.,
            quantity: 1.,
            taker_side: "yes".into(),
            is_block: false,
        };
        for _ in 0..TAPE_LIMIT {
            s.tape.push_back(TapeEntry {
                trade: t.clone(),
                quantity: 100,
                received_ms: 100000,
            });
        }
        s.market_frame(
            &trade("new", 1, 100001, "yes", "1.00"),
            "KXBTC15M-TEST",
            100001,
        );
        assert_eq!(s.tape.len(), TAPE_LIMIT);
        assert_eq!(s.coverage_start, Some(100001));
        assert!(!s.snapshot(100002).flow.complete);
    }
    #[tokio::test]
    async fn shutdown_is_shared_and_does_not_start_sources_after_stop() {
        let e = Engine::new(Config::load());
        let clone = e.clone();
        clone.shutdown();
        tokio::time::timeout(std::time::Duration::from_millis(100), e.run())
            .await
            .expect("stopped engine finishes without opening network sources");
    }
    #[test]
    fn cached_rest_cannot_replace_stream_stats_including_falling_open_interest() {
        let mut s = state();
        let mut initial = market("KXBTC15M-TEST", 1_000_000);
        initial.volume = Some(100.);
        initial.open_interest = Some(1000.);
        s.bind_market(initial, 100000);
        // REST remains useful before this ticker has supplied either statistic.
        let mut newer_rest = market("KXBTC15M-TEST", 1_000_000);
        newer_rest.volume = Some(110.);
        newer_rest.open_interest = Some(900.);
        s.bind_market(newer_rest.clone(), 101000);
        assert_eq!(s.market.as_ref().unwrap().open_interest, Some(900.));
        let tick = |oi: &str| json!({"type":"ticker","msg":{"market_ticker":"KXBTC15M-TEST","volume_fp":"251.00","open_interest_fp":oi}});
        s.market_frame(&tick("2000.00"), "KXBTC15M-TEST", 102000);
        s.market_frame(&tick("1600.50"), "KXBTC15M-TEST", 103000);
        s.bind_market(newer_rest, 116000);
        let m = s.market.as_ref().unwrap();
        assert_eq!(m.volume, Some(125.5));
        assert_eq!(m.open_interest, Some(800.25));
        assert_eq!(s.stream_oi_received_ms, Some(103000));
        // A different ticker owns fresh REST fallback, never predecessor stats.
        let mut next = market("KXBTC15M-NEXT", 1_900_000);
        next.volume = Some(1.);
        next.open_interest = Some(2.);
        s.bind_market(next, 1_000_000);
        assert_eq!(s.market.as_ref().unwrap().open_interest, Some(2.));
        assert_eq!(s.stream_oi_received_ms, None);
    }
    #[test]
    fn detail_response_uses_its_own_receipt_for_lifecycle_guard_and_source_clock() {
        let mut s = state();
        s.lifecycle_until = 120000;
        s.market.as_mut().unwrap().status = "inactive".into();
        // The empty list arrived before the 20s guard expired; the subsequent
        // detail request completed later, across both the guard and close.
        let list_received = 119000;
        let detail_received = 125000;
        let mut detail = market("KXBTC15M-TEST", 120000);
        detail.open_ms = 100000;
        assert!(list_received < s.lifecycle_until);
        s.metadata_received(Some(detail), detail_received);
        assert_eq!(s.market.as_ref().unwrap().status, "active");
        assert_eq!(s.source("metadata").received_ms, Some(detail_received));
        assert!(!s.current(detail_received));
        assert_eq!(s.snapshot(detail_received).market.unwrap().remaining_ms, 0);
    }
    #[test]
    fn implausibly_future_benchmark_is_rejected_without_poisoning_next_tick() {
        let mut s = state();
        s.brti_frame(&brti(100000, 64000., 1), 100080);
        s.brti_frame(&brti(3_600_000, 99999., 60), 100100);
        assert_eq!(s.benchmark.source_ms, Some(100000));
        assert_eq!(s.benchmark.value, Some(64000.));
        assert_eq!(s.benchmark_history.len(), 1);
        assert_eq!(s.diagnostics.rejected_messages, 1);
        s.brti_frame(&brti(101000, 64001., 2), 101080);
        assert_eq!(s.benchmark.source_ms, Some(101000));
        assert_eq!(
            s.snapshot(101080).benchmark.difference_from_strike,
            Some(1.)
        );
        assert_eq!(s.benchmark_history.len(), 2);
    }
    #[test]
    fn tolerated_future_benchmark_keeps_raw_clock_but_comparisons_wait() {
        let mut s = state();
        s.brti_frame(&brti(101000, 64001., 1), 100500);
        let future = s.snapshot(100600);
        assert_eq!(future.benchmark.source_ms, Some(101000));
        assert_eq!(future.benchmark.received_ms, Some(100500));
        assert_eq!(future.benchmark.difference_from_strike, None);
        assert_eq!(future.benchmark.delta_10s, None);
        assert!(
            future
                .sources
                .iter()
                .all(|s| s.difference_from_brti.is_none())
        );
        assert_eq!(
            s.snapshot(101000).benchmark.difference_from_strike,
            Some(1.)
        );
    }
    #[test]
    fn empty_discovery_suppresses_old_book_until_verified_selection() {
        let mut s = state();
        s.market_frame(
            &snapshot(1, json!([["0.40", "2"]]), json!([["0.50", "3"]])),
            "KXBTC15M-TEST",
            100000,
        );
        assert!(s.snapshot(100001).quotes.valid);
        s.metadata_received(None, 100002);
        let empty = s.snapshot(100003);
        assert!(!empty.quotes.valid);
        assert_eq!(empty.market.unwrap().selection_state, "unavailable");
        assert_eq!(s.source("metadata").state, "selection unavailable");
        s.metadata_received(Some(market("KXBTC15M-TEST", 1_000_000)), 100004);
        // Identity recovery cannot resurrect a depth state invalidated by uncertainty.
        assert!(!s.snapshot(100005).quotes.valid);
        s.market_frame(
            &snapshot(1, json!([["0.40", "2"]]), json!([["0.50", "3"]])),
            "KXBTC15M-TEST",
            100006,
        );
        assert!(s.snapshot(100007).quotes.valid);
    }
    #[test]
    fn ticker_stat_ownership_expires_and_disconnect_releases_it() {
        let mut s = state();
        let tick = json!({"type":"ticker","msg":{"market_ticker":"KXBTC15M-TEST","volume_fp":"20.00","open_interest_fp":"10.00"}});
        s.market_frame(&tick, "KXBTC15M-TEST", 100000);
        let mut rest = market("KXBTC15M-TEST", 1_000_000);
        rest.volume = Some(11.);
        rest.open_interest = Some(4.);
        s.metadata_received(Some(rest.clone()), 100100);
        assert_eq!(s.market.as_ref().unwrap().volume, Some(10.));
        assert_eq!(
            s.market.as_ref().unwrap().volume_source.as_deref(),
            Some("kalshi_ticker")
        );
        s.metadata_received(Some(rest.clone()), 120001);
        assert_eq!(s.market.as_ref().unwrap().volume, Some(11.));
        assert_eq!(s.market.as_ref().unwrap().volume_received_ms, Some(120001));
        s.market_frame(&tick, "KXBTC15M-TEST", 120002);
        s.disconnect("kalshi", 120003);
        s.metadata_received(Some(rest), 120004);
        assert_eq!(s.market.as_ref().unwrap().volume, Some(11.));
        assert_eq!(
            s.market.as_ref().unwrap().volume_source.as_deref(),
            Some("kalshi_rest")
        );
    }
    #[test]
    fn coinbase_book_time_differs_from_kraken_reported_ticker_clock() {
        let mut s = state();
        s.brti_frame(&brti(100000, 64000., 1), 100010);
        s.coinbase_frame(&json!({"type":"snapshot","product_id":"BTC-USD","bids":[["64001.00","1"]],"asks":[["64003.00","1"]]}), 100000);
        let cb = |time: i64| json!({"type":"l2update","product_id":"BTC-USD","time":time,"changes":[["buy","63000.00","1"]]});
        s.coinbase_frame(&cb(80000), 100020);
        assert_eq!(
            s.snapshot(100030)
                .sources
                .iter()
                .find(|s| s.id == "coinbase")
                .unwrap()
                .comparison_state,
            "source stale"
        );
        assert!(
            s.snapshot(100030)
                .sources
                .iter()
                .find(|s| s.id == "coinbase")
                .unwrap()
                .difference_from_brti
                .is_none()
        );
        s.coinbase_frame(&cb(100000), 100040);
        assert_eq!(
            s.snapshot(100050)
                .sources
                .iter()
                .find(|s| s.id == "coinbase")
                .unwrap()
                .difference_from_brti,
            Some(2.)
        );
        s.coinbase_frame(&cb(99000), 100060);
        assert_eq!(s.source("coinbase").received_ms, Some(100040));
        assert_eq!(
            s.snapshot(100070)
                .sources
                .iter()
                .find(|s| s.id == "coinbase")
                .unwrap()
                .comparison_state,
            "time uncertain"
        );
        s.coinbase_frame(&cb(200000), 100080);
        assert_eq!(s.source("coinbase").source_ms, Some(100000));
        let kr = |bid| json!({"channel":"ticker","data":[{"symbol":"BTC/USD","timestamp":80000,"bid":bid,"ask":64003.}]});
        s.spot_frame("kraken", &kr(64001.), 100020);
        s.spot_frame("kraken", &kr(64002.), 100080);
        assert_eq!(s.source("kraken").received_ms, Some(100080));
        assert_eq!(
            s.snapshot(100090)
                .sources
                .iter()
                .find(|s| s.id == "kraken")
                .unwrap()
                .difference_from_brti,
            Some(2.5)
        );
    }
    #[test]
    fn descriptive_depth_bands_use_inclusive_touch_relative_exact_prices() {
        let mut b = ExactBook::default();
        b.replace(
            &snapshot(
                1,
                json!([["0.50", "2"], ["0.48", "3"], ["0.4799", "100"]]),
                json!([["0.51", "4"], ["0.53", "1"], ["0.5301", "100"]]),
            ),
            true,
            100000,
        )
        .unwrap();
        let m = b.microstructure(true);
        assert_eq!(m.top_bid_quantity, Some(2.));
        assert_eq!(m.top_ask_quantity, Some(4.));
        assert_eq!(m.top_imbalance, Some(-1. / 3.));
        assert_eq!(m.band_bid_quantity, Some(5.));
        assert_eq!(m.band_ask_quantity, Some(5.));
        assert_eq!(m.band_imbalance, Some(0.));
        assert!(b.microstructure(false).top_imbalance.is_none());
        let asks = b.asks.clone();
        b.asks.clear();
        let bid_only = b.microstructure(true);
        assert_eq!(bid_only.top_bid_quantity, Some(2.));
        assert_eq!(bid_only.band_bid_quantity, Some(5.));
        assert!(bid_only.top_ask_quantity.is_none());
        assert!(bid_only.band_ask_quantity.is_none());
        assert!(bid_only.top_imbalance.is_none());
        assert!(bid_only.band_imbalance.is_none());
        b.asks = asks;
        b.bids.clear();
        let ask_only = b.microstructure(true);
        assert_eq!(ask_only.top_ask_quantity, Some(4.));
        assert_eq!(ask_only.band_ask_quantity, Some(5.));
        assert!(ask_only.top_bid_quantity.is_none());
        assert!(ask_only.band_bid_quantity.is_none());
        assert!(ask_only.top_imbalance.is_none());
        assert!(ask_only.band_imbalance.is_none());
    }
    #[test]
    fn target_path_counts_samples_skips_equalities_and_rebinds_strike() {
        let mut s = state();
        for n in 0..=60 {
            let value = match n {
                0..=19 => 64001.,
                20..=39 => 64000.,
                _ => 63999.,
            };
            s.brti_frame(&brti(100000 + n * 1000, value, 60), 100010 + n * 1000);
        }
        let snap = s.snapshot(160010);
        let p = &snap.benchmark.target_path;
        // The last 60 one-second samples: 101 s ..= 160 s.
        assert_eq!(p.basis, "last_60s");
        assert_eq!(
            (p.start_ms, p.end_ms, p.count),
            (Some(101000), Some(160000), 60)
        );
        assert!(p.complete);
        assert_eq!(
            (p.above_count, p.at_target_count, p.below_count),
            (Some(19), Some(20), Some(21))
        );
        assert_eq!((p.crossings, p.last_cross_ms), (Some(1), Some(140000)));
        let h = &snap.benchmark.horizons[0];
        assert_eq!(h.travel_usd, Some(2.));
        assert_eq!(h.range_position, Some(0.));
        assert_eq!(h.target_position, Some(0.5));
        let mut next = market("KXBTC15M-NEXT", 1_000_000);
        next.strike = Some(64002.);
        s.bind_market(next, 160010);
        let snap = s.snapshot(160010);
        assert_eq!(snap.benchmark.target_path.below_count, Some(60));
        assert_eq!(snap.benchmark.target_path.crossings, Some(0));
        assert_eq!(snap.benchmark.target_path.last_cross_ms, None);
        assert_eq!(snap.benchmark.horizons[0].target_position, Some(1.5));
        // Stale BRTI: the counts stay, the 60 are no longer complete.
        assert!(!s.snapshot(170000).benchmark.target_path.complete);
        // A missing second: the samples present are counted, not complete.
        let mut g = state();
        for n in (0..=60).filter(|n| *n != 30) {
            let value = if n < 20 {
                64001.
            } else if n < 40 {
                64000.
            } else {
                63999.
            };
            g.brti_frame(&brti(100000 + n * 1000, value, 60), 100010 + n * 1000);
        }
        let snap = g.snapshot(160010);
        let p = &snap.benchmark.target_path;
        assert_eq!(p.count, 59);
        assert!(!p.complete);
        assert_eq!(
            (p.above_count, p.at_target_count, p.below_count),
            (Some(19), Some(19), Some(21))
        );
        assert_eq!(snap.benchmark.horizons[0].travel_usd, None);
    }
    #[test]
    fn target_path_switches_to_the_settlement_samples_in_the_final_minute() {
        let mut s = state();
        // Market closes at 1,000 s; ticks every second from 930 s to 980 s.
        for n in 0..=50 {
            let ts = 930_000 + n * 1000;
            let value = if ts < 960_000 { 63990. } else { 64010. };
            s.brti_frame(&brti(ts, value, 60), ts + 10);
        }
        let p = s.snapshot(980_010).benchmark.target_path;
        assert_eq!(p.basis, "final_minute");
        // [940 s, close): 41 samples so far, 20 below and 21 above.
        assert_eq!(
            (p.start_ms, p.end_ms, p.count),
            (Some(940_000), Some(980_000), 41)
        );
        assert!(!p.complete);
        assert_eq!((p.below_count, p.above_count), (Some(20), Some(21)));
        assert_eq!((p.crossings, p.last_cross_ms), (Some(1), Some(960_000)));
        // The same count as the settlement window shown with it.
        assert_eq!(s.snapshot(980_010).benchmark.settlement.unwrap().count, 41);
        // Before the final minute: the last 60 seconds.
        let p = s.snapshot(939_500).benchmark.target_path;
        assert_eq!(p.basis, "last_60s");
    }
    #[test]
    fn flat_target_path_and_absent_strike_have_no_range_coordinates() {
        let mut s = state();
        for n in 0..=60 {
            s.brti_frame(&brti(100000 + n * 1000, 64000., 60), 100010 + n * 1000);
        }
        let snap = s.snapshot(160010);
        assert_eq!(snap.benchmark.target_path.at_target_count, Some(60));
        assert_eq!(snap.benchmark.target_path.crossings, Some(0));
        assert_eq!(snap.benchmark.horizons[0].travel_usd, Some(0.));
        assert_eq!(snap.benchmark.horizons[0].range_position, None);
        assert_eq!(snap.benchmark.horizons[0].target_position, None);
        s.market.as_mut().unwrap().strike = None;
        assert!(!s.snapshot(160010).benchmark.target_path.complete);
        s.market.as_mut().unwrap().strike = Some(64000.);
        s.market.as_mut().unwrap().selection_state = "unavailable".into();
        assert!(!s.snapshot(160010).benchmark.target_path.complete);
    }
    #[test]
    fn executed_flow_reports_gross_signed_and_empty_ratio() {
        let mut s = state();
        assert_eq!(s.snapshot(100010).flow.imbalance, None);
        s.trade_frame(&trade("a", 1, 100001, "yes", "3.00"), 100002);
        s.trade_frame(&trade("b", 2, 100002, "no", "1.00"), 100003);
        let f = s.snapshot(100004).flow;
        assert_eq!(
            (f.gross_quantity, f.signed_quantity, f.imbalance),
            (4., 2., Some(0.5))
        );
    }
    #[test]
    fn horizons_require_every_source_second_and_use_literal_endpoints() {
        let mut s = state();
        for n in 0..=900 {
            s.brti_frame(
                &brti(100000 + n * 1000, 64000. + n as f64, 60),
                100010 + n * 1000,
            );
        }
        let snap = s.snapshot(1_000_010);
        let h = &snap.benchmark.horizons[2];
        assert!(h.complete);
        assert_eq!(h.count, 901);
        assert_eq!(h.change_usd, Some(900.));
        assert_eq!(h.low, Some(64000.));
        assert_eq!(h.high, Some(64900.));
        assert_eq!(h.below_high, Some(0.));
        assert_eq!(h.above_low, Some(900.));
        assert_eq!(h.travel_usd, Some(900.));
        assert_eq!(h.range_position, Some(1.));
        assert!(!s.snapshot(1_010_000).benchmark.horizons[0].complete);
        s.benchmark_history.remove(850);
        let gap = s.snapshot(1_000_010);
        assert!(!gap.benchmark.horizons[0].complete);
        assert!(gap.benchmark.horizons[0].change_usd.is_none());
    }
    fn brti5(ts: i64, v: &str, seq: u64) -> Value {
        json!({"type":"cfbenchmarks_value_5hz","sid":1,"seq":seq,"sending_ts_ms":ts+20,"msg":{"index_id":"BRTI","value_usd":v,"source_ts_ms":ts,"received_at":ts+15,"data":"{}"}})
    }
    #[test]
    fn five_hz_ticks_feed_series_and_one_hz_adds_only_its_averages() {
        let mut s = state();
        for (i, v) in [
            "64000.10000000",
            "64000.20000000",
            "64000.30000000",
            "64000.40000000",
            "64000.50000000",
            "64000.60000000",
        ]
        .iter()
        .enumerate()
        {
            s.brti_frame(
                &brti5(100_000 + i as i64 * 200, v, i as u64 + 1),
                100_050 + i as i64 * 200,
            );
        }
        assert_eq!(s.brti.len(), 6);
        assert_eq!(s.benchmark.value, Some(64000.6));
        assert_eq!(s.benchmark.channel.as_deref(), Some("5hz"));
        // Only the top-of-second ticks (100000, 101000) enter the one-second series.
        assert_eq!(
            s.benchmark_history
                .iter()
                .map(|p| p.ts_ms)
                .collect::<Vec<_>>(),
            vec![100_000, 101_000]
        );
        // The 1 Hz frame for 101000 duplicates the 5 Hz tick: it adds the trailing
        // average and is not a rejection or a second point.
        let mut one = brti(101_000, 64000.6, 60);
        one["msg"]["avg_60s_data"]["value"] = json!("63999.50000000");
        s.brti_frame(&one, 101_070);
        assert_eq!(s.brti.len(), 6);
        assert_eq!(s.diagnostics.rejected_messages, 0);
        assert_eq!(s.benchmark_history.back().unwrap().avg60, Some(63999.5));
        assert_eq!(s.brti.back().unwrap().avg60_e8, Some(6_399_950_000_000));
        assert_eq!(s.benchmark.trailing.as_ref().unwrap().count, 60);
        assert_eq!(s.benchmark.channel.as_deref(), Some("5hz"));
        // Without newer 5 Hz ticks, a 1 Hz frame supplies the value itself.
        s.brti_frame(&brti(102_000, 64001., 60), 102_070);
        assert_eq!(s.benchmark.value, Some(64001.));
        assert_eq!(s.benchmark.channel.as_deref(), Some("1hz"));
        assert_eq!(s.brti.len(), 7);
        assert_eq!(s.diagnostics.benchmark_values_5hz, 6);
        // The 5 Hz twin of a 1 Hz value that arrived first is a duplicate.
        s.brti_frame(&brti5(102_000, "64001.00000000", 8), 102_090);
        assert_eq!((s.brti.len(), s.diagnostics.rejected_messages), (7, 0));
        // A late 5 Hz tick older than the series is rejected, not reordered.
        s.brti_frame(&brti5(101_800, "1.00000000", 9), 102_100);
        assert_eq!(s.brti.len(), 7);
        assert_eq!(s.diagnostics.rejected_messages, 1);
    }
    #[test]
    fn horizons_and_deltas_stay_on_whole_seconds_between_5hz_ticks() {
        let mut s = state();
        for n in 0..=310 {
            let ts = 100_000 + n * 200;
            let v = format!("{}.00000000", 64000 + n / 5);
            s.brti_frame(&brti5(ts, &v, n as u64 + 1), ts + 30);
        }
        // The newest tick is at 162.000 s; check at a tick between seconds too.
        s.brti_frame(&brti5(162_200, "64062.50000000", 400), 162_230);
        let snap = s.snapshot(162_240);
        assert_eq!(snap.benchmark.value, Some(64062.5));
        let h = &snap.benchmark.horizons[0];
        assert!(h.complete);
        assert_eq!(
            (h.start_ms, h.end_ms, h.count),
            (Some(102_000), Some(162_000), 61)
        );
        assert_eq!(snap.benchmark.delta_10s, Some(10.));
        assert_eq!(snap.benchmark.delta_60s, Some(60.));
        assert!(snap.benchmark.target_path.complete);
    }
    #[test]
    fn windows_settle_on_start_inclusive_half_up() {
        // Per-second prints and the settlement value (BTC 2 dp, SOL 4 dp, DOGE 7 dp).
        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/settlement-windows.json"))
                .unwrap();
        let mut differs_from_close_inclusive = 0;
        for w in fixture["windows"].as_array().unwrap() {
            let close = w["close_ms"].as_i64().unwrap();
            let decimals = w["decimals"].as_u64().unwrap() as u32;
            let mut s = State::new();
            for p in w["prints"].as_array().unwrap() {
                s.brti.push(BrtiTick {
                    ts_ms: p[0].as_i64().unwrap(),
                    value_e8: fixed(&p[1], 8),
                    avg60_e8: None,
                });
            }
            let settled = s.settlement_window(close, decimals);
            assert!(settled.complete, "{}", w["ticker"]);
            assert_eq!(settled.count, 60);
            assert_eq!(
                settled.rounded,
                number(&w["expiration_value"]),
                "{}",
                w["ticker"]
            );
            // The (close − 60 s, close] window, which Kalshi's relay field uses.
            let shifted = s.settlement_window(close + 1000, decimals);
            if shifted.rounded != settled.rounded {
                differs_from_close_inclusive += 1;
            }
        }
        assert!(differs_from_close_inclusive > 0);
    }
    #[test]
    fn settlement_half_up_rounds_exact_ties_away_from_zero_and_counts_gaps() {
        let mut s = State::new();
        // 30 ticks of 100.00 and 30 of 100.01: the mean 100.005 is an exact tie.
        for n in 0..60 {
            let v = if n < 30 {
                10_000_000_000
            } else {
                10_001_000_000
            }; // 100.00 / 100.01
            s.brti.push(BrtiTick {
                ts_ms: 40_000 + n * 1000,
                value_e8: Some(v),
                avg60_e8: None,
            });
        }
        let w = s.settlement_window(100_000, 2);
        assert_eq!(w.mean, Some(100.005));
        assert_eq!(w.rounded, Some(100.01));
        let mut gap = State::new();
        for n in (0..60).filter(|n| *n != 7) {
            gap.brti.push(BrtiTick {
                ts_ms: 40_000 + n * 1000,
                value_e8: Some(10_000_000_000),
                avg60_e8: None,
            });
        }
        let w = gap.settlement_window(100_000, 2);
        assert_eq!((w.count, w.complete), (59, false));
    }
    fn ms(rfc: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(rfc)
            .unwrap()
            .timestamp_millis()
    }
    #[test]
    fn successor_ticker_uses_us_eastern_close_time_across_dst() {
        let t = |rfc| series_ticker("KXBTC15M", ms(rfc));
        assert_eq!(t("2026-11-18T23:15:00Z").1, "KXBTC15M-26NOV181815-15");
        assert_eq!(t("2026-11-17T04:00:00Z").0, "KXBTC15M-26NOV162300");
        assert_eq!(t("2026-10-09T11:45:00Z").1, "KXBTC15M-26OCT090745-45");
        assert_eq!(t("2026-11-01T05:45:00Z").1, "KXBTC15M-26NOV010145-45");
        assert_eq!(t("2026-11-01T06:15:00Z").1, "KXBTC15M-26NOV010115-15");
        assert_eq!(t("2026-03-08T06:45:00Z").1, "KXBTC15M-26MAR080145-45");
        assert_eq!(t("2026-03-08T07:00:00Z").1, "KXBTC15M-26MAR080300-00");
    }
    /// A state bound to the market closing at `close`, with one-second BRTI ticks
    /// covering [close − 60 s, close) at `value`.
    fn closing_state(close: i64, value_e8: i64) -> State {
        let mut s = State::new();
        let mut m = market("KXBTC15M-26NOV181800-00", close);
        m.event_ticker = "KXBTC15M-26NOV181800".into();
        s.bind_market(m, close - 120_000);
        for n in 0..60 {
            s.brti.push(BrtiTick {
                ts_ms: close - 60_000 + n * 1000,
                value_e8: Some(value_e8),
                avg60_e8: None,
            });
        }
        s
    }
    #[test]
    fn close_binds_computed_successor_with_computed_strike_until_confirmed() {
        let close = ms("2026-11-18T23:00:00Z");
        let mut s = closing_state(close, 6_217_527_000_000);
        assert!(!s.roll_over(close - 1));
        assert!(s.roll_over(close + 3));
        assert!(!s.roll_over(close + 4));
        let m = s.market.clone().unwrap();
        assert_eq!(m.ticker, "KXBTC15M-26NOV181815-15");
        assert_eq!(m.event_ticker, "KXBTC15M-26NOV181815");
        assert_eq!((m.open_ms, m.close_ms), (close, close + 900_000));
        assert_eq!(m.strike, Some(62175.27));
        assert_eq!(m.strike_source.as_deref(), Some("computed"));
        assert_eq!(m.identity_source.as_deref(), Some("computed"));
        assert!(s.current(close + 3));
        let p = s.previous.clone().unwrap();
        assert_eq!(
            (
                p.ticker.as_str(),
                p.computed_expiration_value,
                p.computed_count
            ),
            ("KXBTC15M-26NOV181800-00", Some(62175.27), Some(60))
        );
        // The line keeps its distance across the close.
        s.brti_frame(&brti5(close + 200, "62180.27000000", 1), close + 230);
        let snap = s.snapshot(close + 240);
        assert_eq!(
            snap.benchmark.difference_from_strike,
            Some(62180.27 - 62175.27)
        );
        let r = snap.rollover.unwrap();
        assert_eq!(
            (r.computed_strike, r.computed_count, r.bound_ms),
            (Some(62175.27), 60, close + 3)
        );
        // REST still serving the pre-open response (no strike, initialized) cannot undo it.
        let cached = parse_market(&json!({"ticker":"KXBTC15M-26NOV181815-15","event_ticker":"KXBTC15M-26NOV181815","status":"initialized","open_time":"2026-11-18T23:00:00Z","close_time":"2026-11-18T23:15:00Z","floor_strike":null})).unwrap();
        s.metadata_received(Some(cached), close + 1100);
        let m = s.market.clone().unwrap();
        assert_eq!(
            (m.strike, m.strike_source.as_deref(), m.status.as_str()),
            (Some(62175.27), Some("computed"), "active")
        );
        assert_eq!(s.market.as_ref().unwrap().strike_type, "greater_or_equal");
        assert!(s.current(close + 1100));
        // market_lifecycle_v2 metadata_updated confirms it (observed at close + 0.61 s).
        let book = json!({"type":"orderbook_snapshot","sid":7,"seq":1,"msg":{"market_ticker":"KXBTC15M-26NOV181815-15","yes_dollars_fp":[["0.4800","10.00"]],"no_dollars_fp":[["0.5000","10.00"]]}});
        assert!(s.market_frame(&book, "KXBTC15M-26NOV181815-15", close + 70));
        let event = json!({"type":"market_lifecycle_v2","sending_ts_ms":close+607,"msg":{"market_ticker":"KXBTC15M-26NOV181815-15","event_type":"metadata_updated","floor_strike":62175.27,"strike_type":"greater_or_equal"}});
        s.market_frame(&event, "KXBTC15M-26NOV181815-15", close + 610);
        let m = s.market.clone().unwrap();
        assert_eq!(
            (m.strike, m.strike_source.as_deref(), m.strike_confirmed_ms),
            (Some(62175.27), Some("confirmed"), Some(close + 610))
        );
        assert_eq!(m.computed_strike, Some(62175.27));
        let r = s.rollover.clone().unwrap();
        assert_eq!(
            (
                r.first_book_ms,
                r.strike_confirmed_ms,
                r.confirmed_by.as_deref()
            ),
            (Some(close + 70), Some(close + 610), Some("websocket"))
        );
        assert!(s.snapshot(close + 700).quotes.valid);
    }
    #[test]
    fn prelisted_successor_keeps_its_identity_and_rest_confirms_a_strike() {
        let close = ms("2026-11-18T23:00:00Z");
        let mut s = closing_state(close, 6_217_527_000_000);
        s.upcoming = parse_market(
            &json!({"ticker":"KXBTC15M-26NOV181815-15","event_ticker":"KXBTC15M-26NOV181815","title":"BTC price up in next 15 mins?","status":"initialized","open_time":"2026-11-18T23:00:00Z","close_time":"2026-11-18T23:15:00Z","custom_strike":null}),
        );
        assert!(s.roll_over(close));
        let m = s.market.clone().unwrap();
        assert_eq!(
            (
                m.identity_source.as_deref(),
                m.title.as_str(),
                m.status.as_str()
            ),
            (Some("rest"), "BTC price up in next 15 mins?", "active")
        );
        assert_eq!(s.rollover.as_ref().unwrap().identity_source, "rest");
        let confirmed = parse_market(&json!({"ticker":"KXBTC15M-26NOV181815-15","event_ticker":"KXBTC15M-26NOV181815","status":"active","open_time":"2026-11-18T23:00:00Z","close_time":"2026-11-18T23:15:00Z","floor_strike":62175.27,"custom_strike":{"round_digits":"2"}})).unwrap();
        s.metadata_received(Some(confirmed), close + 11_615);
        let m = s.market.clone().unwrap();
        assert_eq!(
            (m.strike_source.as_deref(), m.strike_confirmed_ms),
            (Some("confirmed"), Some(close + 11_615))
        );
        assert_eq!(
            s.rollover.as_ref().unwrap().confirmed_by.as_deref(),
            Some("rest")
        );
    }
    #[test]
    fn late_posted_strike_fixture_keeps_computed_strike_until_kalshi_posts() {
        // 2026-10-09 17:15 UTC: Kalshi left the strike TBD and posted it at 17:45.
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/late-strike.json"
        ))
        .unwrap();
        let open = fixture["open_ms"].as_i64().unwrap();
        let btc = fixture["indices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["index_id"] == "BRTI")
            .unwrap();
        let mut s = State::new();
        let mut m = market("KXBTC15M-26OCT091315-15", open);
        m.event_ticker = "KXBTC15M-26OCT091315".into();
        s.bind_market(m, open - 120_000);
        for p in btc["prints"].as_array().unwrap() {
            s.brti.push(BrtiTick {
                ts_ms: p[0].as_i64().unwrap(),
                value_e8: fixed(&p[1], 8),
                avg60_e8: None,
            });
        }
        assert!(s.roll_over(open + 2));
        let posted = number(&btc["kalshi_strike"]);
        let m = s.market.clone().unwrap();
        assert_eq!(m.ticker, "KXBTC15M-26OCT091330-30");
        assert_eq!(
            (m.strike, m.strike_source.as_deref()),
            (posted, Some("computed"))
        );
        // Thirty minutes of REST answers without a strike leave the computed one.
        let tbd = |status: &str| {
            parse_market(&json!({"ticker":"KXBTC15M-26OCT091330-30","event_ticker":"KXBTC15M-26OCT091330","status":status,"open_time":"2026-10-09T17:15:00Z","close_time":"2026-10-09T17:30:00Z","floor_strike":null})).unwrap()
        };
        for t in [5_000, 60_000, 300_000, 840_000] {
            s.metadata_received(Some(tbd("active")), open + t);
            assert_eq!(s.market.as_ref().unwrap().strike, posted);
            assert_eq!(
                s.market.as_ref().unwrap().strike_source.as_deref(),
                Some("computed")
            );
        }
        let mut late = tbd("active");
        late.strike = posted;
        late.strike_source = Some("confirmed".into());
        s.metadata_received(Some(late), open + 850_000);
        assert_eq!(
            s.market.as_ref().unwrap().strike_source.as_deref(),
            Some("confirmed")
        );
        assert_eq!(s.rollover.as_ref().unwrap().confirmed_strike, posted);
    }
    #[test]
    fn incomplete_final_minute_rolls_without_strike_and_absent_successor_does_not_roll() {
        let close = ms("2026-11-18T23:00:00Z");
        let mut s = closing_state(close, 6_217_527_000_000);
        s.brti = Ring::new(16);
        assert!(s.roll_over(close));
        let m = s.market.clone().unwrap();
        assert_eq!((m.strike, m.strike_source.clone()), (None, None));
        assert_eq!(m.computed_strike_count, Some(0));
        let mut absent = closing_state(close, 6_217_527_000_000);
        absent.successor_absent = Some("KXBTC15M-26NOV181815-15".into());
        assert!(!absent.roll_over(close));
        // More than a full window late: discovery decides, not the schedule.
        let mut late = closing_state(close, 6_217_527_000_000);
        assert!(!late.roll_over(close + 900_000));
    }
    #[test]
    fn history_identity_and_current_target_coordinates_survive_rollover() {
        let mut s = state();
        s.brti_frame(&brti(100000, 64005., 1), 100010);
        let mut next = market("KXBTC15M-NEXT", 1_100_000);
        next.strike = Some(64003.);
        s.bind_market(next, 200000);
        let snap = s.snapshot(200001);
        assert_eq!(snap.history.benchmark[0].distance_from_strike, Some(2.));
        assert_eq!(
            snap.history.quotes.last().unwrap().market_ticker,
            "KXBTC15M-NEXT"
        );
        assert_eq!(snap.benchmark.state, "stale");
        assert_eq!(snap.benchmark.value, Some(64005.));
    }
}
