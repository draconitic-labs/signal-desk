//! State shared by the round-2 public feeds (BRTI constituents, Binance,
//! derivatives, implied volatility, live macro), their connection health, and
//! the once-a-second publication of the slower sections. Its lock is separate
//! from the engine state; the two are never held together.
use crate::{
    Engine, Snapshot, Source, derivs, macro_live, now_ms,
    series::{Ring, Venue},
    venues,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Notify;

pub(crate) const LIQUIDATION_SERIES_LIMIT: usize = 100_000;
/// 24 h of one-second premium samples.
pub(crate) const PREMIUM_SERIES_LIMIT: usize = 24 * 3600 + 1024;
const DAY_MS: i64 = 24 * 3600 * 1000;

/// Connection health of one socket, shown as a row of `sources`.
#[derive(Clone, Debug)]
pub(crate) struct Health {
    pub label: &'static str,
    pub time_semantics: &'static str,
    pub state: &'static str,
    pub connects: u64,
    pub reconnects: u64,
    pub messages: u64,
    pub accepted: u64,
    pub bytes: u64,
    pub first_accepted_ms: Option<i64>,
    pub last_message_ms: Option<i64>,
    pub last_accepted_ms: Option<i64>,
    pub last_source_ms: Option<i64>,
    pub connected_since_ms: Option<i64>,
    pub last_error: Option<String>,
    pub last_error_ms: Option<i64>,
    /// "live" turns "stale" when nothing useful arrived for this long.
    pub stale_ms: i64,
}

/// Best bid/ask of one book.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Quote {
    pub bid: f64,
    pub ask: f64,
    pub source_ms: Option<i64>,
    pub received_ms: i64,
}
impl Quote {
    pub(crate) fn new(
        bid: f64,
        ask: f64,
        source_ms: Option<i64>,
        received_ms: i64,
    ) -> Option<Self> {
        (bid.is_finite() && ask.is_finite() && bid > 0. && ask >= bid).then_some(Self {
            bid,
            ask,
            source_ms,
            received_ms,
        })
    }
    pub(crate) fn mid(&self) -> f64 {
        (self.bid + self.ask) / 2.
    }
    pub(crate) fn spread_bp(&self) -> f64 {
        (self.ask - self.bid) / self.mid() * 10_000.
    }
}

/// Taker trades of one venue over a rolling window, in event time.
#[derive(Default)]
pub(crate) struct TakerTape {
    trades: VecDeque<(i64, f64, bool)>,
    /// Receipt time of the first trade on the current connection.
    since: Option<i64>,
}
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct TakerFlow {
    pub window_seconds: u32,
    pub observed_seconds: f64,
    pub complete: bool,
    pub buy_btc: Option<f64>,
    pub sell_btc: Option<f64>,
    pub net_btc: Option<f64>,
    pub buy_count: usize,
    pub sell_count: usize,
}
pub(crate) const FLOW_WINDOW_MS: i64 = 30_000;
impl TakerTape {
    pub(crate) fn push(&mut self, ts: i64, qty: f64, taker_buy: bool, received: i64) {
        if !(qty.is_finite() && qty > 0.) {
            return;
        }
        self.since.get_or_insert(received);
        self.trades.push_back((ts, qty, taker_buy));
        while self
            .trades
            .front()
            .is_some_and(|t| t.0 < received - 2 * FLOW_WINDOW_MS)
        {
            self.trades.pop_front();
        }
    }
    pub(crate) fn reset(&mut self) {
        self.trades.clear();
        self.since = None;
    }
    /// Window (now − 30 s, now]; sums are absent while the stream is not live.
    pub(crate) fn view(&self, now: i64, live: bool) -> TakerFlow {
        let observed = self
            .since
            .filter(|_| live)
            .map_or(0., |t| ((now - t).max(0) as f64 / 1000.).min(30.));
        let mut f = TakerFlow {
            window_seconds: 30,
            observed_seconds: observed,
            complete: live && observed >= 30.,
            ..TakerFlow::default()
        };
        if !live {
            return f;
        }
        let (mut buy, mut sell) = (0., 0.);
        for (ts, q, b) in &self.trades {
            if *ts > now - FLOW_WINDOW_MS && *ts <= now {
                if *b {
                    buy += q;
                    f.buy_count += 1;
                } else {
                    sell += q;
                    f.sell_count += 1;
                }
            }
        }
        f.buy_btc = Some(buy);
        f.sell_btc = Some(sell);
        f.net_btc = Some(buy - sell);
        f
    }
}

