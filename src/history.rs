//! Rolling 24 h of observations on disk: BRTI at 5 Hz, the bound Kalshi
//! market's YES quotes and trades, and spot venue bid/ask. Text files per UTC
//! hour, appended once a second from the in-memory series, pruned as hours pass
//! 24 h, and read back into the series at start.
//!
//! `YYYYMMDDTHH.log` (exact integer units where the source is exact):
//!   B,ts,value_e8,avg60_e8        BRTI tick; empty value_e8 = gap marker
//!   Q,ts,ticker,bid_e4,ask_e4,bid_size_c,ask_size_c
//!   V,ts,venue,bid,ask
//!   C,start,open_c,high_c,low_c,close_c,buy_e8,sell_e8,notional,count,complete,observed_ms
//!                                 Coinbase BTC-USD minute (cents, 1e-8 BTC,
//!                                 notional = Σ cents × 1e-8 BTC; empty prices
//!                                 for a covered minute without trades;
//!                                 observed_ms = connected time in the minute,
//!                                 absent in files written before it was added)
//! `YYYYMMDDTHH.trades.log` (Kalshi trades arrive at thousands per minute, so
//! these lines are compact and the file is read back only as far as the
//! in-memory trade series holds):
//!   K,ticker                      market of the T lines that follow
//!   T,ts,yes_e4,count_c,Y|N,0|1   taker side YES/NO, block trade
//! `YYYYMMDDTHH.coinbase.log` (Coinbase BTC-USD trades, read back as far as the
//! in-memory Coinbase trade series holds):
//!   S,ts,trade_id,price_c,size_e8,B|S   taker buy/sell
use crate::bars::{MINUTE_MS, Minute};
use crate::series::{
    BrtiTick, KALSHI_TRADE_SERIES_LIMIT, KalshiTradeRec, QuoteSample, SPOT_TRADE_SERIES_LIMIT,
    SpotTradeRec, Venue, VenueSample,
};
use crate::{BenchmarkPoint, HISTORY_LIMIT, QuotePoint, State, push_bounded};
use std::{
    fmt::Write as _,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) const RETAIN_MS: i64 = 24 * 3600 * 1000;
const HOUR_MS: i64 = 3600 * 1000;
/// BRTI ticks are written once the 1 Hz channel has had time to attach its average.
const BRTI_SETTLE_MS: i64 = 2000;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Kind {
    Main,
    Trades,
    Coinbase,
}
impl Kind {
    const ALL: [Self; 3] = [Self::Main, Self::Trades, Self::Coinbase];
    fn suffix(self) -> &'static str {
        match self {
            Self::Main => ".log",
            Self::Trades => ".trades.log",
            Self::Coinbase => ".coinbase.log",
        }
    }
}
/// What one `collect` formats: main lines, Kalshi trade lines, Coinbase trade lines.
pub(crate) type Batch = (String, String, String);

#[derive(Default, Clone, Copy)]
pub(crate) struct Cursors {
    brti: u64,
    quotes: u64,
    trades: u64,
    venues: u64,
    coinbase_trades: u64,
    /// Start of the newest Coinbase minute written.
    coinbase_minute: i64,
}

pub(crate) struct HistoryStore {
    dir: PathBuf,
    cursors: Cursors,
    open: [Option<(i64, fs::File)>; 3],
    pub(crate) bytes_written: u64,
    pub(crate) write_errors: u64,
}

fn file_name(hour: i64, kind: Kind) -> String {
    let t = chrono::DateTime::from_timestamp_millis(hour).unwrap_or_default();
    format!("{}{}", t.format("%Y%m%dT%H"), kind.suffix())
}
fn hour_of(name: &str) -> Option<(i64, Kind)> {
    let (stem, kind) = if let Some(stem) = name.strip_suffix(Kind::Trades.suffix()) {
        (stem, Kind::Trades)
    } else if let Some(stem) = name.strip_suffix(Kind::Coinbase.suffix()) {
        (stem, Kind::Coinbase)
    } else {
        (name.strip_suffix(Kind::Main.suffix())?, Kind::Main)
    };
    let t = chrono::NaiveDateTime::parse_from_str(&format!("{stem}0000"), "%Y%m%dT%H%M%S").ok()?;
    Some((t.and_utc().timestamp_millis(), kind))
}
fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(String::new, |v| v.to_string())
}

