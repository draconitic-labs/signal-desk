//! Coinbase Exchange BTC-USD from the public feed: `level2_batch` (book changes
//! every 50 ms, absolute sizes per price level) and `matches` (every trade, with
//! a sequential trade_id), plus `heartbeat` (last_trade_id) to detect dropped
//! matches. Prices are integer cents and sizes integer 1e-8 BTC.
//!
//! Trades are folded once a second into one-minute aggregates (OHLC, taker
//! buy/sell size, notional, count, completeness, the milliseconds the stream
//! was connected). The 15-minute window volumes and the Coinbase candles come
//! from those minutes, and completed minutes are saved with the history, so
//! both survive a restart; the trades of the minutes not yet saved at a
//! shutdown are folded again from the saved trades at the next start.
use super::*;
use crate::bars::{BarStore, KEEP_MS, MINUTE_MS};
use crate::series::SpotTradeRec;
use std::collections::BTreeSet;

pub(crate) const PRODUCT: &str = "BTC-USD";
const TAPE_ROWS: usize = 100;
const FLOW_WINDOW_MS: i64 = 30_000;
const WINDOW_MS: i64 = 900_000;
const PREVIOUS_WINDOWS: i64 = 4;
/// How long after a window's end a detected trade-id gap still counts against it.
const GAP_REACH_MS: i64 = 5_000;

