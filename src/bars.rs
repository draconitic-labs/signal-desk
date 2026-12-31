//! One-minute bars in exact integer units, with 5- and 15-minute bars
//! aggregated from them on the UTC grid (15-minute bars start at :00, :15, :30
//! and :45, the Kalshi windows), and a revision log so `get_delta` sends only
//! the bars that changed (CONTRACT.md, Round 3: `candles_brti`,
//! `candles_coinbase`).
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(crate) const MINUTE_MS: i64 = 60_000;
const GRIDS: [u32; 3] = [60, 300, 900];
const GROUP_MS: i64 = 900_000;
const CHANGE_LOG_LIMIT: usize = 20_000;
/// How long bars are kept: 24 h, pruned in whole 15-minute groups.
pub(crate) const KEEP_MS: i64 = 24 * 3600 * 1000;

/// A bar as `get_delta` sends it: the fields of the Kraken `Candle`, with
/// `volume_btc` null where the source has no volume (BRTI).
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Bar {
    pub interval_seconds: u32,
    pub start_ms: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub vwap: Option<f64>,
    pub volume_btc: Option<f64>,
    pub trades: u64,
    pub complete: bool,
}

/// The bars changed after a revision, as `get_delta` sends them.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct BarsOut {
    pub reset: bool,
    pub revision: u64,
    pub oldest: BTreeMap<u32, i64>,
    pub bars: Vec<Bar>,
    pub removed: Vec<(u32, i64)>,
}

/// One minute. Prices are in the store's price units, sizes in 1e-8 BTC.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Minute {
    /// open, high, low, close; `None` for a covered minute without trades.
    pub ohlc: Option<[i64; 4]>,
    /// Order keys (time, sequence) of the open and close observations.
    pub open_key: (i64, u64),
    pub close_key: (i64, u64),
    pub buy_e8: i64,
    pub sell_e8: i64,
    /// Σ price × size (price units × 1e-8 BTC).
    pub notional: i128,
    pub count: u64,
    /// `None` while the minute can still change; then whether it was observed
    /// without a gap.
    pub complete: Option<bool>,
    /// A gap marker fell inside the minute (BRTI).
    pub gap: bool,
    /// Milliseconds of the minute the trade stream was connected (Coinbase).
    pub observed_ms: i64,
}
impl Minute {
    pub(crate) fn observe(&mut self, key: (i64, u64), price: i64) {
        match self.ohlc.as_mut() {
            None => {
                self.ohlc = Some([price; 4]);
                self.open_key = key;
                self.close_key = key;
            }
            Some(o) => {
                if key < self.open_key {
                    o[0] = price;
                    self.open_key = key;
                }
                if key >= self.close_key {
                    o[3] = price;
                    self.close_key = key;
                }
                o[1] = o[1].max(price);
                o[2] = o[2].min(price);
            }
        }
        self.count += 1;
    }
}