impl HistoryStore {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            cursors: Cursors::default(),
            open: [None, None, None],
            bytes_written: 0,
            write_errors: 0,
        }
    }

    /// Hour files of one kind that may hold records newer than `now − 24 h`, oldest first.
    fn files(&self, now: i64, kind: Kind) -> Vec<(i64, PathBuf)> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut files: Vec<_> = entries
            .filter_map(Result::ok)
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let (hour, k) = hour_of(&name)?;
                (k == kind).then(|| (hour, e.path()))
            })
            .filter(|(hour, _)| hour + HOUR_MS > now - RETAIN_MS)
            .collect();
        files.sort();
        files
    }

    /// Reads the last 24 h into the series and rebuilds the one-second views.
    pub(crate) fn load(&mut self, s: &mut State, now: i64) -> usize {
        let oldest = now - RETAIN_MS;
        let mut records = 0;
        for (_, path) in self.files(now, Kind::Main) {
            if let Ok(text) = fs::read_to_string(&path) {
                records += text.lines().filter(|l| parse_line(s, l, oldest)).count();
            }
        }
        // Trades: only the newest files that fill the in-memory trade series.
        let mut texts = Vec::new();
        let mut lines = 0;
        for (_, path) in self.files(now, Kind::Trades).into_iter().rev() {
            if lines >= KALSHI_TRADE_SERIES_LIMIT {
                break;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                lines += text.bytes().filter(|b| *b == b'\n').count();
                texts.push(text);
            }
        }
        for text in texts.iter().rev() {
            let mut ticker: Option<Arc<str>> = None;
            for line in text.lines() {
                if let Some(t) = line.strip_prefix("K,") {
                    ticker = Some(s.intern(t));
                } else if let Some(t) = ticker.clone()
                    && parse_trade(s, line, t, oldest)
                {
                    records += 1;
                }
            }
        }
        // Coinbase trades: the newest files that fill the Coinbase trade series.
        let mut texts = Vec::new();
        let mut lines = 0;
        for (_, path) in self.files(now, Kind::Coinbase).into_iter().rev() {
            if lines >= SPOT_TRADE_SERIES_LIMIT {
                break;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                lines += text.bytes().filter(|b| *b == b'\n').count();
                texts.push(text);
            }
        }
        for text in texts.iter().rev() {
            records += text
                .lines()
                .filter(|l| parse_spot_trade(s, l, oldest))
                .count();
        }
        // Minutes read from the C lines are not folded again; the trades of
        // the minutes not saved before the shutdown are.
        let saved_minute = s
            .coinbase
            .minutes
            .minutes
            .keys()
            .next_back()
            .copied()
            .unwrap_or(i64::MIN);
        s.coinbase.restore_unsaved_minutes(now);
        rebuild_views(s);
        // Everything read so far is on disk already; the gap markers below are
        // not, so the next `collect` writes them and a later start reads them back.
        self.cursors = Cursors {
            brti: s.brti.last_seq(),
            quotes: s.quote_series.last_seq(),
            trades: s.kalshi_trade_series.last_seq(),
            venues: s.venue_series.last_seq(),
            coinbase_trades: s.coinbase.trades.last_seq(),
            coinbase_minute: saved_minute,
        };
        // The downtime is a gap in every series, not a straight line across it.
        if let Some(last) = s.brti.back().filter(|t| t.value_e8.is_some()) {
            let ts = last.ts_ms + 1;
            s.brti.push(BrtiTick {
                ts_ms: ts,
                value_e8: None,
                avg60_e8: None,
            });
            push_bounded(
                &mut s.benchmark_history,
                BenchmarkPoint {
                    distance_from_strike: None,
                    avg60_distance_from_strike: None,
                    ts_ms: ts,
                    value: None,
                    avg60: None,
                },
                HISTORY_LIMIT,
            );
        }
        if let Some(last) = s.venue_series.back().map(|v| v.ts_ms) {
            for venue in Venue::ALL {
                s.venue_series.push(VenueSample {
                    ts_ms: last + 1,
                    venue,
                    bid: None,
                    ask: None,
                });
            }
        }
        if let Some(last) = s
            .quote_series
            .back()
            .filter(|q| q.yes_bid_e4.is_some() || q.yes_ask_e4.is_some())
            .map(|q| (q.ts_ms, q.ticker.to_string()))
        {
            s.push_quote(&last.1, last.0 + 1, None);
        }
        records
    }

    /// Formats everything new since the last call (BRTI only once settled), as
    /// (main lines, Kalshi trade lines, Coinbase trade lines). Each Kalshi trade
    /// batch starts with its K line.
    pub(crate) fn collect(&mut self, s: &State, now: i64) -> Batch {
        let mut out = String::new();
        let mut brti = self.cursors.brti;
        for (seq, t) in s.brti.since(self.cursors.brti) {
            if t.ts_ms > now - BRTI_SETTLE_MS {
                break;
            }
            let _ = writeln!(out, "B,{},{},{}", t.ts_ms, opt(t.value_e8), opt(t.avg60_e8));
            brti = seq;
        }
        self.cursors.brti = brti.max(self.cursors.brti);
        for (seq, q) in s.quote_series.since(self.cursors.quotes) {
            let _ = writeln!(
                out,
                "Q,{},{},{},{},{},{}",
                q.ts_ms,
                q.ticker,
                opt(q.yes_bid_e4),
                opt(q.yes_ask_e4),
                opt(q.yes_bid_size_c),
                opt(q.yes_ask_size_c)
            );
            self.cursors.quotes = seq;
        }
        for (seq, v) in s.venue_series.since(self.cursors.venues) {
            let _ = writeln!(
                out,
                "V,{},{},{},{}",
                v.ts_ms,
                v.venue.id(),
                opt(v.bid),
                opt(v.ask)
            );
            self.cursors.venues = seq;
        }
        // Coinbase minutes once their completeness is decided, in order.
        let after = self.cursors.coinbase_minute.saturating_add(1);
        for (start, m) in s.coinbase.minutes.minutes.range(after..) {
            let Some(complete) = m.complete else { break };
            let [o, h, l, c] = m.ohlc.map_or([None; 4], |p| p.map(Some));
            let _ = writeln!(
                out,
                "C,{start},{},{},{},{},{},{},{},{},{},{}",
                opt(o),
                opt(h),
                opt(l),
                opt(c),
                m.buy_e8,
                m.sell_e8,
                m.notional,
                m.count,
                u8::from(complete),
                m.observed_ms
            );
            self.cursors.coinbase_minute = *start;
        }
        let mut trades = String::new();
        let mut ticker: Option<&str> = None;
        for (seq, t) in s.kalshi_trade_series.since(self.cursors.trades) {
            if ticker != Some(&*t.ticker) && !t.ticker.contains([',', '\n']) {
                let _ = writeln!(trades, "K,{}", t.ticker);
                ticker = Some(&*t.ticker);
            }
            if ticker == Some(&*t.ticker) {
                let _ = writeln!(
                    trades,
                    "T,{},{},{},{},{}",
                    t.ts_ms,
                    t.yes_price_e4,
                    t.count_c,
                    if t.taker_yes { "Y" } else { "N" },
                    u8::from(t.block)
                );
            }
            self.cursors.trades = seq;
        }
        let mut coinbase = String::new();
        for (seq, t) in s.coinbase.trades.since(self.cursors.coinbase_trades) {
            let _ = writeln!(
                coinbase,
                "S,{},{},{},{},{}",
                t.ts_ms,
                t.id,
                t.price_c,
                t.size_e8,
                if t.taker_buy { "B" } else { "S" }
            );
            self.cursors.coinbase_trades = seq;
        }
        (out, trades, coinbase)
    }

    /// Appends to the current hour's files and removes hour files older than 24 h.
    pub(crate) fn write(&mut self, (main, trades, coinbase): &Batch, now: i64) {
        let hour = now.div_euclid(HOUR_MS) * HOUR_MS;
        for (i, (kind, text)) in Kind::ALL
            .into_iter()
            .zip([main, trades, coinbase])
            .enumerate()
        {
            if self.open[i].as_ref().is_none_or(|(h, _)| *h != hour) {
                self.open[i] = None;
                self.prune(now);
                if fs::create_dir_all(&self.dir).is_err() {
                    self.write_errors += 1;
                    continue;
                }
                match fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.dir.join(file_name(hour, kind)))
                {
                    Ok(f) => self.open[i] = Some((hour, f)),
                    Err(_) => {
                        self.write_errors += 1;
                        continue;
                    }
                }
            }
            if text.is_empty() {
                continue;
            }
            if let Some((_, f)) = self.open[i].as_mut() {
                if f.write_all(text.as_bytes()).is_ok() {
                    self.bytes_written += text.len() as u64;
                } else {
                    self.write_errors += 1;
                    self.open[i] = None;
                }
            }
        }
    }

    fn prune(&self, now: i64) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for e in entries.filter_map(Result::ok) {
            if let Some((hour, _)) = e.file_name().to_str().and_then(hour_of)
                && hour + HOUR_MS <= now - RETAIN_MS
            {
                let _ = fs::remove_file(e.path());
            }
        }
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }
}