/// Perpetual swap state of one venue (fields arrive on different messages).
#[derive(Clone, Debug, Default)]
pub(crate) struct Perp {
    pub instrument: &'static str,
    pub mark: Option<f64>,
    pub index: Option<f64>,
    /// Funding rate as a fraction per `interval_h`.
    pub funding_rate: Option<f64>,
    pub interval_h: Option<f64>,
    pub next_funding_ms: Option<i64>,
    /// Kraken Futures and Crypto.com publish a predicted or estimated next rate.
    pub predicted_rate: Option<f64>,
    pub oi_btc: Option<f64>,
    pub oi_usd: Option<f64>,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
    pub funding_source_ms: Option<i64>,
    pub funding_received_ms: Option<i64>,
    pub oi_source_ms: Option<i64>,
    pub oi_received_ms: Option<i64>,
}

/// One forced liquidation. `long` is the side of the position that was closed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LiqRec {
    pub ts_ms: i64,
    pub venue: &'static str,
    pub long: bool,
    pub qty_btc: f64,
    pub price: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PremiumSample {
    pub ts_ms: i64,
    pub bp: Option<f64>,
    pub coinbase_mid: Option<f64>,
    pub binance_usd: Option<f64>,
    pub usdt_usd: Option<f64>,
}

/// One point of a 1 Hz history; `candle` marks a value read from a
/// Hyperliquid 1-minute candle close at start-up instead of a live mark.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HistPoint {
    pub ts: i64,
    pub v: f64,
    pub candle: bool,
}

/// A value `ago_ms` before the newest point: the last point at or before that
/// time, accepted only within `slack_ms` of it.
pub(crate) fn value_ago(
    h: &VecDeque<HistPoint>,
    now: i64,
    ago_ms: i64,
    slack_ms: i64,
) -> Option<HistPoint> {
    let target = now - ago_ms;
    h.iter()
        .rev()
        .find(|p| p.ts <= target)
        .filter(|p| p.ts >= target - slack_ms)
        .copied()
}