pub(crate) struct CoinbaseState {
    bids: BTreeMap<i64, i64>,
    asks: BTreeMap<i64, i64>,
    synced: bool,
    book_time_ms: Option<i64>,
    pub(crate) trades: Ring<SpotTradeRec>,
    last_trade_id: Option<u64>,
    /// The newest trade id saved before this run, until the first trade id of
    /// the stream is known: trades between the two were missed.
    restored_last_id: Option<u64>,
    /// Receipt time since which the matches stream has been connected; trade-id
    /// gaps inside that span are in `gap_times`.
    coverage_since: Option<i64>,
    /// Receipt times of detected trade-id gaps (bounded).
    gap_times: VecDeque<i64>,
    pub(crate) trade_gaps: u64,
    /// One-minute aggregates of the trades (24 h, saved with the history).
    pub(crate) minutes: BarStore,
    /// Last `trades` sequence number folded into `minutes`.
    minute_cursor: u64,
    /// The next minute whose completeness is decided.
    next_final: Option<i64>,
    /// Receipt time up to which the connected time is in the minutes' `observed_ms`.
    observed_mark: Option<i64>,
}
impl CoinbaseState {
    pub(crate) fn new() -> Self {
        Self {
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            synced: false,
            book_time_ms: None,
            trades: Ring::new(series::SPOT_TRADE_SERIES_LIMIT),
            last_trade_id: None,
            restored_last_id: None,
            coverage_since: None,
            gap_times: VecDeque::new(),
            trade_gaps: 0,
            minutes: BarStore::new(100., true),
            minute_cursor: 0,
            next_final: None,
            observed_mark: None,
        }
    }
    /// Every trade id from `start` was received while connected, with no
    /// trade-id gap noticed in [start, until).
    fn covered(&self, start: i64, until: i64) -> bool {
        self.coverage_since.is_some_and(|c| c <= start)
            && !self.gap_times.iter().any(|g| *g >= start && *g < until)
    }
    /// Folds new trades into their minutes and decides the completeness of
    /// minutes that ended more than `GAP_REACH_MS` ago. A covered minute without
    /// trades is kept as an empty complete minute.
    pub(crate) fn update_minutes(&mut self, now: i64) {
        let oldest = now - KEEP_MS;
        let mut cursor = self.minute_cursor;
        for (seq, t) in self.trades.since(self.minute_cursor) {
            cursor = seq;
            if t.ts_ms >= oldest {
                fold(&mut self.minutes, t);
            }
        }
        self.minute_cursor = cursor;
        self.mark_observed(now);
        let mut m = *self
            .next_final
            .get_or_insert(now.div_euclid(MINUTE_MS) * MINUTE_MS);
        while m + MINUTE_MS + GAP_REACH_MS <= now {
            let covered = self.covered(m, m + MINUTE_MS + GAP_REACH_MS);
            if self.minutes.minutes.contains_key(&m) || covered {
                self.minutes.minute_mut(m).complete = Some(covered);
            }
            m += MINUTE_MS;
        }
        self.next_final = Some(m);
        self.minutes.prune(now);
        self.minutes.publish();
    }
    /// Adds the connected time since the last call to the minutes it falls in.
    fn mark_observed(&mut self, now: i64) {
        let Some(c) = self.coverage_since else {
            self.observed_mark = None;
            return;
        };
        let from = self.observed_mark.map_or(c, |k| k.max(c));
        let mut t = from;
        while t < now {
            let m = t.div_euclid(MINUTE_MS) * MINUTE_MS;
            let end = (m + MINUTE_MS).min(now);
            let row = self.minutes.minutes.entry(m).or_default();
            row.observed_ms = (row.observed_ms + end - t).min(MINUTE_MS);
            t = end;
        }
        self.observed_mark = Some(now.max(from));
    }
    /// Milliseconds of the minute starting at `m` observed by `now`: the
    /// minute's count plus the connected time not yet added to it.
    fn observed_in(&self, m: i64, now: i64) -> i64 {
        let counted = self.minutes.minutes.get(&m).map_or(0, |r| r.observed_ms);
        let pending = self.coverage_since.map_or(0, |c| {
            let from = self.observed_mark.map_or(c, |k| k.max(c)).max(m);
            (now.min(m + MINUTE_MS) - from).max(0)
        });
        (counted + pending).min(MINUTE_MS)
    }
    /// Trades read back from disk at start. Minutes saved as C lines already
    /// hold their trades, so those trades are not folded again. The trades of
    /// minutes not saved (the minute in progress at the shutdown, and one that
    /// ended less than `GAP_REACH_MS` before it) are folded here, so the
    /// restart minute keeps its trades from before the restart; such a minute
    /// counts as observed from its start (or its first trade when the minute
    /// before has no record) to its end (or its last trade when the minute
    /// after has none). Those minutes are decided as the stream goes on.
    pub(crate) fn restore_unsaved_minutes(&mut self, now: i64) {
        let oldest = now - KEEP_MS;
        let saved: BTreeSet<i64> = self.minutes.minutes.keys().copied().collect();
        let mut spans: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
        for t in self.trades.iter() {
            let m = t.ts_ms.div_euclid(MINUTE_MS) * MINUTE_MS;
            if t.ts_ms < oldest || saved.contains(&m) {
                continue;
            }
            fold(&mut self.minutes, t);
            let span = spans.entry(m).or_insert((t.ts_ms, t.ts_ms));
            span.0 = span.0.min(t.ts_ms);
            span.1 = span.1.max(t.ts_ms);
        }
        self.minute_cursor = self.trades.last_seq();
        self.restored_last_id = self.trades.iter().map(|t| t.id).max();
        let held = |k: i64| saved.contains(&k) || spans.contains_key(&k);
        for (&m, &(first, last)) in &spans {
            let from = if held(m - MINUTE_MS) { m } else { first };
            let to = if held(m + MINUTE_MS) {
                m + MINUTE_MS
            } else {
                last + 1
            };
            self.minutes.minute_mut(m).observed_ms = (to - from).clamp(0, MINUTE_MS);
        }
        if let Some(&m) = spans.keys().next() {
            self.next_final = Some(m);
        }
    }
    fn reset_stream(&mut self) {
        self.bids.clear();
        self.asks.clear();
        self.synced = false;
        self.book_time_ms = None;
        self.last_trade_id = None;
        self.coverage_since = None;
    }
    fn gap(&mut self, now: i64) {
        self.trade_gaps += 1;
        push_bounded(&mut self.gap_times, now, 256);
    }
    fn bbo(&self) -> Option<((i64, i64), (i64, i64))> {
        let bid = self.bids.last_key_value().map(|(p, q)| (*p, *q))?;
        let ask = self.asks.first_key_value().map(|(p, q)| (*p, *q))?;
        Some((bid, ask))
    }
}