fn parse_trade(s: &mut State, line: &str, ticker: Arc<str>, oldest: i64) -> bool {
    let f: Vec<&str> = line.split(',').collect();
    let int = |i: usize| f.get(i).and_then(|v| v.parse::<i64>().ok());
    let (Some("T"), 6, Some(ts), Some(yes), Some(count)) =
        (f.first().copied(), f.len(), int(1), int(2), int(3))
    else {
        return false;
    };
    if ts < oldest {
        return false;
    }
    s.kalshi_trade_series.push(KalshiTradeRec {
        ts_ms: ts,
        ticker,
        id: String::new(),
        yes_price_e4: yes,
        count_c: count,
        taker_yes: f[4] == "Y",
        block: f[5] == "1",
    });
    true
}

fn parse_spot_trade(s: &mut State, line: &str, oldest: i64) -> bool {
    let f: Vec<&str> = line.split(',').collect();
    let int = |i: usize| f.get(i).and_then(|v| v.parse::<i64>().ok());
    let (Some("S"), 6, Some(ts), Some(id), Some(price_c), Some(size_e8)) = (
        f.first().copied(),
        f.len(),
        int(1),
        f.get(2).and_then(|v| v.parse::<u64>().ok()),
        int(3),
        int(4),
    ) else {
        return false;
    };
    let taker_buy = match f[5] {
        "B" => true,
        "S" => false,
        _ => return false,
    };
    if ts < oldest || price_c <= 0 || size_e8 <= 0 {
        return false;
    }
    s.coinbase.trades.push(SpotTradeRec {
        ts_ms: ts,
        id,
        price_c,
        size_e8,
        taker_buy,
    });
    true
}