#[derive(Clone, Debug, Default)]
pub(crate) struct OptionInstrument {
    pub name: String,
    pub expiry_ms: i64,
    pub strike: f64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AtmState {
    pub instrument: String,
    pub expiry_ms: i64,
    pub strike: f64,
    pub mark_iv: Option<f64>,
    pub bid_iv: Option<f64>,
    pub ask_iv: Option<f64>,
    pub underlying_price: Option<f64>,
    pub index_price: Option<f64>,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
}

/// Hyperliquid asset context (activeAssetCtx).
#[derive(Clone, Debug, Default)]
pub(crate) struct HlCtx {
    pub mark: Option<f64>,
    pub oracle: Option<f64>,
    pub prev_day_px: Option<f64>,
    pub day_ntl_vlm: Option<f64>,
    pub received_ms: Option<i64>,
}

/// Sections recomputed once a second by the publisher.
#[derive(Clone, Debug, Default)]
pub(crate) struct Published {
    pub binance: derivs::BinanceView,
    pub derivatives: derivs::Derivatives,
    pub implied_vol: derivs::ImpliedVol,
    pub macro_: macro_live::MacroView,
}

pub(crate) struct HubState {
    /// Counts publications, so `get_delta` rebuilds the published sections
    /// only after a new one.
    pub publications: u64,
    pub health: BTreeMap<&'static str, Health>,
    pub quotes: BTreeMap<&'static str, Quote>,
    pub binance_spot_flow: TakerTape,
    pub binance_perp_flow: TakerTape,
    pub perps: BTreeMap<&'static str, Perp>,
    pub oi_history: BTreeMap<&'static str, VecDeque<HistPoint>>,
    pub liquidations: Ring<LiqRec>,
    liq_seen: HashSet<(&'static str, i64, u64, u64)>,
    liq_order: VecDeque<(&'static str, i64, u64, u64)>,
    pub dvol: Option<(f64, Option<i64>, i64)>,
    pub deribit_index: Option<(f64, i64)>,
    pub atm: Option<AtmState>,
    pub option_chain: Vec<OptionInstrument>,
    /// OKX swap contract value: instId → (ctVal, inverse). From the public instruments list.
    pub okx_contracts: HashMap<String, (f64, bool)>,
    pub okx_unknown_contract_rows: u64,
    pub hl_macro: BTreeMap<&'static str, HlCtx>,
    pub macro_history: BTreeMap<&'static str, VecDeque<HistPoint>>,
    pub premium: Ring<PremiumSample>,
    pub published: Published,
}

impl HubState {
    pub(crate) fn new() -> Self {
        let mut health = BTreeMap::new();
        for (id, label, semantics, stale_ms) in FEEDS {
            health.insert(
                *id,
                Health {
                    label,
                    time_semantics: semantics,
                    state: "connecting",
                    connects: 0,
                    reconnects: 0,
                    messages: 0,
                    accepted: 0,
                    bytes: 0,
                    first_accepted_ms: None,
                    last_message_ms: None,
                    last_accepted_ms: None,
                    last_source_ms: None,
                    connected_since_ms: None,
                    last_error: None,
                    last_error_ms: None,
                    stale_ms: *stale_ms,
                },
            );
        }
        Self {
            health,
            quotes: BTreeMap::new(),
            binance_spot_flow: TakerTape::default(),
            binance_perp_flow: TakerTape::default(),
            perps: BTreeMap::new(),
            oi_history: BTreeMap::new(),
            liquidations: Ring::new(LIQUIDATION_SERIES_LIMIT),
            liq_seen: HashSet::new(),
            liq_order: VecDeque::new(),
            dvol: None,
            deribit_index: None,
            atm: None,
            option_chain: Vec::new(),
            okx_contracts: HashMap::new(),
            okx_unknown_contract_rows: 0,
            hl_macro: BTreeMap::new(),
            macro_history: BTreeMap::new(),
            premium: Ring::new(PREMIUM_SERIES_LIMIT),
            published: Published::default(),
            publications: 0,
        }
    }
    pub(crate) fn health_mut(&mut self, id: &'static str) -> &mut Health {
        self.health.get_mut(id).expect("fixed feed id")
    }
    /// The socket delivered data recently enough to trust its last values.
    pub(crate) fn feed_live(&self, id: &str, now: i64) -> bool {
        self.health.get(id).is_some_and(|h| {
            h.state == "live" && h.last_accepted_ms.is_some_and(|t| now - t <= h.stale_ms)
        })
    }
    /// A quote whose socket is live and whose book was received within `max_age_ms`.
    pub(crate) fn live_quote(
        &self,
        feed: &str,
        key: &str,
        now: i64,
        max_age_ms: i64,
    ) -> Option<Quote> {
        self.quotes
            .get(key)
            .filter(|q| self.feed_live(feed, now) && now - q.received_ms <= max_age_ms)
            .copied()
    }
    pub(crate) fn perp_mut(&mut self, venue: &'static str, instrument: &'static str) -> &mut Perp {
        let p = self.perps.entry(venue).or_default();
        p.instrument = instrument;
        p
    }
    /// Adds a liquidation unless it repeats one already held (venues replay
    /// recent events on reconnect) or lies outside [now − 60 s, now + 5 s].
    pub(crate) fn push_liquidation(&mut self, r: LiqRec, now: i64) -> bool {
        if !(r.qty_btc.is_finite() && r.qty_btc > 0. && r.price.is_finite() && r.price > 0.)
            || r.ts_ms < now - 60_000
            || r.ts_ms > now + 5_000
        {
            return false;
        }
        let key = (r.venue, r.ts_ms, r.qty_btc.to_bits(), r.price.to_bits());
        if !self.liq_seen.insert(key) {
            return false;
        }
        self.liq_order.push_back(key);
        while self.liq_order.len() > 5000 {
            if let Some(k) = self.liq_order.pop_front() {
                self.liq_seen.remove(&k);
            }
        }
        self.liquidations.push(r);
        true
    }
    fn health_source(&self, id: &'static str, h: &Health, now: i64) -> Source {
        let state = if h.state == "live" && h.last_accepted_ms.is_none_or(|t| now - t > h.stale_ms)
        {
            "stale"
        } else {
            h.state
        };
        Source {
            id: id.into(),
            label: h.label.into(),
            state: state.into(),
            source_ms: h.last_source_ms,
            received_ms: h.last_accepted_ms,
            reconnects: h.reconnects,
            gaps: 0,
            bid: None,
            ask: None,
            difference_from_brti: None,
            time_semantics: h.time_semantics.into(),
            comparison_state: "unavailable".into(),
            last_error: h.last_error.clone(),
        }
    }
}

/// Every socket of this module: id, label, time semantics, staleness limit (ms).
pub(crate) const FEEDS: &[(&str, &str, &str, i64)] = &[
    (
        "gemini",
        "Gemini BTC/USD bookTicker",
        "event time E (ns) of the top-of-book change",
        10_000,
    ),
    (
        "lmax",
        "LMAX Digital btc-usd order book",
        "book time, truncated to the whole second; 1 update per second",
        10_000,
    ),
    (
        "bullish",
        "Bullish BTCUSD level 1",
        "book timestamp (ms)",
        10_000,
    ),
    (
        "cryptocom",
        "Crypto.com BTC_USD ticker",
        "ticker time t (ms)",
        10_000,
    ),
    (
        "binance_spot",
        "Binance BTCUSDT bookTicker + aggTrade",
        "bookTicker has no time; aggTrade trade time T",
        10_000,
    ),
    (
        "binance_futures",
        "Binance USD-M BTCUSDT markPrice, forceOrder, aggTrade",
        "event time E (ms)",
        10_000,
    ),
    (
        "kraken_fx",
        "Kraken USDT/USD, fiat FX, PAXG/USD tickers",
        "ticker timestamp; updates on each best bid/ask change",
        10_000,
    ),
    (
        "bybit",
        "Bybit BTCUSDT tickers + allLiquidation",
        "message ts (ms)",
        10_000,
    ),
    (
        "okx",
        "OKX BTC-USDT-SWAP funding, open interest, mark; SWAP liquidations",
        "data ts (ms)",
        10_000,
    ),
    (
        "hyperliquid",
        "Hyperliquid BTC activeAssetCtx",
        "no source time; receipt time",
        10_000,
    ),
    (
        "hyperliquid_xyz",
        "Hyperliquid xyz perpetuals SP500, XYZ100, GOLD",
        "no source time; receipt time",
        10_000,
    ),
    (
        "kraken_futures",
        "Kraken Futures PF_XBTUSD ticker + trades",
        "message time (ms)",
        10_000,
    ),
    (
        "cryptocom_perp",
        "Crypto.com BTCUSD-PERP ticker, funding, mark",
        "data time t (ms)",
        10_000,
    ),
    (
        "deribit_iv",
        "Deribit DVOL, BTC index, nearest-expiry ATM option",
        "data timestamp (ms)",
        10_000,
    ),
];

#[derive(Clone)]
pub(crate) struct Hub {
    inner: Arc<Mutex<HubState>>,
    stop: Arc<AtomicBool>,
    pub(crate) wake: Arc<Notify>,
}
impl Hub {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HubState::new())),
            stop: Arc::new(AtomicBool::new(false)),
            wake: Arc::new(Notify::new()),
        }
    }
    pub(crate) fn with<T>(&self, f: impl FnOnce(&mut HubState) -> T) -> T {
        f(&mut self.inner.lock().unwrap_or_else(|p| p.into_inner()))
    }
    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
    pub(crate) fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake.notify_waiters();
    }
    pub(crate) async fn pause(&self, millis: u64) {
        // Registered before the flag is read, so a shutdown in between still wakes it.
        let notified = self.wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.stopped() {
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_millis(millis)) => {},
            _ = notified => {},
        }
    }

    /// Best bid/ask of the four constituents this module streams, for the
    /// one-second `venues` series; absent when older than 10 s or not live.
    pub(crate) fn venue_quotes(&self, now: i64) -> Vec<(Venue, Option<f64>, Option<f64>)> {
        self.with(|h| {
            venues::STREAMED
                .iter()
                .map(|(venue, feed)| {
                    let q = h.live_quote(feed, feed, now, 10_000);
                    (*venue, q.map(|q| q.bid), q.map(|q| q.ask))
                })
                .collect()
        })
    }
    /// Fills the round-2 sections of a snapshot and appends one `sources` row
    /// per socket. Runs after the engine and context parts are in place.
    pub(crate) fn attach(&self, snap: &mut Snapshot, now: i64) {
        let h = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        snap.feeds.binance = h.published.binance.clone();
        snap.feeds.derivatives = h.published.derivatives.clone();
        snap.feeds.implied_vol = h.published.implied_vol.clone();
        snap.feeds.macro_ = h.published.macro_.clone();
        snap.feeds.constituents = venues::constituents(&h, snap, now);
        let brti = (snap.benchmark.state == "live")
            .then_some(snap.benchmark.value)
            .flatten();
        for (id, health) in &h.health {
            let mut row = h.health_source(id, health, now);
            if let Some((_, feed)) = venues::STREAMED.iter().find(|(_, f)| f == id) {
                if let Some(q) = h.quotes.get(feed) {
                    row.bid = Some(q.bid);
                    row.ask = Some(q.ask);
                }
                let fresh = h.live_quote(feed, feed, now, 10_000);
                row.comparison_state = if fresh.is_some() && brti.is_some() {
                    "available"
                } else {
                    "stale"
                }
                .into();
                row.difference_from_brti = fresh.zip(brti).map(|(q, b)| q.mid() - b);
            }
            snap.sources.push(row);
        }
    }
    /// Per-socket counters for the measurement binary.
    pub fn feed_stats(&self, now: i64) -> Vec<FeedStat> {
        self.with(|h| {
            h.health
                .iter()
                .map(|(id, s)| FeedStat {
                    id,
                    state: h.health_source(id, s, now).state,
                    connects: s.connects,
                    reconnects: s.reconnects,
                    messages: s.messages,
                    accepted: s.accepted,
                    bytes: s.bytes,
                    first_accepted_ms: s.first_accepted_ms,
                    last_accepted_ms: s.last_accepted_ms,
                    last_source_ms: s.last_source_ms,
                    last_error: s.last_error.clone(),
                    last_error_ms: s.last_error_ms,
                })
                .collect()
        })
    }
}
impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct FeedStat {
    pub id: &'static str,
    pub state: String,
    pub connects: u64,
    pub reconnects: u64,
    pub messages: u64,
    pub accepted: u64,
    pub bytes: u64,
    pub first_accepted_ms: Option<i64>,
    pub last_accepted_ms: Option<i64>,
    pub last_source_ms: Option<i64>,
    pub last_error: Option<String>,
    pub last_error_ms: Option<i64>,
}