pub(crate) struct BarStore {
    pub(crate) minutes: BTreeMap<i64, Minute>,
    /// Price units per USD (1e8 for BRTI, 100 for Coinbase cents).
    scale: f64,
    volume: bool,
    revision: u64,
    changes: VecDeque<(u64, (u32, i64))>,
    pending: BTreeSet<i64>,
}
impl BarStore {
    pub(crate) fn new(scale: f64, volume: bool) -> Self {
        Self {
            minutes: BTreeMap::new(),
            scale,
            volume,
            revision: 0,
            changes: VecDeque::new(),
            pending: BTreeSet::new(),
        }
    }
    /// The minute starting at `start`, marked as changed.
    pub(crate) fn minute_mut(&mut self, start: i64) -> &mut Minute {
        self.pending.insert(start);
        self.minutes.entry(start).or_default()
    }
    pub(crate) fn touch(&mut self, start: i64) {
        self.pending.insert(start);
    }
    #[cfg(test)]
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }
    /// Logs every minute changed since the last call, with its 5- and
    /// 15-minute bars, under one new revision.
    pub(crate) fn publish(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        self.revision += 1;
        let rev = self.revision;
        let mut keys = BTreeSet::new();
        for m in std::mem::take(&mut self.pending) {
            for g in GRIDS {
                let span = i64::from(g) * 1000;
                keys.insert((g, m.div_euclid(span) * span));
            }
        }
        self.changes.extend(keys.into_iter().map(|k| (rev, k)));
        while self.changes.len() > CHANGE_LOG_LIMIT {
            self.changes.pop_front();
        }
    }
    /// Drops whole 15-minute groups older than `now − 24 h`.
    pub(crate) fn prune(&mut self, now: i64) {
        let oldest = (now - KEEP_MS).div_euclid(GROUP_MS) * GROUP_MS;
        while let Some((&m, _)) = self.minutes.first_key_value() {
            if m >= oldest {
                break;
            }
            self.minutes.remove(&m);
            self.pending.insert(m);
        }
    }
    /// The bar of one grid starting at `start`, if it has any observation.
    pub(crate) fn bar(&self, grid: u32, start: i64) -> Option<Bar> {
        let span = i64::from(grid) * 1000;
        let rows: Vec<&Minute> = self
            .minutes
            .range(start..start + span)
            .map(|(_, m)| m)
            .collect();
        let priced: Vec<[i64; 4]> = rows.iter().filter_map(|m| m.ohlc).collect();
        let (first, last) = (priced.first()?, priced.last()?);
        let expected = (span / MINUTE_MS) as usize;
        let complete = rows.len() == expected && rows.iter().all(|m| m.complete == Some(true));
        let buy: i64 = rows.iter().map(|m| m.buy_e8).sum();
        let sell: i64 = rows.iter().map(|m| m.sell_e8).sum();
        let notional: i128 = rows.iter().map(|m| m.notional).sum();
        let volume = buy + sell;
        Some(Bar {
            interval_seconds: grid,
            start_ms: start,
            open: first[0] as f64 / self.scale,
            high: priced.iter().map(|o| o[1]).max()? as f64 / self.scale,
            low: priced.iter().map(|o| o[2]).min()? as f64 / self.scale,
            close: last[3] as f64 / self.scale,
            vwap: (self.volume && volume > 0).then(|| notional as f64 / volume as f64 / self.scale),
            volume_btc: self.volume.then(|| volume as f64 / 1e8),
            trades: rows.iter().map(|m| m.count).sum(),
            complete,
        })
    }
    fn oldest(&self) -> BTreeMap<u32, i64> {
        let Some(&first) = self.minutes.keys().next() else {
            return BTreeMap::new();
        };
        GRIDS
            .into_iter()
            .map(|g| {
                let span = i64::from(g) * 1000;
                (g, first.div_euclid(span) * span)
            })
            .collect()
    }
    /// Every bar of every grid, oldest first per grid.
    fn all(&self) -> Vec<Bar> {
        let mut out = Vec::new();
        for g in GRIDS {
            let span = i64::from(g) * 1000;
            let starts: BTreeSet<i64> = self
                .minutes
                .keys()
                .map(|m| m.div_euclid(span) * span)
                .collect();
            out.extend(starts.into_iter().filter_map(|s| self.bar(g, s)));
        }
        out
    }
    /// The bars changed after `since` (None, or a revision no longer in the
    /// log: every bar, with `reset`).
    pub(crate) fn since(&self, since: Option<u64>) -> BarsOut {
        let floor = self
            .changes
            .front()
            .map_or(self.revision, |(rev, _)| rev - 1);
        let oldest = self.oldest();
        let Some(since) = since.filter(|r| *r >= floor && *r <= self.revision) else {
            return BarsOut {
                reset: true,
                revision: self.revision,
                oldest,
                bars: self.all(),
                removed: Vec::new(),
            };
        };
        let mut bars = Vec::new();
        let mut removed = Vec::new();
        if since < self.revision {
            let keys: BTreeSet<(u32, i64)> = self
                .changes
                .iter()
                .rev()
                .take_while(|(rev, _)| *rev > since)
                .map(|(_, k)| *k)
                .collect();
            for (g, start) in keys {
                match self.bar(g, start) {
                    Some(b) => bars.push(b),
                    None => removed.push((g, start)),
                }
            }
        }
        BarsOut {
            reset: false,
            revision: self.revision,
            oldest,
            bars,
            removed,
        }
    }
}