fn parse_line(s: &mut State, line: &str, oldest: i64) -> bool {
    let f: Vec<&str> = line.split(',').collect();
    let int = |i: usize| f.get(i).and_then(|v| v.parse::<i64>().ok());
    let opt_int = |i: usize| -> Option<Option<i64>> {
        let v = f.get(i)?;
        if v.is_empty() {
            Some(None)
        } else {
            v.parse().ok().map(Some)
        }
    };
    let opt_f64 = |i: usize| -> Option<Option<f64>> {
        let v = f.get(i)?;
        if v.is_empty() {
            Some(None)
        } else {
            v.parse::<f64>().ok().filter(|x| x.is_finite()).map(Some)
        }
    };
    let Some(ts) = int(1).filter(|ts| *ts >= oldest) else {
        return false;
    };
    match (f.first().copied(), f.len()) {
        (Some("B"), 4) => {
            let (Some(value_e8), Some(avg60_e8)) = (opt_int(2), opt_int(3)) else {
                return false;
            };
            if s.brti.back().is_some_and(|t| t.ts_ms >= ts) {
                return false;
            }
            s.brti.push(BrtiTick {
                ts_ms: ts,
                value_e8,
                avg60_e8,
            });
        }
        (Some("Q"), 7) => {
            let (Some(b), Some(a), Some(bs), Some(as_)) =
                (opt_int(3), opt_int(4), opt_int(5), opt_int(6))
            else {
                return false;
            };
            let ticker = s.intern(f[2]);
            s.quote_series.push(QuoteSample {
                ts_ms: ts,
                ticker,
                yes_bid_e4: b,
                yes_ask_e4: a,
                yes_bid_size_c: bs,
                yes_ask_size_c: as_,
            });
        }
        (Some("C"), 11 | 12) => {
            let prices = (opt_int(2), opt_int(3), opt_int(4), opt_int(5));
            let (Some(o), Some(h), Some(l), Some(c)) = prices else {
                return false;
            };
            let (Some(buy), Some(sell), Some(notional), Some(count)) = (
                int(6),
                int(7),
                f[8].parse::<i128>().ok(),
                f[9].parse::<u64>().ok(),
            ) else {
                return false;
            };
            let ohlc = match (o, h, l, c) {
                (Some(o), Some(h), Some(l), Some(c)) => Some([o, h, l, c]),
                (None, None, None, None) => None,
                _ => return false,
            };
            let complete = match f[10] {
                "1" => true,
                "0" => false,
                _ => return false,
            };
            // Lines written before observed_ms was saved count the whole minute.
            let observed_ms = match f.get(11) {
                None => MINUTE_MS,
                Some(v) => match v.parse::<i64>() {
                    Ok(v) => v.clamp(0, MINUTE_MS),
                    Err(_) => return false,
                },
            };
            *s.coinbase.minutes.minute_mut(ts) = Minute {
                ohlc,
                buy_e8: buy,
                sell_e8: sell,
                notional,
                count,
                complete: Some(complete),
                observed_ms,
                ..Minute::default()
            };
        }
        (Some("V"), 5) => {
            let (Some(venue), Some(bid), Some(ask)) =
                (Venue::from_id(f[2]), opt_f64(3), opt_f64(4))
            else {
                return false;
            };
            s.venue_series.push(VenueSample {
                ts_ms: ts,
                venue,
                bid,
                ask,
            });
        }
        _ => return false,
    }
    true
}