/// The round-2 sections as they appear in `get_snapshot` (top-level keys) and
/// in `get_delta` (one section each).
#[derive(Clone, Debug, Serialize, Default)]
pub struct FeedsView {
    pub constituents: venues::Constituents,
    pub binance: derivs::BinanceView,
    pub derivatives: derivs::Derivatives,
    pub implied_vol: derivs::ImpliedVol,
    #[serde(rename = "macro")]
    pub macro_: macro_live::MacroView,
}

/// Deribit BTC-PERPETUAL as the context feed holds it (ticker.BTC-PERPETUAL.100ms).
pub(crate) struct DeribitPerp {
    /// Fraction per 8 h.
    pub funding_8h: Option<f64>,
    /// USD, documented by Deribit as 8 hours delayed.
    pub oi_usd: Option<f64>,
    pub mark: Option<f64>,
    pub index: Option<f64>,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
}
/// Inputs from the engine and the context feeds for one publication.
pub(crate) struct EngineInputs {
    pub coinbase: Option<Quote>,
    pub deribit_perp: Option<DeribitPerp>,
}

impl HubState {
    /// Once a second: premium sample, histories, and the slower sections.
    pub(crate) fn publish(&mut self, now: i64, inputs: &EngineInputs) {
        let binance = derivs::binance_view(self, now, inputs.coinbase);
        self.premium.push(PremiumSample {
            ts_ms: now,
            bp: binance.coinbase_premium_bp,
            coinbase_mid: binance.coinbase_mid,
            binance_usd: binance.spot_mid_usd,
            usdt_usd: binance.usdt_usd.mid,
        });
        self.premium.prune_front(|p| p.ts_ms < now - DAY_MS);
        self.liquidations.prune_front(|l| l.ts_ms < now - DAY_MS);
        derivs::sample_open_interest(self, now);
        macro_live::sample_history(self, now);
        self.publications += 1;
        self.published = Published {
            derivatives: derivs::derivatives_view(self, now, inputs),
            implied_vol: derivs::implied_vol_view(self, now),
            macro_: macro_live::macro_view(self, now),
            binance,
        };
    }
}

