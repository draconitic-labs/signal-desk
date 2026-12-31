//! Public venue context. All transforms retain their venue and completed-grid identity.
use serde::Serialize;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Candle {
    pub interval_seconds: u32,
    pub start_ms: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub vwap: Option<f64>,
    pub volume_btc: f64,
    pub trades: u64,
    pub complete: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct ContextSource {
    pub id: String,
    pub label: String,
    pub state: String,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct ContextHorizon {
    pub seconds: u32,
    pub grid_seconds: u32,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub count: usize,
    pub complete: bool,
    pub change_usd: Option<f64>,
    pub change_pct: Option<f64>,
    pub low: Option<f64>,
    pub high: Option<f64>,
    pub below_high: Option<f64>,
    pub above_low: Option<f64>,
    pub volume_btc: Option<f64>,
    pub vwap: Option<f64>,
    pub realized_vol_pct: Option<f64>,
    pub efficiency: Option<f64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Deviation {
    pub window_seconds: u32,
    pub grid_seconds: u32,
    pub count: usize,
    pub mean: Option<f64>,
    pub standard_deviation: Option<f64>,
    pub z_score: Option<f64>,
    pub end_ms: Option<i64>,
    pub complete: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct ContextQuote {
    pub id: String,
    pub label: String,
    pub state: String,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
    pub bid: Option<f64>,
    pub ask: Option<f64>,
}
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct SpotFlow {
    pub source: String,
    pub window_seconds: u32,
    pub observed_seconds: f64,
    pub complete: bool,
    pub gross_btc: Option<f64>,
    pub signed_btc: Option<f64>,
    pub imbalance: Option<f64>,
    pub buy_btc: Option<f64>,
    pub sell_btc: Option<f64>,
    pub trade_count: usize,
    pub vwap: Option<f64>,
    pub received_ms: Option<i64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Derivative {
    pub source: String,
    pub instrument: String,
    pub state: String,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
    pub mark_price: Option<f64>,
    pub index_price: Option<f64>,
    pub basis_bps: Option<f64>,
    pub funding_8h_pct: Option<f64>,
    pub open_interest_usd: Option<f64>,
    pub open_interest_delay_hours: u32,
}
#[derive(Clone, Debug, Serialize)]
pub struct ContextSnapshot {
    pub candles: Vec<Candle>,
    pub candle_source: ContextSource,
    pub horizons: Vec<ContextHorizon>,
    pub deviation: Deviation,
    pub bitstamp: ContextQuote,
    pub spot_flow: SpotFlow,
    pub derivative: Derivative,
}
#[derive(Clone)]
pub struct ContextEngine {
    pub(crate) inner: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
}
pub(crate) struct Trade {
    pub id: u64,
    pub ts: i64,
    pub price: f64,
    pub qty: f64,
    pub buy: bool,
}
pub(crate) struct State {
    pub bars: BTreeMap<(u32, i64), Candle>,
    pub grid_received: BTreeMap<u32, i64>,
    pub candle_source: ContextSource,
    pub bitstamp: ContextQuote,
    pub derivative: Derivative,
    pub trades: VecDeque<Trade>,
    pub flow_since: Option<i64>,
    pub flow_received: Option<i64>,
    pub flow_source: Option<i64>,
    pub flow_connected: bool,
    /// Candle revision counter and the bar keys changed at each revision.
    pub revision: u64,
    pub changes: VecDeque<(u64, (u32, i64))>,
    /// Counts changes to completed bars; horizons depend only on those.
    pub complete_rev: u64,
    /// Horizons and deviation for (complete_rev, minute of `now`).
    pub horizon_cache: Option<((u64, i64), Vec<ContextHorizon>, Deviation)>,
}
const CHANGE_LOG_LIMIT: usize = 20_000;
impl State {
    /// Records a changed bar key; a 5-minute bar also touches its 15-minute
    /// aggregate and the one before it (which can end incomplete).
    pub(crate) fn changed(&mut self, key: (u32, i64)) {
        self.revision += 1;
        let rev = self.revision;
        let mut push = |k| {
            self.changes.push_back((rev, k));
        };
        push(key);
        if key.0 == 300 {
            let group = key.1.div_euclid(900_000) * 900_000;
            push((900, group));
            push((900, group - 900_000));
        }
        while self.changes.len() > CHANGE_LOG_LIMIT {
            self.changes.pop_front();
        }
    }
}
fn source(id: &str, label: &str) -> ContextSource {
    ContextSource {
        id: id.into(),
        label: label.into(),
        state: "connecting".into(),
        source_ms: None,
        received_ms: None,
    }
}
pub(crate) fn freshness(state: &str, received: Option<i64>, now: i64) -> String {
    if state == "live" && received.is_some_and(|t| now - t > 15_000 || t > now + 2_000) {
        "stale".into()
    } else {
        state.into()
    }
}
impl Default for ContextSnapshot {
    /// The snapshot of an engine with no data (built once).
    fn default() -> Self {
        static EMPTY: std::sync::OnceLock<ContextSnapshot> = std::sync::OnceLock::new();
        EMPTY
            .get_or_init(|| ContextEngine::new().snapshot(0))
            .clone()
    }
}
impl Default for ContextEngine {
    fn default() -> Self {
        Self::new()
    }
}
impl ContextEngine {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(State {
                bars: BTreeMap::new(),
                grid_received: BTreeMap::new(),
                candle_source: source("kraken_ohlc", "Kraken BTC/USD"),
                bitstamp: ContextQuote {
                    id: "bitstamp".into(),
                    label: "Bitstamp BTC/USD".into(),
                    state: "connecting".into(),
                    source_ms: None,
                    received_ms: None,
                    bid: None,
                    ask: None,
                },
                derivative: Derivative {
                    source: "Deribit".into(),
                    instrument: "BTC-PERPETUAL".into(),
                    state: "connecting".into(),
                    source_ms: None,
                    received_ms: None,
                    mark_price: None,
                    index_price: None,
                    basis_bps: None,
                    funding_8h_pct: None,
                    open_interest_usd: None,
                    open_interest_delay_hours: 8,
                },
                trades: VecDeque::new(),
                flow_since: None,
                flow_received: None,
                flow_source: None,
                flow_connected: false,
                revision: 0,
                changes: VecDeque::new(),
                complete_rev: 0,
                horizon_cache: None,
            })),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
    pub async fn run(self) {
        crate::context_feeds::run(self).await;
    }
    pub(crate) fn insert_bar(&self, bar: Candle, received: i64, live: bool) {
        if !valid_bar(&bar) {
            return;
        }
        let mut s = self.inner.lock().unwrap();
        let key = (bar.interval_seconds, bar.start_ms);
        if s.bars.get(&key).is_some_and(|old| {
            (old.complete && !bar.complete)
                || (!bar.complete
                    && (old.trades > bar.trades || (!live && old.trades >= bar.trades)))
        }) {
            return;
        }
        if bar.complete || s.bars.get(&key).is_some_and(|old| old.complete) {
            s.complete_rev += 1;
        }
        s.bars.insert(key, bar);
        s.changed(key);
        for grid in [60, 300] {
            while s.bars.keys().filter(|(g, _)| *g == grid).count() > 720 {
                if let Some(k) = s.bars.keys().find(|(g, _)| *g == grid).copied() {
                    if s.bars.remove(&k).is_some_and(|b| b.complete) {
                        s.complete_rev += 1;
                    }
                    s.changed(k);
                }
            }
        }
        if live {
            s.grid_received.insert(key.0, received);
            s.candle_source.state = "live".into();
            s.candle_source.received_ms = Some(received);
        }
    }
    /// Bitstamp best bid/ask when live and fresh by both clocks.
    pub(crate) fn bitstamp_quote(&self, now: i64) -> (Option<f64>, Option<f64>) {
        let s = self.inner.lock().unwrap();
        let q = &s.bitstamp;
        let fresh = freshness(&q.state, q.received_ms, now) == "live"
            && freshness(&q.state, q.source_ms, now) == "live"
            && q.source_ms.is_some_and(|t| t <= now);
        if fresh { (q.bid, q.ask) } else { (None, None) }
    }
    /// Bars changed after `since` (None: every bar), as (reset, revision, bars,
    /// removed keys, oldest start per 1m/5m grid). 15-minute bars are aggregates.
    #[allow(clippy::type_complexity)]
    pub(crate) fn candles_since(
        &self,
        since: Option<u64>,
        now: i64,
    ) -> (bool, u64, Vec<Candle>, Vec<(u32, i64)>, BTreeMap<u32, i64>) {
        let s = self.inner.lock().unwrap();
        let oldest = [60, 300]
            .into_iter()
            .filter_map(|g| {
                s.bars
                    .keys()
                    .find(|(grid, _)| *grid == g)
                    .map(|(_, t)| (g, *t))
            })
            .collect();
        let floor = s.changes.front().map_or(s.revision, |(rev, _)| rev - 1);
        let Some(since) = since.filter(|r| *r >= floor && *r <= s.revision) else {
            let mut bars: Vec<Candle> = s.bars.values().cloned().collect();
            let aggregates = aggregate(&bars, now);
            bars.extend(aggregates);
            return (true, s.revision, bars, Vec::new(), oldest);
        };
        let keys: std::collections::BTreeSet<(u32, i64)> = s
            .changes
            .iter()
            .rev()
            .take_while(|(rev, _)| *rev > since)
            .map(|(_, k)| *k)
            .collect();
        let mut changed = Vec::new();
        let mut removed = Vec::new();
        for key in keys {
            let bar = if key.0 == 900 {
                // The 15-minute aggregate from its three 5-minute bars.
                let group: Vec<Candle> = s
                    .bars
                    .range((300, key.1)..(300, key.1 + 900_000))
                    .map(|(_, b)| b.clone())
                    .collect();
                aggregate(&group, now).into_iter().next()
            } else {
                s.bars.get(&key).cloned()
            };
            match bar {
                Some(b) => changed.push(b),
                None => removed.push(key),
            }
        }
        (false, s.revision, changed, removed, oldest)
    }
    pub fn snapshot(&self, now: i64) -> ContextSnapshot {
        self.snapshot_with(now, true)
    }
    /// The snapshot; without `candles` the bar list is left empty (`get_delta`
    /// sends bars through its candle part). Horizons and deviation use only
    /// completed bars on whole minutes, so they are reused until a completed
    /// bar changes or the minute turns.
    pub(crate) fn snapshot_with(&self, now: i64, candles: bool) -> ContextSnapshot {
        let mut s = self.inner.lock().unwrap();
        let key = (s.complete_rev, now.div_euclid(60_000));
        let (horizons, deviation) = match &s.horizon_cache {
            Some((k, h, d)) if *k == key => (h.clone(), d.clone()),
            _ => {
                let complete: Vec<Candle> =
                    s.bars.values().filter(|b| b.complete).cloned().collect();
                let (h, d) = horizons_and_deviation(&complete, now);
                s.horizon_cache = Some((key, h.clone(), d.clone()));
                (h, d)
            }
        };
        let bars = if candles {
            let mut bars: Vec<_> = s.bars.values().cloned().collect();
            bars.extend(aggregate(&bars, now));
            bars
        } else {
            Vec::new()
        };
        let mut cs = s.candle_source.clone();
        cs.state = freshness(&cs.state, cs.received_ms, now);
        if cs.state == "live"
            && [60, 300]
                .iter()
                .any(|g| s.grid_received.get(g).is_none_or(|t| now - t > 15_000))
        {
            cs.state = "partial".into();
        }
        let mut q = s.bitstamp.clone();
        q.state = freshness(&q.state, q.received_ms, now);
        if q.state == "live" {
            q.state = freshness(&q.state, q.source_ms, now);
        }
        let mut d = s.derivative.clone();
        d.state = freshness(&d.state, d.received_ms, now);
        if d.state == "live" {
            d.state = freshness(&d.state, d.source_ms, now);
        }
        if d.source_ms.is_some_and(|t| t > now) {
            d.state = "clock_skew".into();
        }
        if q.source_ms.is_some_and(|t| t > now) {
            q.state = "clock_skew".into();
        }
        if d.state != "live" {
            d.basis_bps = None;
        }
        let trades: Vec<_> = s
            .trades
            .iter()
            .filter(|t| t.ts > now - 30_000 && t.ts <= now)
            .collect();
        let observed = s
            .flow_since
            .map(|t| ((now - t).max(0) as f64 / 1000.).min(30.))
            .unwrap_or(0.);
        let available = s.flow_connected
            && s.flow_received
                .is_some_and(|t| (0..=15_000).contains(&(now - t)))
            && s.flow_source
                .is_some_and(|t| (0..=15_000).contains(&(now - t)));
        let buy = trades.iter().filter(|t| t.buy).map(|t| t.qty).sum::<f64>();
        let sell = trades.iter().filter(|t| !t.buy).map(|t| t.qty).sum::<f64>();
        let volume = buy + sell;
        ContextSnapshot {
            candles: bars,
            candle_source: cs,
            horizons,
            deviation,
            bitstamp: q,
            derivative: d,
            spot_flow: SpotFlow {
                source: "Kraken BTC/USD".into(),
                window_seconds: 30,
                observed_seconds: observed,
                complete: available && observed >= 30.,
                gross_btc: available.then_some(volume),
                signed_btc: available.then_some(buy - sell),
                imbalance: (available && volume > 0.).then(|| (buy - sell) / volume),
                buy_btc: available.then_some(buy),
                sell_btc: available.then_some(sell),
                trade_count: trades.len(),
                vwap: (available && volume > 0.)
                    .then(|| trades.iter().map(|t| t.price * t.qty).sum::<f64>() / volume),
                received_ms: s.flow_received,
            },
        }
    }
}
/// The completed-bar horizons and the 60-minute standardized deviation.
fn horizons_and_deviation(bars: &[Candle], now: i64) -> (Vec<ContextHorizon>, Deviation) {
    let horizons = [300, 900, 3600, 14400, 86400]
        .into_iter()
        .map(|h| horizon(bars, h, if h <= 3600 { 60 } else { 300 }, now))
        .collect();
    let dev = horizon_bars(bars, 3600, 60, now);
    let complete = dev.len() == 60 && contiguous(&dev, 60);
    let (mean, sd, z) = if complete {
        let mean = dev.iter().map(|b| b.close).sum::<f64>() / 60.;
        let sd = (dev.iter().map(|b| (b.close - mean).powi(2)).sum::<f64>() / 60.).sqrt();
        (
            Some(mean),
            Some(sd),
            (sd > 0.).then(|| (dev[59].close - mean) / sd),
        )
    } else {
        (None, None, None)
    };
    let deviation = Deviation {
        window_seconds: 3600,
        grid_seconds: 60,
        count: dev.len(),
        mean,
        standard_deviation: sd,
        z_score: z,
        end_ms: dev.last().map(|b| b.start_ms + 60_000),
        complete,
    };
    (horizons, deviation)
}
pub(crate) fn valid_bar(b: &Candle) -> bool {
    [b.open, b.high, b.low, b.close]
        .iter()
        .all(|x| x.is_finite() && *x > 0.)
        && b.volume_btc.is_finite()
        && b.volume_btc >= 0.
        && b.low <= b.open.min(b.close)
        && b.high >= b.open.max(b.close)
        && b.vwap.is_none_or(|v| v.is_finite() && v > 0.)
        && [60, 300].contains(&b.interval_seconds)
        && b.start_ms % (i64::from(b.interval_seconds) * 1000) == 0
}
fn contiguous(b: &[&Candle], grid: u32) -> bool {
    b.windows(2)
        .all(|w| w[1].start_ms - w[0].start_ms == i64::from(grid) * 1000)
}
fn horizon_bars(b: &[Candle], seconds: u32, grid: u32, now: i64) -> Vec<&Candle> {
    let end = now.div_euclid(i64::from(grid) * 1000) * i64::from(grid) * 1000;
    b.iter()
        .filter(|b| {
            b.interval_seconds == grid
                && b.complete
                && b.start_ms >= end - i64::from(seconds) * 1000
                && b.start_ms < end
        })
        .collect()
}
fn horizon(b: &[Candle], seconds: u32, grid: u32, now: i64) -> ContextHorizon {
    let rows = horizon_bars(b, seconds, grid, now);
    let complete = rows.len() == (seconds / grid) as usize && contiguous(&rows, grid);
    let mut h = ContextHorizon {
        seconds,
        grid_seconds: grid,
        start_ms: rows.first().map(|b| b.start_ms),
        end_ms: rows.last().map(|b| b.start_ms + i64::from(grid) * 1000),
        count: rows.len(),
        complete,
        change_usd: None,
        change_pct: None,
        low: None,
        high: None,
        below_high: None,
        above_low: None,
        volume_btc: None,
        vwap: None,
        realized_vol_pct: None,
        efficiency: None,
    };
    if !complete {
        return h;
    }
    let open = rows[0].open;
    let close = rows.last().unwrap().close;
    let low = rows.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
    let high = rows
        .iter()
        .map(|b| b.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let volume = rows.iter().map(|b| b.volume_btc).sum::<f64>();
    let mut prev = open;
    let mut travel = 0.;
    let mut rv = 0.;
    for b in &rows {
        travel += (b.close - prev).abs();
        rv += (b.close / prev).ln().powi(2);
        prev = b.close;
    }
    h.change_usd = Some(close - open);
    h.change_pct = Some(100. * (close / open - 1.));
    h.low = Some(low);
    h.high = Some(high);
    h.below_high = Some(high - close);
    h.above_low = Some(close - low);
    h.volume_btc = Some(volume);
    h.vwap =
        (volume > 0. && rows.iter().all(|b| b.volume_btc == 0. || b.vwap.is_some())).then(|| {
            rows.iter()
                .map(|b| b.vwap.unwrap_or(0.) * b.volume_btc)
                .sum::<f64>()
                / volume
        });
    h.realized_vol_pct = Some(100. * rv.sqrt());
    h.efficiency = (travel > 0.).then_some((close - open) / travel);
    h
}
fn aggregate(b: &[Candle], now: i64) -> Vec<Candle> {
    let mut groups: BTreeMap<i64, Vec<&Candle>> = BTreeMap::new();
    for row in b.iter().filter(|b| b.interval_seconds == 300) {
        groups
            .entry(row.start_ms.div_euclid(900_000) * 900_000)
            .or_default()
            .push(row);
    }
    groups
        .into_iter()
        .filter_map(|(start, rows)| {
            if rows[0].start_ms != start || !contiguous(&rows, 300) {
                return None;
            }
            let complete = rows.len() == 3 && rows.iter().all(|r| r.complete);
            if !complete && start + 900_000 <= now {
                return None;
            }
            let volume = rows.iter().map(|r| r.volume_btc).sum::<f64>();
            Some(Candle {
                interval_seconds: 900,
                start_ms: start,
                open: rows[0].open,
                high: rows
                    .iter()
                    .map(|r| r.high)
                    .fold(f64::NEG_INFINITY, f64::max),
                low: rows.iter().map(|r| r.low).fold(f64::INFINITY, f64::min),
                close: rows.last().unwrap().close,
                vwap: (volume > 0. && rows.iter().all(|r| r.vwap.is_some() || r.volume_btc == 0.))
                    .then(|| {
                        rows.iter()
                            .map(|r| r.vwap.unwrap_or(0.) * r.volume_btc)
                            .sum::<f64>()
                            / volume
                    }),
                volume_btc: volume,
                trades: rows.iter().map(|r| r.trades).sum(),
                complete,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bar(start: i64, open: f64, close: f64) -> Candle {
        Candle {
            interval_seconds: 60,
            start_ms: start,
            open,
            high: open.max(close),
            low: open.min(close),
            close,
            vwap: Some((open + close) / 2.),
            volume_btc: 2.,
            trades: 3,
            complete: true,
        }
    }
    #[test]
    fn closed_horizon_arithmetic_and_gap() {
        let mut bars = Vec::new();
        for i in 0..5 {
            bars.push(bar(i * 60_000, 100. + i as f64, 101. + i as f64));
        }
        let h = horizon(&bars, 300, 60, 300_000);
        assert!(h.complete);
        assert_eq!(h.change_usd, Some(5.));
        assert_eq!(h.volume_btc, Some(10.));
        assert_eq!(h.efficiency, Some(1.));
        assert_eq!(h.vwap, Some(102.5));
        assert!((h.realized_vol_pct.unwrap() - 2.1821702364157964).abs() < 1e-10);
        bars.remove(2);
        let h = horizon(&bars, 300, 60, 300_000);
        assert!(!h.complete);
        assert_eq!(h.change_usd, None);
    }
    #[test]
    fn nonmonotone_efficiency() {
        let bars = vec![bar(0, 100., 110.), bar(60_000, 110., 105.)];
        let h = horizon(&bars, 120, 60, 120_000);
        assert!((h.efficiency.unwrap() - 1. / 3.).abs() < 1e-12);
    }
    #[test]
    fn forming_and_flat_are_not_complete_measurements() {
        let mut bars = (0..5)
            .map(|i| bar(i * 60_000, 100., 100.))
            .collect::<Vec<_>>();
        assert_eq!(horizon(&bars, 300, 60, 300_000).efficiency, None);
        bars[4].complete = false;
        assert!(!horizon(&bars, 300, 60, 300_000).complete);
    }
    #[test]
    fn deviation_and_bounded_replacement() {
        let e = ContextEngine::new();
        for i in 0..60 {
            e.insert_bar(bar(i * 60_000, 100., 100.), 0, false);
        }
        let d = e.snapshot(3_600_000).deviation;
        assert!(d.complete);
        assert_eq!(d.standard_deviation, Some(0.));
        assert_eq!(d.z_score, None);
        let mut incomplete = bar(0, 100., 200.);
        incomplete.complete = false;
        e.insert_bar(incomplete, 0, true);
        assert_eq!(e.snapshot(3_600_000).candles[0].close, 100.);
        for i in 60..800 {
            e.insert_bar(bar(i * 60_000, 100., 100.), 0, false);
        }
        assert_eq!(e.inner.lock().unwrap().bars.len(), 720);
    }
    #[test]
    fn aggregation_requires_contiguous_constituents() {
        let mut bars = (0..3)
            .map(|i| {
                let mut b = bar(i * 300_000, 100., 101.);
                b.interval_seconds = 300;
                b
            })
            .collect::<Vec<_>>();
        let a = aggregate(&bars, 900_000);
        assert_eq!(a.len(), 1);
        assert!(a[0].complete);
        bars.remove(1);
        assert!(aggregate(&bars, 900_000).is_empty());
    }
    #[test]
    fn spot_flow_distinguishes_missing_zero_and_signed_activity() {
        let e = ContextEngine::new();
        let f = e.snapshot(100000).spot_flow;
        assert_eq!((f.gross_btc, f.signed_btc, f.imbalance), (None, None, None));
        {
            let mut s = e.inner.lock().unwrap();
            s.flow_connected = true;
            s.flow_received = Some(100000);
            s.flow_source = Some(100000);
            s.flow_since = Some(90000);
        }
        let f = e.snapshot(100000).spot_flow;
        assert_eq!(
            (f.gross_btc, f.signed_btc, f.imbalance),
            (Some(0.), Some(0.), None)
        );
        {
            let mut s = e.inner.lock().unwrap();
            s.trades.push_back(Trade {
                id: 1,
                ts: 99999,
                price: 64000.,
                qty: 1.,
                buy: true,
            });
            s.trades.push_back(Trade {
                id: 1,
                ts: 99999,
                price: 64000.,
                qty: 3.,
                buy: false,
            });
        }
        let f = e.snapshot(100000).spot_flow;
        assert!(!f.complete);
        assert_eq!(
            (f.gross_btc, f.signed_btc, f.imbalance),
            (Some(4.), Some(-2.), Some(-0.5))
        );
        assert_eq!(e.snapshot(120000).spot_flow.gross_btc, None);
    }
}