/// BRTI bars from every tick of the `brti` series (5 Hz, or 1 Hz when only the
/// 1 Hz channel is live). `trades` counts ticks. A minute is complete once it
/// has passed (plus the 2 s the history writer waits for averages) with a tick
/// in its first and last second and no gap marker inside.
pub(crate) struct BrtiBars {
    pub(crate) store: BarStore,
    /// Last `brti` sequence number folded into the bars.
    cursor: u64,
}
const BRTI_SETTLE_MS: i64 = 2_000;
impl BrtiBars {
    pub(crate) fn new() -> Self {
        Self {
            store: BarStore::new(1e8, false),
            cursor: 0,
        }
    }
    pub(crate) fn update(&mut self, ring: &crate::series::Ring<crate::series::BrtiTick>, now: i64) {
        let oldest = now - KEEP_MS;
        for (seq, t) in ring.since(self.cursor) {
            self.cursor = seq;
            if t.ts_ms < oldest {
                continue;
            }
            let start = t.ts_ms.div_euclid(MINUTE_MS) * MINUTE_MS;
            let m = self.store.minute_mut(start);
            match t.value_e8 {
                Some(v) => m.observe((t.ts_ms, seq), v),
                None => m.gap = true,
            }
        }
        let open: Vec<i64> = self
            .store
            .minutes
            .iter()
            .filter(|(start, m)| {
                m.complete.is_none() && now >= **start + MINUTE_MS + BRTI_SETTLE_MS
            })
            .map(|(start, _)| *start)
            .collect();
        for start in open {
            let m = self.store.minutes.get_mut(&start).expect("listed minute");
            m.complete = Some(
                !m.gap
                    && m.ohlc.is_some()
                    && m.open_key.0 < start + 1000
                    && m.close_key.0 >= start + MINUTE_MS - 1000,
            );
            self.store.touch(start);
        }
        self.store.prune(now);
        self.store.publish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const T0: i64 = 1_795_043_700_000; // a 15-minute boundary

    #[test]
    fn brti_bars_from_ticks_with_gaps_and_completion() {
        use crate::series::{BrtiTick, Ring};
        let mut ring = Ring::new(100_000);
        // Minute 0: full 5 Hz; minute 1: a gap marker at 20 s; minute 2: starts at 30 s.
        for k in 0..300 {
            ring.push(BrtiTick {
                ts_ms: T0 + k * 200,
                value_e8: Some(6_200_000_000_000 + k * 1_000_000),
                avg60_e8: None,
            });
        }
        for k in 0..100 {
            ring.push(BrtiTick {
                ts_ms: T0 + MINUTE_MS + k * 200,
                value_e8: Some(6_100_000_000_000),
                avg60_e8: None,
            });
        }
        ring.push(BrtiTick {
            ts_ms: T0 + MINUTE_MS + 19_801,
            value_e8: None,
            avg60_e8: None,
        });
        for k in 0..150 {
            ring.push(BrtiTick {
                ts_ms: T0 + 2 * MINUTE_MS + 30_000 + k * 200,
                value_e8: Some(6_300_000_000_000),
                avg60_e8: None,
            });
        }
        let mut b = BrtiBars::new();
        b.update(&ring, T0 + 3 * MINUTE_MS + 1_000);
        // Minute 2 has ended but not settled: not complete yet.
        assert_eq!(b.store.minutes[&(T0 + 2 * MINUTE_MS)].complete, None);
        let m0 = b.store.bar(60, T0).unwrap();
        assert_eq!((m0.open, m0.close, m0.trades), (62000., 62002.99, 300));
        assert!(m0.complete);
        assert_eq!(m0.volume_btc, None);
        let m1 = b.store.bar(60, T0 + MINUTE_MS).unwrap();
        assert!(!m1.complete && m1.trades == 100);
        b.update(&ring, T0 + 3 * MINUTE_MS + 2_000);
        let m2 = b.store.bar(60, T0 + 2 * MINUTE_MS).unwrap();
        assert!(!m2.complete, "no tick in the minute's first second");
        let five = b.store.bar(300, T0).unwrap();
        assert_eq!(
            (five.open, five.close, five.high, five.low),
            (62000., 63000., 63000., 61000.)
        );
        assert!(!five.complete);
        let q = b.store.bar(900, T0).unwrap();
        assert_eq!(q.start_ms, T0);
        assert_eq!(q.trades, 550);
    }

    #[test]
    fn aggregates_follow_the_kalshi_grid_and_completeness_of_every_minute() {
        let mut s = BarStore::new(100., true);
        // 15 minutes of one trade each, the 7th minute missing.
        for k in 0..15 {
            if k == 7 {
                continue;
            }
            let start = T0 + k * MINUTE_MS;
            let m = s.minute_mut(start);
            m.observe((start + 1, k as u64), 6_200_000 + k);
            m.buy_e8 = 100_000_000;
            m.notional = 6_200_000 + i128::from(k);
            m.notional *= 100_000_000;
            m.complete = Some(true);
        }
        s.publish();
        let q = s.bar(900, T0).unwrap();
        assert_eq!((q.open, q.close), (62000., 62000.14));
        assert_eq!((q.high, q.low), (62000.14, 62000.));
        assert_eq!(q.volume_btc, Some(14.));
        assert_eq!(q.trades, 14);
        assert!(
            !q.complete,
            "a missing minute leaves the 15-minute bar incomplete"
        );
        assert!(s.bar(300, T0).unwrap().complete);
        assert!(!s.bar(300, T0 + 300_000).unwrap().complete);
        assert!(s.bar(300, T0 + 600_000).unwrap().complete);
        assert!(s.bar(60, T0 + 7 * MINUTE_MS).is_none());
        // vwap = Σ price × size / Σ size.
        let five = s.bar(300, T0).unwrap();
        assert!((five.vwap.unwrap() - 62000.02).abs() < 1e-9);
        // A volume-less store reports null volume and vwap.
        let mut b = BarStore::new(1e8, false);
        b.minute_mut(T0).observe((T0, 1), 6_200_012_345_678);
        let bar = b.bar(60, T0).unwrap();
        assert_eq!(
            (bar.volume_btc, bar.vwap, bar.close),
            (None, None, 62000.12345678)
        );
    }

    #[test]
    fn revisions_send_changed_bars_removed_keys_and_reset_when_too_old() {
        let mut s = BarStore::new(100., true);
        let r0 = s.since(None);
        assert!(r0.reset && r0.bars.is_empty() && r0.revision == 0);
        s.minute_mut(T0).observe((T0, 1), 100);
        s.publish();
        let r1 = s.since(Some(0));
        assert!(!r1.reset);
        let keys: Vec<_> = r1
            .bars
            .iter()
            .map(|b| (b.interval_seconds, b.start_ms))
            .collect();
        assert_eq!(keys, vec![(60, T0), (300, T0), (900, T0)]);
        // Nothing new: nothing sent.
        assert!(s.since(Some(1)).bars.is_empty());
        // Out-of-order observation moves the open, not the close.
        s.minute_mut(T0).observe((T0 - 1, 0), 90);
        s.publish();
        let b = &s.since(Some(1)).bars[0];
        assert_eq!((b.open, b.close, b.low), (0.9, 1.0, 0.9));
        // Pruning removes whole groups and reports them removed.
        s.minute_mut(T0 + GROUP_MS).observe((T0 + GROUP_MS, 2), 200);
        s.publish();
        let rev = s.revision();
        s.prune(T0 + GROUP_MS + KEEP_MS);
        s.publish();
        let r = s.since(Some(rev));
        assert_eq!(r.removed, vec![(60, T0), (300, T0), (900, T0)]);
        assert_eq!(r.oldest[&60], T0 + GROUP_MS);
        assert_eq!(r.oldest[&900], T0 + GROUP_MS);
        // A revision older than the log, or newer than the store: reset.
        for _ in 0..CHANGE_LOG_LIMIT {
            s.minute_mut(T0 + GROUP_MS).observe((T0 + GROUP_MS, 3), 201);
            s.publish();
        }
        assert!(s.since(Some(1)).reset);
        assert!(s.since(Some(s.revision() + 1)).reset);
        assert!(!s.since(Some(s.revision())).reset);
    }
}