async fn publisher(engine: Engine) {
    while !engine.hub.stopped() {
        let now = now_ms();
        let coinbase = engine.with_state(|s| {
            let live = s.source_is_live("coinbase", now, 10_000);
            s.sources
                .iter()
                .find(|x| x.id == "coinbase")
                .filter(|_| live)
                .and_then(|x| Quote::new(x.bid?, x.ask?, x.source_ms, x.received_ms?))
        });
        let deribit_perp = {
            let c = engine
                .context
                .inner
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let d = &c.derivative;
            let fresh = crate::context::freshness(&d.state, d.received_ms, now) == "live";
            fresh.then(|| DeribitPerp {
                funding_8h: d.funding_8h_pct.map(|p| p / 100.),
                oi_usd: d.open_interest_usd,
                mark: d.mark_price,
                index: d.index_price,
                source_ms: d.source_ms,
                received_ms: d.received_ms,
            })
        };
        engine.hub.with(|h| {
            h.publish(
                now,
                &EngineInputs {
                    coinbase,
                    deribit_perp,
                },
            )
        });
        engine.hub.pause(1000).await;
    }
}

pub(crate) async fn run(engine: Engine) {
    let hub = engine.hub.clone();
    tokio::join!(
        Box::pin(venues::run(hub.clone())),
        Box::pin(derivs::run(hub.clone())),
        Box::pin(macro_live::run(hub)),
        Box::pin(publisher(engine)),
    );
}

