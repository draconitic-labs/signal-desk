//! Bounded, sequence-numbered observation series. Each push gets the next
//! sequence number; clients ask for everything after the last one they hold.
use std::{collections::VecDeque, sync::Arc};

/// 24 h of 5 Hz BRTI plus gap markers.
pub(crate) const BRTI_SERIES_LIMIT: usize = 24 * 3600 * 5 + 4096;
pub(crate) const SPOT_TRADE_SERIES_LIMIT: usize = 100_000;
/// 24 h of one-second samples.
pub(crate) const SAMPLE_SERIES_LIMIT: usize = 24 * 3600 + 1024;
/// 24 h of one-second samples for the seven BRTI constituents.
pub(crate) const VENUE_SERIES_LIMIT: usize = 7 * SAMPLE_SERIES_LIMIT;
/// 31 minutes of Kalshi trades at the busiest rate recorded (169,721 in the
/// busiest 31 minutes of 2026-11-19, about 5,500 a minute), with headroom: the
/// 30m contracts strip is whole after a restart. 72 bytes a trade.
pub(crate) const KALSHI_TRADE_SERIES_LIMIT: usize = 250_000;

pub(crate) struct Ring<T> {
    items: VecDeque<T>,
    /// Sequence number of `items[0]`; sequence numbers start at 1.
    first_seq: u64,
    cap: usize,
}
impl<T> Ring<T> {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            items: VecDeque::new(),
            first_seq: 1,
            cap,
        }
    }
    pub(crate) fn push(&mut self, value: T) -> u64 {
        if self.items.len() >= self.cap {
            self.items.pop_front();
            self.first_seq += 1;
        }
        self.items.push_back(value);
        self.last_seq()
    }
    /// 0 when nothing was ever pushed.
    pub(crate) fn last_seq(&self) -> u64 {
        self.first_seq + self.items.len() as u64 - 1
    }
    pub(crate) fn first_seq(&self) -> u64 {
        self.first_seq
    }
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }
    pub(crate) fn back(&self) -> Option<&T> {
        self.items.back()
    }
    pub(crate) fn iter(&self) -> impl DoubleEndedIterator<Item = &T> {
        self.items.iter()
    }
    pub(crate) fn iter_mut_rev(&mut self) -> impl Iterator<Item = &mut T> {
        self.items.iter_mut().rev()
    }
    /// Items with sequence numbers greater than `seq`, with their numbers.
    pub(crate) fn since(&self, seq: u64) -> impl Iterator<Item = (u64, &T)> {
        let skip = seq.saturating_sub(self.first_seq - 1) as usize;
        self.items
            .iter()
            .enumerate()
            .skip(skip)
            .map(move |(i, v)| (self.first_seq + i as u64, v))
    }
    /// Drop items from the front while `old` holds.
    pub(crate) fn prune_front(&mut self, old: impl Fn(&T) -> bool) {
        while self.items.front().is_some_and(&old) {
            self.items.pop_front();
            self.first_seq += 1;
        }
    }
}

/// One-second sample of the bound Kalshi market's best YES bid/ask, in exact
/// 1e-4 USD price units and 1e-2 contract units. Empty fields are absent sides.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct QuoteSample {
    pub ts_ms: i64,
    pub ticker: Arc<str>,
    pub yes_bid_e4: Option<i64>,
    pub yes_ask_e4: Option<i64>,
    pub yes_bid_size_c: Option<i64>,
    pub yes_ask_size_c: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KalshiTradeRec {
    pub ts_ms: i64,
    pub ticker: Arc<str>,
    pub id: String,
    pub yes_price_e4: i64,
    pub count_c: i64,
    pub taker_yes: bool,
    pub block: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Venue {
    Coinbase,
    Kraken,
    Bitstamp,
    Gemini,
    Lmax,
    Bullish,
    Cryptocom,
}
impl Venue {
    pub(crate) const ALL: [Self; 7] = [
        Self::Coinbase,
        Self::Kraken,
        Self::Bitstamp,
        Self::Gemini,
        Self::Lmax,
        Self::Bullish,
        Self::Cryptocom,
    ];
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Coinbase => "coinbase",
            Self::Kraken => "kraken",
            Self::Bitstamp => "bitstamp",
            Self::Gemini => "gemini",
            Self::Lmax => "lmax",
            Self::Bullish => "bullish",
            Self::Cryptocom => "cryptocom",
        }
    }
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.id() == id)
    }
}

/// One-second sample of a spot venue's best bid/ask in USD (absent when not live).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VenueSample {
    pub ts_ms: i64,
    pub venue: Venue,
    pub bid: Option<f64>,
    pub ask: Option<f64>,
}

/// One spot trade: cents and 1e-8 BTC, with the taker's side.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SpotTradeRec {
    pub ts_ms: i64,
    pub id: u64,
    pub price_c: i64,
    pub size_e8: i64,
    pub taker_buy: bool,
}

/// One BRTI observation in exact 1e-8 USD units. `value_e8 == None` marks a gap.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BrtiTick {
    pub ts_ms: i64,
    pub value_e8: Option<i64>,
    /// Kalshi's trailing 60 s average, carried only by the 1 Hz channel.
    pub avg60_e8: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ring_sequence_survives_eviction_and_since_skips_held_items() {
        let mut r = Ring::new(3);
        assert_eq!(r.last_seq(), 0);
        for v in 0..5 {
            r.push(v);
        }
        assert_eq!((r.first_seq(), r.last_seq(), r.len()), (3, 5, 3));
        assert_eq!(
            r.since(3).map(|(s, v)| (s, *v)).collect::<Vec<_>>(),
            vec![(4, 3), (5, 4)]
        );
        assert_eq!(r.since(0).count(), 3);
        assert_eq!(r.since(5).count(), 0);
        r.prune_front(|v| *v < 4);
        assert_eq!((r.first_seq(), r.last_seq()), (5, 5));
    }
    /// The most Kalshi trades in any 31 minutes of the saved trade logs of
    /// 2026-11-19 was 169,721 (about 5,500 a minute); the ring holds more, so
    /// the 30m strip is whole after a restart at that rate.
    #[test]
    fn the_kalshi_trade_ring_holds_31_busiest_minutes() {
        const BUSIEST_31_MINUTES: usize = 169_721;
        let mut r = Ring::new(KALSHI_TRADE_SERIES_LIMIT);
        for v in 0..BUSIEST_31_MINUTES {
            r.push(v);
        }
        assert_eq!(r.len(), BUSIEST_31_MINUTES);
        assert_eq!(r.first_seq(), 1);
        assert_eq!(std::mem::size_of::<KalshiTradeRec>(), 72);
    }
}