/// The get_snapshot views (one point per second, last 30 minutes) from the series.
fn rebuild_views(s: &mut State) {
    s.benchmark_history.clear();
    let mut seconds: Vec<BenchmarkPoint> = s
        .brti
        .iter()
        .rev()
        .filter(|t| t.value_e8.is_none() || t.ts_ms.rem_euclid(1000) == 0)
        .take(HISTORY_LIMIT)
        .map(|t| BenchmarkPoint {
            distance_from_strike: None,
            avg60_distance_from_strike: None,
            ts_ms: t.ts_ms,
            value: t.value_e8.map(|v| v as f64 / 1e8),
            avg60: t.avg60_e8.map(|v| v as f64 / 1e8),
        })
        .collect();
    seconds.reverse();
    s.benchmark_history.extend(seconds);
    s.quote_history.clear();
    let mut quotes: Vec<QuotePoint> = s
        .quote_series
        .iter()
        .rev()
        .take(HISTORY_LIMIT)
        .map(|q| QuotePoint {
            market_ticker: q.ticker.to_string(),
            ts_ms: q.ts_ms,
            bid_cents: q.yes_bid_e4.map(|p| p as f64 / 100.),
            ask_cents: q.yes_ask_e4.map(|p| p as f64 / 100.),
        })
        .collect();
    quotes.reverse();
    s.quote_history.extend(quotes);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn test_dir(name: &str) -> PathBuf {
        // Inside the Cargo target directory, next to the test binary.
        let exe = std::env::current_exe().unwrap();
        let dir = exe
            .parent()
            .unwrap()
            .join(format!("history-test-{name}-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        dir
    }
    #[test]
    fn saved_hours_reload_into_series_and_snapshot_views_and_old_hours_are_pruned() {
        let now = 1_795_042_800_000 + 30 * 60_000; // 23:30 UTC
        let mut a = State::new();
        for n in 0..50 {
            let ts = now - 600_000 + n * 200;
            a.brti.push(BrtiTick {
                ts_ms: ts,
                value_e8: Some(6_200_000_000_000 + n),
                avg60_e8: (ts % 1000 == 0).then_some(6_199_000_000_000),
            });
        }
        a.brti.push(BrtiTick {
            ts_ms: now - 590_000 + 1,
            value_e8: None,
            avg60_e8: None,
        });
        a.push_quote(
            "KXBTC15M-26NOV181845-45",
            now - 300_000,
            Some((Some((4800, 1000)), None)),
        );
        a.push_quote("KXBTC15M-26NOV181845-45", now - 299_000, None);
        let ticker = a.intern("KXBTC15M-26NOV181845-45");
        a.kalshi_trade_series.push(KalshiTradeRec {
            ts_ms: now - 200_000,
            ticker,
            id: "0b5c6d7e-aaaa-bbbb-cccc-0123456789ab".into(),
            yes_price_e4: 4810,
            count_c: 1250,
            taker_yes: false,
            block: false,
        });
        a.venue_series.push(VenueSample {
            ts_ms: now - 100_000,
            venue: Venue::Kraken,
            bid: Some(62000.1),
            ask: Some(62000.2),
        });
        a.venue_series.push(VenueSample {
            ts_ms: now - 100_000,
            venue: Venue::Bitstamp,
            bid: None,
            ask: None,
        });
        let dir = test_dir("reload");
        // An hour file older than 24 h is removed when an hour file is opened.
        let stale = dir.join(file_name(
            now - 26 * HOUR_MS - now.rem_euclid(HOUR_MS),
            Kind::Main,
        ));
        fs::write(&stale, "B,1,2,\n").unwrap();
        let mut store = HistoryStore::new(dir.clone());
        let text = store.collect(&a, now);
        store.write(&text, now);
        assert!(!stale.exists());
        assert_eq!(
            store.bytes_written,
            (text.0.len() + text.1.len() + text.2.len()) as u64
        );
        assert!(text.1.starts_with("K,KXBTC15M-26NOV181845-45\nT,"));
        // Nothing new: a second collect writes nothing.
        let again = store.collect(&a, now);
        assert!(again.0.is_empty() && again.1.is_empty() && again.2.is_empty());
        let mut b = State::new();
        let mut reader = HistoryStore::new(dir.clone());
        let n = reader.load(&mut b, now);
        assert_eq!(n, 51 + 2 + 1 + 2);
        let restored: Vec<_> = b.brti.iter().cloned().collect();
        let original: Vec<_> = a.brti.iter().cloned().collect();
        // The saved run already ends in a gap marker, so none is added.
        assert_eq!(restored, original);
        assert_eq!(
            b.quote_series.iter().cloned().collect::<Vec<_>>(),
            a.quote_series.iter().cloned().collect::<Vec<_>>()
        );
        // Trade ids are not saved; every other field is.
        let without_id = |r: &State| {
            r.kalshi_trade_series
                .iter()
                .map(|t| KalshiTradeRec {
                    id: String::new(),
                    ..t.clone()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(without_id(&b), without_id(&a));
        assert_eq!(
            b.venue_series.iter().take(2).cloned().collect::<Vec<_>>(),
            a.venue_series.iter().cloned().collect::<Vec<_>>()
        );
        // get_snapshot views: one point per second plus the markers, and the quotes.
        let seconds: Vec<_> = b
            .benchmark_history
            .iter()
            .map(|p| (p.ts_ms, p.value, p.avg60))
            .collect();
        assert_eq!(seconds.len(), 10 + 1);
        assert_eq!(seconds[0], (now - 600_000, Some(62000.), Some(61990.)));
        assert_eq!(b.quote_history.len(), 2);
        assert_eq!(b.quote_history[0].bid_cents, Some(48.));
        // A run that ends in a value gets a closing gap marker.
        let mut d = State::new();
        d.brti.push(BrtiTick {
            ts_ms: now - 5000,
            value_e8: Some(1),
            avg60_e8: None,
        });
        let gapdir = test_dir("gap");
        let mut w = HistoryStore::new(gapdir.clone());
        let t = w.collect(&d, now);
        w.write(&t, now);
        let mut e = State::new();
        HistoryStore::new(gapdir).load(&mut e, now);
        assert_eq!(e.brti.len(), 2);
        assert_eq!(e.brti.back().unwrap().value_e8, None);
        // Records older than 24 h are not loaded.
        let mut c = State::new();
        assert_eq!(HistoryStore::new(dir).load(&mut c, now + RETAIN_MS), 0);
    }
    /// Stop, start, stop, start. The second start still reads a gap
    /// marker (BRTI, quotes, venues) across the first downtime instead of joining
    /// the two runs with a straight line.
    #[test]
    fn restart_gap_markers_are_written_and_survive_a_second_restart() {
        let t0 = 1_795_042_800_000 + 10 * 60_000;
        let dir = test_dir("restarts");
        let ticker = "KXBTC15M-26NOV181845-45";
        // Run 1: values up to t0.
        let mut a = State::new();
        for n in 0..10 {
            a.brti.push(BrtiTick {
                ts_ms: t0 - 2000 + n * 200,
                value_e8: Some(6_200_000_000_000 + n),
                avg60_e8: None,
            });
        }
        a.push_quote(
            ticker,
            t0 - 1000,
            Some((Some((4800, 100)), Some((4900, 100)))),
        );
        a.venue_series.push(VenueSample {
            ts_ms: t0 - 1000,
            venue: Venue::Gemini,
            bid: Some(1.),
            ask: Some(2.),
        });
        let mut w = HistoryStore::new(dir.clone());
        let text = w.collect(&a, i64::MAX / 2);
        w.write(&text, t0);
        // Run 2 starts 40 s later, writes its markers and new values.
        let t1 = t0 + 40_000;
        let mut b = State::new();
        let mut store = HistoryStore::new(dir.clone());
        store.load(&mut b, t1);
        for n in 0..5 {
            b.brti.push(BrtiTick {
                ts_ms: t1 + n * 200,
                value_e8: Some(6_210_000_000_000),
                avg60_e8: None,
            });
        }
        b.push_quote(ticker, t1 + 500, Some((Some((5000, 100)), None)));
        let text = store.collect(&b, t1 + 5000);
        assert!(text.0.contains(&format!("B,{},,\n", t0 - 200 + 1)));
        assert!(
            text.0
                .contains(&format!("Q,{},{ticker},,,,\n", t0 - 1000 + 1))
        );
        assert!(text.0.contains(&format!("V,{},gemini,,\n", t0 - 1000 + 1)));
        store.write(&text, t1 + 5000);
        // Run 3: the gap between run 1 and run 2 is still a gap.
        let mut c = State::new();
        HistoryStore::new(dir).load(&mut c, t1 + 60_000);
        let brti: Vec<_> = c.brti.iter().map(|t| (t.ts_ms, t.value_e8)).collect();
        let marker = brti.iter().position(|t| t.0 == t0 - 200 + 1).unwrap();
        assert_eq!(brti[marker].1, None);
        assert_eq!(brti[marker - 1], (t0 - 200, Some(6_200_000_000_009)));
        assert_eq!(brti[marker + 1], (t1, Some(6_210_000_000_000)));
        let quotes: Vec<_> = c
            .quote_series
            .iter()
            .map(|q| (q.ts_ms, q.yes_bid_e4))
            .collect();
        assert_eq!(
            &quotes[..3],
            &[
                (t0 - 1000, Some(4800)),
                (t0 - 1000 + 1, None),
                (t1 + 500, Some(5000))
            ]
        );
        // The get_snapshot one-second view carries the marker too.
        assert!(
            c.benchmark_history
                .iter()
                .any(|p| p.ts_ms == t0 - 200 + 1 && p.value.is_none())
        );
    }
    /// Completed Coinbase minutes are saved and read back, so the window
    /// volumes and the Coinbase candles exist right after a restart.
    #[test]
    fn coinbase_minutes_survive_a_restart() {
        let window = 1_795_043_700_000_i64;
        let mut a = State::new();
        for k in 0..20_i64 {
            let start = window - 600_000 + k * 60_000;
            let m = a.coinbase.minutes.minute_mut(start);
            if k != 3 {
                m.observe((start + 5, 1), 6_200_000 + k);
                m.observe((start + 50_000, 2), 6_200_100 + k);
                m.buy_e8 = 150_000_000;
                m.sell_e8 = 50_000_000;
                m.notional = 6_200_050 * 200_000_000;
            }
            // Minute 3 was covered without trades; minute 7 was half observed;
            // minute 19 is still open.
            m.complete = (k < 19).then_some(k != 7);
            m.observed_ms = if k == 7 { 30_000 } else { 60_000 };
        }
        let dir = test_dir("coinbase");
        let mut w = HistoryStore::new(dir.clone());
        let text = w.collect(&a, window + 400_000);
        assert_eq!(text.0.lines().filter(|l| l.starts_with("C,")).count(), 19);
        assert!(text.0.contains(&format!(
            "C,{},,,,,0,0,0,0,1,60000\n",
            window - 600_000 + 180_000
        )));
        w.write(&text, window + 400_000);
        // Nothing is written twice.
        assert!(!w.collect(&a, window + 401_000).0.contains("C,"));
        let mut b = State::new();
        HistoryStore::new(dir).load(&mut b, window + 500_000);
        for k in 0..19_i64 {
            let start = window - 600_000 + k * 60_000;
            assert_eq!(
                b.coinbase.minutes.minutes[&start],
                Minute {
                    open_key: (0, 0),
                    close_key: (0, 0),
                    ..a.coinbase.minutes.minutes[&start].clone()
                },
                "minute {k}"
            );
        }
        let now = window + 545_000;
        let v = b.coinbase_view(now, false);
        // Previous window: 10 minutes saved (one half observed), 5 not seen.
        assert_eq!(v.windows[1].trade_count, 18);
        assert!((v.windows[1].total_btc - 18.).abs() < 1e-9);
        assert!(!v.windows[1].complete);
        assert_eq!(v.windows[1].observed_ms, 9 * 60_000 + 30_000);
        // Current window: nine saved minutes; the tenth was open at the
        // shutdown, holds no trades and was not saved.
        assert_eq!(v.windows[0].observed_ms, 9 * 60_000);
        // A minute line from before observed_ms was saved counts the whole minute.
        let mut c = State::new();
        assert!(parse_line(
            &mut c,
            "C,1795084200000,6375000,6375100,6374900,6375050,100,200,1912530000,3,0",
            0
        ));
        assert_eq!(
            c.coinbase.minutes.minutes[&1_795_084_200_000].observed_ms,
            60_000
        );
        // The candles come from the same minutes.
        let bar = b.coinbase.minutes.bar(60, window - 600_000).unwrap();
        assert_eq!(
            (bar.open, bar.close, bar.volume_btc),
            (62000., 62001., Some(2.))
        );
        assert!((bar.vwap.unwrap() - 62000.5).abs() < 1e-9);
    }
    /// Coinbase trades are saved and read back, so the Flows tape survives a
    /// restart; their minutes come from the minute lines and are not counted twice.
    #[test]
    fn coinbase_trades_survive_a_restart_without_counting_minutes_twice() {
        let window = 1_795_043_700_000_i64;
        let mut a = State::new();
        // The run started before these minutes, so each is decided and saved.
        a.coinbase.update_minutes(window - 300_000);
        for k in 0..600_i64 {
            a.coinbase.trades.push(SpotTradeRec {
                ts_ms: window - 300_000 + k * 500,
                id: 900_000_000 + k as u64,
                price_c: 6_300_000 + k,
                size_e8: 1_000_000 + k,
                taker_buy: k % 3 == 0,
            });
        }
        a.coinbase.update_minutes(window + 10_000);
        let dir = test_dir("coinbase-trades");
        let mut w = HistoryStore::new(dir.clone());
        let text = w.collect(&a, window + 10_000);
        assert_eq!(text.2.lines().count(), 600);
        assert!(text.2.starts_with(&format!(
            "S,{},900000000,6300000,1000000,B\n",
            window - 300_000
        )));
        w.write(&text, window + 10_000);
        assert!(w.collect(&a, window + 11_000).2.is_empty());
        let mut b = State::new();
        HistoryStore::new(dir).load(&mut b, window + 20_000);
        assert_eq!(
            b.coinbase.trades.iter().cloned().collect::<Vec<_>>(),
            a.coinbase.trades.iter().cloned().collect::<Vec<_>>()
        );
        let minutes = b.coinbase.minutes.minutes.clone();
        b.coinbase.update_minutes(window + 20_000);
        for (start, m) in &minutes {
            assert_eq!(
                b.coinbase.minutes.minutes[start].count, m.count,
                "minute {start}"
            );
        }
        // The five saved minutes of the previous window hold 600 trades once.
        let v = b.coinbase_view(window + 20_000, false);
        assert_eq!(v.windows[1].trade_count, 600);
    }
    /// The app stops in the middle of a minute and starts
    /// again. The restart minute keeps its trades from before the restart, so
    /// the window totals, the saved trades and the minute's candle agree while
    /// the window is in progress and after it is saved.
    #[test]
    fn the_restart_minute_keeps_its_trades_from_before_the_restart() {
        use serde_json::json;
        let window = 1_795_084_200_000_i64; // 05:30 ET
        let restart = window + 5 * 60_000 + 24_200; // 05:35:24.2
        let minute = window + 5 * 60_000;
        let dir = test_dir("restart-minute");
        let rfc = |ms: i64| {
            chrono::DateTime::from_timestamp_millis(ms)
                .unwrap()
                .to_rfc3339()
        };
        let trade = |id: u64, ms: i64| {
            let price = format!("{}.{:02}", 63_700 + (id % 97), id % 100);
            let side = if id.is_multiple_of(3) { "buy" } else { "sell" };
            json!({"type":"match","trade_id":id,"time":rfc(ms),"product_id":"BTC-USD","size":"0.01000000","price":price,"side":side})
        };
        // Saved trades in [from, to), from the hour files on disk.
        let saved = |from: i64, to: i64| -> (u64, i64) {
            let mut n = 0;
            let mut size = 0;
            for e in fs::read_dir(&dir).unwrap().filter_map(Result::ok) {
                if !e.file_name().to_string_lossy().ends_with(".coinbase.log") {
                    continue;
                }
                for l in fs::read_to_string(e.path()).unwrap().lines() {
                    let f: Vec<&str> = l.split(',').collect();
                    let ts: i64 = f[1].parse().unwrap();
                    if ts >= from && ts < to {
                        n += 1;
                        size += f[4].parse::<i64>().unwrap();
                    }
                }
            }
            (n, size)
        };
        // One sampler second: fold, then write what is new.
        let tick = |s: &mut State, w: &mut HistoryStore, at: i64| {
            s.coinbase.update_minutes(at);
            let b = w.collect(s, at);
            w.write(&b, at);
        };
        // Run 1 from 05:29:00: subscribed, a trade every 500 ms.
        let mut a = State::new();
        let mut w = HistoryStore::new(dir.clone());
        a.coinbase_frame(&json!({"type":"last_match","trade_id":1000,"time":rfc(window - 61_000),"product_id":"BTC-USD","size":"1","price":"63700.00","side":"buy"}), window - 60_000);
        let mut id = 1001_u64;
        let mut ts = window - 60_000 + 250;
        let mut second = window - 60_000;
        while second + 1000 <= restart {
            while ts < second + 1000 {
                a.coinbase_frame(&trade(id, ts), ts + 20);
                id += 1;
                ts += 500;
            }
            second += 1000;
            tick(&mut a, &mut w, second);
        }
        // The last write was at 05:35:24.0; the trade at 05:35:24.25 is lost
        // with the shutdown, and so is one in the restart gap.
        drop(w);
        // Run 2 starts 0.6 s later.
        let back = restart + 600;
        let mut b = State::new();
        let mut w = HistoryStore::new(dir.clone());
        w.load(&mut b, back);
        let lost = 2;
        b.coinbase_frame(&json!({"type":"last_match","trade_id":id + lost - 1,"time":rfc(back - 100),"product_id":"BTC-USD","size":"1","price":"63700.00","side":"buy"}), back);
        id += lost;
        ts = back + 250;
        let mut second = back;
        let check = |s: &State, at: i64, start: i64, k: usize| {
            let v = s.coinbase_view(at, false);
            let (n, size) = saved(start, start + 900_000);
            assert_eq!(v.windows[k].start_ms, start);
            assert_eq!(v.windows[k].trade_count, n, "trades at {at}");
            assert!(
                (v.windows[k].total_btc - size as f64 / 1e8).abs() < 1e-9,
                "BTC at {at}"
            );
            v
        };
        while second < window + 900_000 + 6_000 {
            while ts < second + 1000 {
                b.coinbase_frame(&trade(id, ts), ts + 20);
                id += 1;
                ts += 500;
            }
            second += 1000;
            tick(&mut b, &mut w, second);
            if second == back + 30_000 {
                // In progress: the volume card's window equals the saved trades,
                // and so does the trade series the tape is built from.
                check(&b, second, window, 0);
                let tape = b
                    .coinbase
                    .trades
                    .iter()
                    .filter(|t| t.ts_ms >= window && t.ts_ms < second)
                    .count() as u64;
                assert_eq!(tape, saved(window, window + 900_000).0);
                // The restart minute's candle opens at its first trade before
                // the restart and holds every trade of the minute.
                // Trade 1721 at 05:35:00.25 (the 721st of run 1) is $63,772.21.
                let bar = b.coinbase.minutes.bar(60, minute).unwrap();
                assert!((bar.open - 63_772.21).abs() < 1e-9, "open {}", bar.open);
                assert_eq!(bar.trades, saved(minute, minute + 60_000).0);
                let size = saved(minute, minute + 60_000).1;
                assert!((bar.volume_btc.unwrap() - size as f64 / 1e8).abs() < 1e-9);
            }
        }
        // After the close every minute of the window is saved; the restart
        // minute is incomplete and observed except for the downtime.
        let v = check(&b, second, window, 1);
        assert!(!v.windows[1].complete);
        let row = &b.coinbase.minutes.minutes[&minute];
        assert_eq!(row.complete, Some(false));
        let pre = 23_750 + 1; // to the last saved trade, 05:35:23.75
        let post = minute + 60_000 - back;
        assert_eq!(row.observed_ms, pre + post);
        assert_eq!(v.windows[1].observed_ms, 14 * 60_000 + pre + post);
        drop(w);
        // Run 3 reads the window back from the minute lines alone.
        let mut c = State::new();
        HistoryStore::new(dir.clone()).load(&mut c, second + 2000);
        check(&c, second + 2000, window, 1);
        assert_eq!(
            c.coinbase_view(second + 2000, false).windows[1].observed_ms,
            14 * 60_000 + pre + post
        );
    }
    #[test]
    fn hour_names_round_trip() {
        let hour = 1_795_042_800_000 - 1_795_042_800_000 % HOUR_MS;
        assert_eq!(
            hour_of(&file_name(hour, Kind::Main)),
            Some((hour, Kind::Main))
        );
        assert_eq!(
            hour_of(&file_name(hour, Kind::Trades)),
            Some((hour, Kind::Trades))
        );
        assert_eq!(
            hour_of(&file_name(hour, Kind::Coinbase)),
            Some((hour, Kind::Coinbase))
        );
        assert_eq!(hour_of("notes.txt"), None);
    }
}