pub(crate) fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    Some(if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.
    })
}

/// A number from a JSON number or numeric string.
pub(crate) fn num(v: &serde_json::Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.trim().parse().ok())
        .filter(|n: &f64| n.is_finite())
}
/// An integer from a JSON number or numeric string.
pub(crate) fn int(v: &serde_json::Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
}

/// Recorded venue messages in `tests/fixtures/feeds/` (captured live on 2026-11-19).
#[cfg(test)]
pub(crate) mod tests_support {
    use serde_json::Value;
    /// A fixture holding one message.
    pub(crate) fn fixture(name: &str) -> Value {
        let mut v = fixtures(name);
        if let Some(raw) = v.get("raw").and_then(Value::as_str) {
            v = serde_json::from_str(raw).expect("raw message is JSON");
        }
        v
    }
    /// A fixture file as stored.
    pub(crate) fn fixtures(name: &str) -> Value {
        let path = format!(
            "{}/tests/fixtures/feeds/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn median_odd_even_and_history_lookup() {
        assert_eq!(median(&mut []), None);
        assert_eq!(median(&mut [3., 1., 2.]), Some(2.));
        assert_eq!(median(&mut [4., 1., 2., 3.]), Some(2.5));
        let h: VecDeque<HistPoint> = (0..100)
            .map(|i| HistPoint {
                ts: i * 1000,
                v: i as f64,
                candle: false,
            })
            .collect();
        // 15 s before the newest point (99 s): the point at 84 s.
        assert_eq!(value_ago(&h, 99_000, 15_000, 5_000).map(|p| p.v), Some(84.));
        // Older than the history: absent.
        assert_eq!(value_ago(&h, 99_000, 200_000, 5_000), None);
    }
    #[test]
    fn taker_tape_window_coverage_and_reset() {
        let mut t = TakerTape::default();
        let start = 1_800_000_000_000;
        t.push(start, 1.0, true, start);
        t.push(start + 10_000, 0.5, false, start + 10_000);
        let f = t.view(start + 20_000, true);
        assert_eq!(
            (f.buy_btc, f.sell_btc, f.net_btc),
            (Some(1.0), Some(0.5), Some(0.5))
        );
        assert!(!f.complete && (f.observed_seconds - 20.).abs() < 1e-9);
        let f = t.view(start + 31_000, true);
        assert!(f.complete);
        assert_eq!((f.buy_btc, f.sell_btc), (Some(0.), Some(0.5)));
        assert_eq!(t.view(start + 31_000, false).buy_btc, None);
        t.reset();
        assert_eq!(t.view(start + 31_000, true).observed_seconds, 0.);
    }
    #[test]
    fn liquidations_dedupe_and_reject_replays() {
        let mut h = HubState::new();
        let now = 1_800_000_000_000;
        let r = LiqRec {
            ts_ms: now - 1000,
            venue: "bybit",
            long: true,
            qty_btc: 0.5,
            price: 62000.,
        };
        assert!(h.push_liquidation(r.clone(), now));
        assert!(!h.push_liquidation(r.clone(), now));
        let old = LiqRec {
            ts_ms: now - 120_000,
            ..r
        };
        assert!(!h.push_liquidation(old, now));
        assert_eq!(h.liquidations.last_seq(), 1);
    }
}