/// One trade into its minute.
fn fold(minutes: &mut BarStore, t: &SpotTradeRec) {
    let m = minutes.minute_mut(t.ts_ms.div_euclid(MINUTE_MS) * MINUTE_MS);
    m.observe((t.ts_ms, t.id), t.price_c);
    if t.taker_buy {
        m.buy_e8 += t.size_e8;
    } else {
        m.sell_e8 += t.size_e8;
    }
    m.notional += i128::from(t.size_e8) * i128::from(t.price_c);
}

/// Best bid/offer, trade flow, tape and per-window volume from Coinbase.
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct CoinbaseView {
    pub product: String,
    pub book_synced: bool,
    pub bid: Option<f64>,
    pub ask: Option<f64>,
    pub bid_size_btc: Option<f64>,
    pub ask_size_btc: Option<f64>,
    /// Coinbase engine time of the newest applied l2update.
    pub book_source_ms: Option<i64>,
    pub flow: context::SpotFlow,
    /// Newest first.
    pub trades: Vec<SpotTrade>,
    /// Current 15-minute window first, then the previous ones.
    pub windows: Vec<WindowVolume>,
    pub trade_gaps: u64,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SpotTrade {
    pub id: u64,
    pub ts_ms: i64,
    pub price: f64,
    pub size_btc: f64,
    /// "buy" when the taker bought (Coinbase reports the maker's side).
    pub taker_side: String,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct WindowVolume {
    pub start_ms: i64,
    pub end_ms: i64,
    pub in_progress: bool,
    /// Every trade id in the window was received.
    pub complete: bool,
    pub trade_count: u64,
    pub buy_btc: f64,
    pub sell_btc: f64,
    pub total_btc: f64,
    pub vwap: Option<f64>,
    /// Milliseconds of the window the trade stream was connected (receipt
    /// time, counted per minute and saved with the minutes; for a minute
    /// restored at a restart, the span of its saved trades), up to now.
    /// BTC per minute = total_btc / (observed_ms / 60 000).
    pub observed_ms: i64,
    /// Milliseconds of the window up to now that the stream did not see
    /// (elapsed minus `observed_ms`); 0 for a window seen throughout.
    pub unobserved_ms: i64,
    /// Trade-id gaps noticed (a skipped id, or a heartbeat naming a newer
    /// trade) from the window's start to `GAP_REACH_MS` after its end. After
    /// a restart, a first stream trade id newer than the newest saved trade
    /// counts as one gap (trades missed while the app was down); a gap noticed
    /// in an earlier run does not.
    pub gap_count: u64,
}

impl State {
    /// Returns (productive, keep); keep is false when the book must be rebuilt
    /// from a fresh subscription.
    pub(crate) fn coinbase_frame(&mut self, frame: &Value, now: i64) -> (bool, bool) {
        let kind = frame["type"].as_str().unwrap_or("");
        if !matches!(kind, "subscriptions" | "error") && frame["product_id"] != PRODUCT {
            return (false, true);
        }
        match kind {
            "snapshot" => {
                let mut bids = BTreeMap::new();
                let mut asks = BTreeMap::new();
                for (name, map) in [("bids", &mut bids), ("asks", &mut asks)] {
                    let Some(rows) = frame[name].as_array() else {
                        return (false, false);
                    };
                    for row in rows {
                        let (Some(p), Some(q)) = (fixed(&row[0], 2), fixed(&row[1], 8)) else {
                            return (false, false);
                        };
                        if p > 0 && q > 0 {
                            map.insert(p, q);
                        }
                    }
                }
                let cb = &mut self.coinbase;
                cb.bids = bids;
                cb.asks = asks;
                cb.synced = cb.bbo().is_none_or(|((b, _), (a, _))| b < a);
                cb.book_time_ms = None;
                (cb.synced, cb.synced)
            }
            "l2update" => {
                let cb = &mut self.coinbase;
                if !cb.synced {
                    return (false, false);
                }
                let Some(changes) = frame["changes"].as_array() else {
                    return (false, false);
                };
                for c in changes {
                    let (Some(side), Some(p), Some(q)) =
                        (c[0].as_str(), fixed(&c[1], 2), fixed(&c[2], 8))
                    else {
                        cb.synced = false;
                        return (false, false);
                    };
                    let book = match side {
                        "buy" => &mut cb.bids,
                        "sell" => &mut cb.asks,
                        _ => {
                            cb.synced = false;
                            return (false, false);
                        }
                    };
                    if q == 0 {
                        book.remove(&p);
                    } else if q > 0 {
                        book.insert(p, q);
                    }
                }
                if cb.bbo().is_some_and(|((b, _), (a, _))| b >= a) {
                    cb.synced = false;
                    return (false, false);
                }
                let reported = timestamp(&frame["time"]);
                if let Some(t) = reported {
                    cb.book_time_ms = Some(t);
                }
                if let Some(((b, _), (a, _))) = cb.bbo() {
                    self.set_spot_quote(
                        "coinbase",
                        b as f64 / 100.,
                        a as f64 / 100.,
                        reported,
                        now,
                    );
                }
                (true, true)
            }
            "match" | "last_match" => {
                let (Some(id), Some(ts), Some(p), Some(q), Some(maker)) = (
                    frame["trade_id"].as_u64(),
                    timestamp(&frame["time"]),
                    fixed(&frame["price"], 2),
                    fixed(&frame["size"], 8),
                    frame["side"].as_str(),
                ) else {
                    self.diagnostics.rejected_messages += 1;
                    return (false, true);
                };
                let cb = &mut self.coinbase;
                if kind == "last_match" {
                    // The trade before the subscription: a baseline id only.
                    // Newer than the last saved trade: the trades in between
                    // (this one included) were missed while the app was down.
                    if cb.restored_last_id.take().is_some_and(|saved| id > saved) {
                        cb.gap(now);
                    }
                    cb.last_trade_id = Some(id);
                    cb.coverage_since = Some(now);
                    return (true, true);
                }
                if cb.last_trade_id.is_some_and(|last| id <= last) {
                    return (false, true);
                }
                if cb.last_trade_id.is_some_and(|last| id != last + 1) {
                    cb.gap(now);
                }
                if cb.coverage_since.is_none() {
                    cb.coverage_since = Some(now);
                }
                cb.last_trade_id = Some(id);
                if p <= 0 || q <= 0 || !matches!(maker, "buy" | "sell") {
                    self.diagnostics.rejected_messages += 1;
                    return (false, true);
                }
                cb.trades.push(SpotTradeRec {
                    ts_ms: ts,
                    id,
                    price_c: p,
                    size_e8: q,
                    taker_buy: maker == "sell",
                });
                (true, true)
            }
            "heartbeat" => {
                let cb = &mut self.coinbase;
                if let (Some(last), Some(seen)) =
                    (frame["last_trade_id"].as_u64(), cb.last_trade_id)
                    && last > seen
                {
                    // Matches can be dropped; the heartbeat names the newest trade id.
                    cb.gap(now);
                    cb.last_trade_id = Some(last);
                }
                (false, true)
            }
            "error" => {
                self.diagnostics.subscription_errors += 1;
                (false, false)
            }
            _ => (false, true),
        }
    }
    pub(crate) fn coinbase_disconnected(&mut self, now: i64) {
        self.coinbase.mark_observed(now);
        self.coinbase.reset_stream();
    }
    pub(crate) fn coinbase_view(&self, now: i64, with_trades: bool) -> CoinbaseView {
        let cb = &self.coinbase;
        let live = self.source_is_live("coinbase", now, 10_000);
        let bbo = cb.bbo().filter(|_| cb.synced && live);
        // Flow: taker buy/sell over the last 30 s of trade time. Observed time
        // counts from the stream start or the newest trade-id gap.
        let since = cb
            .coverage_since
            .map(|c| cb.gap_times.back().map_or(c, |g| c.max(*g)));
        let observed = since.map_or(0., |t| ((now - t).max(0) as f64 / 1000.).min(30.));
        let (mut buy, mut sell, mut notional, mut count) = (0_i128, 0_i128, 0_i128, 0_usize);
        for t in cb.trades.iter().rev() {
            if t.ts_ms <= now - FLOW_WINDOW_MS {
                break;
            }
            if t.ts_ms > now {
                continue;
            }
            if t.taker_buy {
                buy += i128::from(t.size_e8);
            } else {
                sell += i128::from(t.size_e8);
            }
            notional += i128::from(t.size_e8) * i128::from(t.price_c);
            count += 1;
        }
        let available = live && cb.coverage_since.is_some();
        let btc = |v: i128| v as f64 / 1e8;
        let volume = buy + sell;
        let flow = context::SpotFlow {
            source: "Coinbase BTC-USD".into(),
            window_seconds: 30,
            observed_seconds: observed,
            complete: available && observed >= 30.,
            gross_btc: available.then(|| btc(volume)),
            signed_btc: available.then(|| btc(buy - sell)),
            imbalance: (available && volume > 0).then(|| (buy - sell) as f64 / volume as f64),
            buy_btc: available.then(|| btc(buy)),
            sell_btc: available.then(|| btc(sell)),
            trade_count: count,
            vwap: (available && volume > 0).then(|| notional as f64 / volume as f64 / 100.),
            received_ms: self
                .sources
                .iter()
                .find(|s| s.id == "coinbase")
                .and_then(|s| s.received_ms),
        };
        let current = now.div_euclid(WINDOW_MS) * WINDOW_MS;
        let windows = (0..=PREVIOUS_WINDOWS)
            .map(|k| {
                let start = current - k * WINDOW_MS;
                let end = start + WINDOW_MS;
                let (mut buy, mut sell, mut notional, mut n) = (0_i64, 0_i64, 0_i128, 0_u64);
                let mut complete = true;
                let mut observed = 0_i64;
                let mut m = start;
                while m < end && m <= now {
                    let row = cb.minutes.minutes.get(&m);
                    let decided = row.and_then(|row| {
                        buy += row.buy_e8;
                        sell += row.sell_e8;
                        notional += row.notional;
                        n += row.count;
                        row.complete
                    });
                    // A minute not yet decided counts while the stream has
                    // covered it so far; a past minute with no row was not seen.
                    let covering = m + MINUTE_MS + GAP_REACH_MS > now && cb.covered(m, i64::MAX);
                    complete &= decided.unwrap_or(covering);
                    observed += cb.observed_in(m, now);
                    m += MINUTE_MS;
                }
                let btc = |v: i64| v as f64 / 1e8;
                WindowVolume {
                    start_ms: start,
                    end_ms: end,
                    in_progress: k == 0,
                    complete,
                    trade_count: n,
                    buy_btc: btc(buy),
                    sell_btc: btc(sell),
                    total_btc: btc(buy + sell),
                    vwap: (buy + sell > 0).then(|| notional as f64 / (buy + sell) as f64 / 100.),
                    observed_ms: observed,
                    unobserved_ms: ((end.min(now) - start).max(0) - observed).max(0),
                    gap_count: cb
                        .gap_times
                        .iter()
                        .filter(|g| **g >= start && **g < end + GAP_REACH_MS)
                        .count() as u64,
                }
            })
            .collect();
        CoinbaseView {
            product: PRODUCT.into(),
            book_synced: cb.synced,
            bid: bbo.map(|((p, _), _)| p as f64 / 100.),
            ask: bbo.map(|(_, (p, _))| p as f64 / 100.),
            bid_size_btc: bbo.map(|((_, q), _)| q as f64 / 1e8),
            ask_size_btc: bbo.map(|(_, (_, q))| q as f64 / 1e8),
            book_source_ms: cb.book_time_ms,
            flow,
            trades: cb
                .trades
                .iter()
                .rev()
                .take(if with_trades { TAPE_ROWS } else { 0 })
                .map(|t| SpotTrade {
                    id: t.id,
                    ts_ms: t.ts_ms,
                    price: t.price_c as f64 / 100.,
                    size_btc: t.size_e8 as f64 / 1e8,
                    taker_side: if t.taker_buy { "buy" } else { "sell" }.into(),
                })
                .collect(),
            windows,
            trade_gaps: cb.trade_gaps,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn l2(time: &str, changes: Value) -> Value {
        json!({"type":"l2update","product_id":"BTC-USD","time":time,"changes":changes})
    }
    fn at(rfc: &str) -> i64 {
        timestamp(&json!(rfc)).unwrap()
    }
    /// The sampler folds trades into minutes once a second; tests fold at each
    /// frame and before each view.
    fn feed(s: &mut State, frame: &Value, received: i64) -> (bool, bool) {
        let r = s.coinbase_frame(frame, received);
        s.coinbase.update_minutes(received);
        r
    }
    fn view(s: &mut State, now: i64) -> CoinbaseView {
        s.coinbase.update_minutes(now);
        s.coinbase_view(now, true)
    }
    #[test]
    fn book_changes_move_the_best_bid_offer_without_a_trade() {
        let mut s = State::new();
        let snap = json!({"type":"snapshot","product_id":"BTC-USD","bids":[["62223.40","0.5"],["62223.00","1"]],"asks":[["62223.41","0.25"],["62224.00","2"]]});
        assert_eq!(s.coinbase_frame(&snap, 1), (true, true));
        // No BBO is published until an update carries Coinbase's engine time.
        assert_eq!(s.source("coinbase").bid, None);
        let t = "2026-11-18T23:00:00.100Z";
        assert_eq!(
            s.coinbase_frame(&l2(t, json!([["sell", "62223.41", "0"]])), at(t) + 20),
            (true, true)
        );
        let src = s.source("coinbase");
        assert_eq!(
            (src.bid, src.ask, src.source_ms),
            (Some(62223.40), Some(62224.00), Some(at(t)))
        );
        let t2 = "2026-11-18T23:00:00.150Z";
        s.coinbase_frame(
            &l2(t2, json!([["buy", "62223.50", "0.10000000"]])),
            at(t2) + 20,
        );
        let v = view(&mut s, at(t2) + 30);
        assert_eq!(
            (v.bid, v.bid_size_btc, v.ask),
            (Some(62223.5), Some(0.1), Some(62224.))
        );
        // A crossing update invalidates the book and asks for a fresh subscription.
        assert_eq!(
            s.coinbase_frame(&l2(t2, json!([["buy", "62224.00", "1"]])), at(t2) + 40),
            (false, false)
        );
        assert!(!view(&mut s, at(t2) + 50).book_synced);
        assert_eq!(view(&mut s, at(t2) + 50).bid, None);
    }
    #[test]
    fn a_later_gap_does_not_mark_an_earlier_covered_window_incomplete() {
        let mut s = State::new();
        let window = at("2026-11-18T23:00:00Z");
        let m = |id: u64, ms: i64| {
            let time = chrono::DateTime::from_timestamp_millis(ms)
                .unwrap()
                .to_rfc3339();
            json!({"type":"match","trade_id":id,"time":time,"product_id":"BTC-USD","size":"1","price":"62000.00","side":"buy"})
        };
        let previous = window - WINDOW_MS;
        feed(&mut s, &m(1, previous - 1000), previous - 990);
        feed(&mut s, &m(2, previous + 1000), previous + 1010);
        feed(&mut s, &m(3, window + 1000), window + 1010);
        // Trade 4 is missing; the gap is noticed 60 s into the current window.
        feed(&mut s, &m(5, window + 60_000), window + 60_010);
        s.source("coinbase").state = "live".into();
        s.source("coinbase").received_ms = Some(window + 60_010);
        let v = view(&mut s, window + 61_000);
        assert!(!v.windows[0].complete);
        assert!(v.windows[1].complete);
        assert_eq!(v.windows[1].trade_count, 1);
    }
    /// The window the app started in counts the
    /// seconds the stream saw, not whole minutes.
    #[test]
    fn a_window_counts_the_seconds_observed_not_whole_minutes() {
        let mut s = State::new();
        let window = at("2026-11-19T08:00:00Z");
        let start = window + 14 * 60_000 + 15_000;
        let m = |id: u64, ms: i64| {
            let time = chrono::DateTime::from_timestamp_millis(ms)
                .unwrap()
                .to_rfc3339();
            json!({"type":"match","trade_id":id,"time":time,"product_id":"BTC-USD","size":"0.10000000","price":"63600.00","side":"sell"})
        };
        feed(
            &mut s,
            &json!({"type":"last_match","trade_id":99,"time":"2026-11-19T08:14:14Z","product_id":"BTC-USD","size":"1","price":"63600.00","side":"buy"}),
            start,
        );
        for k in 0..45 {
            feed(
                &mut s,
                &m(100 + k, start + 500 + k as i64 * 1000),
                start + 520 + k as i64 * 1000,
            );
        }
        s.source("coinbase").state = "live".into();
        let v = view(&mut s, window + 900_000 + 10_000);
        let w = &v.windows[1];
        assert_eq!((w.start_ms, w.trade_count, w.complete), (window, 45, false));
        assert_eq!(w.observed_ms, 45_000);
        // 4.5 BTC in 45 s: 6 BTC a minute.
        assert!((w.total_btc / (w.observed_ms as f64 / 60_000.) - 6.).abs() < 1e-9);
        assert_eq!(v.windows[0].observed_ms, 10_000);
        // A disconnect stops the count; the time up to it is kept.
        s.coinbase_disconnected(window + 900_000 + 12_500);
        let v = view(&mut s, window + 900_000 + 20_000);
        assert_eq!(v.windows[0].observed_ms, 12_500);
    }
    #[test]
    fn matches_give_taker_side_flow_tape_window_volume_and_gaps() {
        let mut s = State::new();
        let window = at("2026-11-18T23:00:00Z");
        let m = |id: u64, ms: i64, side: &str, size: &str| {
            let time = chrono::DateTime::from_timestamp_millis(ms)
                .unwrap()
                .to_rfc3339();
            json!({"type":"match","trade_id":id,"time":time,"product_id":"BTC-USD","size":size,"price":"62000.00","side":side})
        };
        feed(
            &mut s,
            &json!({"type":"last_match","trade_id":9,"time":"2026-11-18T22:59:00Z","product_id":"BTC-USD","size":"1","price":"62000.00","side":"buy"}),
            window - 61_000,
        );
        feed(
            &mut s,
            &m(10, window - 1000, "sell", "0.50000000"),
            window - 990,
        );
        feed(
            &mut s,
            &m(11, window + 1000, "sell", "0.25000000"),
            window + 1010,
        );
        feed(
            &mut s,
            &m(12, window + 2000, "buy", "0.10000000"),
            window + 2010,
        );
        s.source("coinbase").state = "live".into();
        s.source("coinbase").received_ms = Some(window + 2010);
        let v = view(&mut s, window + 3000);
        assert_eq!(v.trades.len(), 3);
        assert_eq!(
            (v.trades[0].id, v.trades[0].taker_side.as_str()),
            (12, "sell")
        );
        assert_eq!(v.trades[1].taker_side, "buy");
        assert_eq!((v.flow.buy_btc, v.flow.sell_btc), (Some(0.75), Some(0.1)));
        let w = &v.windows[0];
        assert_eq!(
            (
                w.start_ms,
                w.in_progress,
                w.trade_count,
                w.buy_btc,
                w.sell_btc
            ),
            (window, true, 2, 0.25, 0.1)
        );
        assert!(w.complete);
        assert_eq!(v.windows[1].trade_count, 1);
        assert!(
            !v.windows[1].complete,
            "coverage began inside the previous window"
        );
        // A skipped trade id marks the window incomplete; so does a heartbeat
        // naming a newer trade than the last match received.
        feed(&mut s, &m(14, window + 4000, "buy", "0.1"), window + 4010);
        assert_eq!(s.coinbase.trade_gaps, 1);
        assert!(!view(&mut s, window + 5000).windows[0].complete);
        feed(
            &mut s,
            &json!({"type":"heartbeat","product_id":"BTC-USD","last_trade_id":20,"sequence":1,"time":"2026-11-18T23:00:05Z"}),
            window + 5010,
        );
        assert_eq!(s.coinbase.trade_gaps, 2);
        // A repeated id is not counted twice.
        feed(&mut s, &m(20, window + 4500, "buy", "0.1"), window + 5020);
        assert_eq!(view(&mut s, window + 6000).windows[0].trade_count, 3);
    }
    /// A restart that lands mid-minute leaves seconds unseen but misses no
    /// trade id: the window reports the unseen time and no gap. A skipped
    /// trade id is a gap, and is counted in the window it was noticed in.
    #[test]
    fn unseen_seconds_and_missed_trade_ids_are_reported_apart() {
        let mut s = State::new();
        let window = at("2026-11-19T08:00:00Z");
        let m = |id: u64, ms: i64| {
            let time = chrono::DateTime::from_timestamp_millis(ms)
                .unwrap()
                .to_rfc3339();
            json!({"type":"match","trade_id":id,"time":time,"product_id":"BTC-USD","size":"1","price":"63600.00","side":"buy"})
        };
        // The stream connects 0.4 s into the window; ids 1, 2, 3 follow without a gap.
        feed(
            &mut s,
            &json!({"type":"last_match","trade_id":1,"time":"2026-11-19T08:00:00.100Z","product_id":"BTC-USD","size":"1","price":"63600.00","side":"buy"}),
            window + 400,
        );
        feed(&mut s, &m(2, window + 1000), window + 1010);
        feed(&mut s, &m(3, window + 2000), window + 2010);
        s.source("coinbase").state = "live".into();
        let v = view(&mut s, window + 3000);
        let w = &v.windows[0];
        assert_eq!(
            (w.observed_ms, w.unobserved_ms, w.gap_count),
            (2600, 400, 0)
        );
        assert!(!w.complete);
        // Id 4 is skipped: one gap, in this window; unseen time unchanged.
        feed(&mut s, &m(5, window + 8000), window + 8010);
        let v = view(&mut s, window + 9000);
        let w = &v.windows[0];
        assert_eq!(
            (w.observed_ms, w.unobserved_ms, w.gap_count),
            (8600, 400, 1)
        );
        // The gap does not belong to the earlier window.
        assert_eq!(v.windows[1].gap_count, 0);
    }
    /// After a restart, ids newer than the last saved trade are a gap; the
    /// next trade being the saved one's successor is not.
    #[test]
    fn a_restart_counts_the_trade_ids_missed_while_the_app_was_down() {
        let last_match = |id: u64| json!({"type":"last_match","trade_id":id,"time":"2026-11-19T08:00:00.100Z","product_id":"BTC-USD","size":"1","price":"63600.00","side":"buy"});
        let mut s = State::new();
        s.coinbase.restored_last_id = Some(100);
        feed(&mut s, &last_match(100), at("2026-11-19T08:00:00.500Z"));
        assert_eq!(
            s.coinbase.trade_gaps, 0,
            "no trade between the saved one and the stream"
        );
        let mut s = State::new();
        s.coinbase.restored_last_id = Some(100);
        feed(&mut s, &last_match(165), at("2026-11-19T08:00:00.500Z"));
        assert_eq!(s.coinbase.trade_gaps, 1, "ids 101 to 165 were missed");
        // Only the first frame of the run is compared with the saved id.
        feed(&mut s, &last_match(300), at("2026-11-19T08:05:00.500Z"));
        assert_eq!(s.coinbase.trade_gaps, 1);
    }
}
