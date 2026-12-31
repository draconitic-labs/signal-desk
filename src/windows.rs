//! Previous BTC windows (S14) and window landmarks: the BRTI and its distance
//! from the strike at the halfway mark, and the opening Kalshi quote profile.
use crate::{State, fixed, reference, timestamp};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Rows kept and sent.
pub(crate) const WINDOW_ROWS: usize = 24;
const OPENING_SECONDS: usize = 60;
const HALFWAY_MS: i64 = 450_000;

fn round(x: f64, digits: i32) -> f64 {
    let p = 10_f64.powi(digits);
    (x * p).round() / p
}

/// One settled KXBTC15M window, values exactly as Kalshi reports them (1e-8 USD).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settled {
    pub ticker: String,
    pub open_ms: i64,
    pub close_ms: i64,
    pub strike_e8: Option<i64>,
    pub settlement_e8: Option<i64>,
    pub result: Option<String>,
    pub status: String,
    /// "rest_list" (`/markets?status=settled`) or "rest_detail" (`/markets/{ticker}`).
    pub source: &'static str,
}

/// Parses one market object from Kalshi REST; None unless it is a KXBTC15M
/// window with a posted expiration value.
pub(crate) fn parse_settled(v: &Value, source: &'static str) -> Option<Settled> {
    let ticker = v["ticker"]
        .as_str()
        .filter(|t| t.starts_with("KXBTC15M-"))?;
    let settlement_e8 = fixed(&v["expiration_value"], 8).filter(|_| v["expiration_value"] != "")?;
    Some(Settled {
        ticker: ticker.into(),
        open_ms: timestamp(&v["open_time"])?,
        close_ms: timestamp(&v["close_time"])?,
        strike_e8: fixed(&v["custom_strike"]["floor_strike"], 8)
            .or_else(|| fixed(&v["floor_strike"], 8)),
        settlement_e8: Some(settlement_e8),
        result: v["result"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        status: v["status"].as_str().unwrap_or("").into(),
        source,
    })
}

#[derive(Default)]
pub(crate) struct PreviousWindows {
    rows: BTreeMap<i64, Settled>,
    pub rest_ok_ms: Option<i64>,
    pub rest_error: Option<String>,
    pub rest_attempt_ms: i64,
}
impl PreviousWindows {
    pub(crate) fn upsert(&mut self, row: Settled) {
        // A list row never replaces a detail row for the same window unless it
        // carries something the detail did not.
        match self.rows.get(&row.close_ms) {
            Some(old) if old == &row => {}
            _ => {
                self.rows.insert(row.close_ms, row);
            }
        }
        while self.rows.len() > WINDOW_ROWS {
            self.rows.pop_first();
        }
    }
    /// Ingests a `/markets?series_ticker=KXBTC15M&status=settled` reply.
    pub(crate) fn ingest_list(&mut self, v: &Value, received_ms: i64) -> usize {
        let mut n = 0;
        for m in v["markets"].as_array().into_iter().flatten() {
            if let Some(row) = parse_settled(m, "rest_list") {
                self.upsert(row);
                n += 1;
            }
        }
        self.rest_ok_ms = Some(received_ms);
        self.rest_error = None;
        n
    }
    pub(crate) fn newest_close(&self) -> Option<i64> {
        self.rows.keys().next_back().copied()
    }
    pub(crate) fn strike_for_close(&self, close_ms: i64) -> Option<f64> {
        self.rows
            .get(&close_ms)
            .and_then(|r| r.strike_e8)
            .map(|s| s as f64 / 1e8)
    }
    /// The section: newest first, each with its move, the move against the
    /// typical move for its UTC block and day type, and its decile.
    pub(crate) fn section(&self) -> Value {
        let r = reference::get();
        let rows: Vec<Value> = self.rows.values().rev().map(row_json).collect();
        let newest = self
            .rows
            .values()
            .next_back()
            .and_then(|w| Some((w, move_of(w)?)));
        let flip = newest.and_then(|(w, m)| {
            let d = r.decile(m.abs_log_bp);
            let (rate, n) = r.flip(d)?;
            Some(json!({
                "ticker": w.ticker,
                "decile": d,
                "flip_rate": rate,
                "n": n,
                "overall_flip_rate": r.flip_overall,
                "overall_n": r.flip_pairs,
                "source": "data/static-tables.json flip_rate_by_prev_move_decile.btc (2026-09-02 to 2026-11-09)",
            }))
        });
        json!({
            "count": rows.len(),
            "windows": rows,
            "previous_decile_flip": flip,
            "decile_edges_bp": r.decile_edges,
            "rest_ok_ms": self.rest_ok_ms,
            "rest_error": self.rest_error,
        })
    }
}

/// Move arithmetic of one settled window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Move {
    pub move_usd: f64,
    pub move_bp: f64,
    pub abs_log_bp: f64,
}
pub(crate) fn move_of(w: &Settled) -> Option<Move> {
    let (s, e) = (w.strike_e8?, w.settlement_e8?);
    if s <= 0 || e <= 0 {
        return None;
    }
    let strike = s as f64 / 1e8;
    let diff = (e - s) as f64 / 1e8;
    Some(Move {
        move_usd: diff,
        move_bp: diff / strike * 1e4,
        abs_log_bp: ((e as f64) / (s as f64)).ln().abs() * 1e4,
    })
}
fn row_json(w: &Settled) -> Value {
    let r = reference::get();
    let m = move_of(w);
    let typical = r.typical_block(w.open_ms);
    let sd = r.sd_15m(w.close_ms);
    let ratio = m
        .as_ref()
        .zip(sd.as_ref())
        .filter(|(_, s)| s.sd_bp > 0.)
        // Unrounded: the Windows strip prints it to one decimal, and a value
        // rounded here first could print one tenth off.
        .map(|(m, s)| m.move_bp / s.sd_bp);
    json!({
        "ticker": w.ticker,
        "open_ms": w.open_ms,
        "close_ms": w.close_ms,
        "strike": w.strike_e8.map(|s| s as f64 / 1e8),
        "settlement": w.settlement_e8.map(|s| s as f64 / 1e8),
        "result": w.result,
        "status": w.status,
        "source": w.source,
        "move_usd": m.as_ref().map(|m| round(m.move_usd, 8)),
        "move_bp": m.as_ref().map(|m| round(m.move_bp, 3)),
        "utc_block": reference::utc_block(w.open_ms),
        "day_type": reference::day_type(w.open_ms),
        "typical_median_bp": typical.as_ref().map(|t| t.median_bp),
        "typical_n": typical.as_ref().map(|t| t.n),
        "sd_bp": sd.as_ref().map(|s| s.sd_bp),
        "sd_n": sd.as_ref().map(|s| s.n),
        "sd_utc_block": sd.as_ref().map(|s| s.utc_block.clone()),
        "sd_day_type": sd.as_ref().map(|s| s.day_type.clone()),
        "move_over_sd": ratio,
        "abs_log_move_bp": m.as_ref().map(|m| round(m.abs_log_bp, 3)),
        "decile": m.as_ref().map(|m| r.decile(m.abs_log_bp)),
    })
}

/// One second of the opening profile: the bound market's best YES bid and ask
/// (1e-4 USD) at the middle of the second, when its book was synced and current.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Slot {
    pub sampled_ms: i64,
    pub bid_e4: Option<i64>,
    pub ask_e4: Option<i64>,
    /// "live" (sampled from the book) or "history" (the 1 s quote series).
    pub source: &'static str,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Halfway {
    pub at_ms: i64,
    pub tick_ms: i64,
    pub brti: f64,
    pub strike: Option<f64>,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Marks {
    pub ticker: String,
    pub open_ms: i64,
    pub close_ms: i64,
    pub halfway: Option<Halfway>,
    pub slots: Vec<Option<Slot>>,
}
impl Marks {
    fn new(ticker: &str, open_ms: i64, close_ms: i64) -> Self {
        Self {
            ticker: ticker.into(),
            open_ms,
            close_ms,
            halfway: None,
            slots: vec![None; OPENING_SECONDS],
        }
    }
    fn json(&self) -> Value {
        let cents = |e4: Option<i64>| e4.map(|p| p as f64 / 100.);
        let mut bid = Vec::new();
        let mut ask = Vec::new();
        let mut spread = Vec::new();
        let mut two_sided = Vec::new();
        let mut sampled = 0;
        let mut two = 0;
        let mut first_two = None;
        for (k, s) in self.slots.iter().enumerate() {
            let both = s.as_ref().map(|s| s.bid_e4.is_some() && s.ask_e4.is_some());
            bid.push(s.as_ref().and_then(|s| cents(s.bid_e4)));
            ask.push(s.as_ref().and_then(|s| cents(s.ask_e4)));
            spread.push(
                s.as_ref()
                    .and_then(|s| s.bid_e4.zip(s.ask_e4).map(|(b, a)| (a - b) as f64 / 100.)),
            );
            two_sided.push(both);
            if s.is_some() {
                sampled += 1;
            }
            if both == Some(true) {
                two += 1;
                first_two.get_or_insert(k);
            }
        }
        let halfway = self.halfway.as_ref().map(|h| {
            let d = h.strike.map(|s| h.brti - s);
            json!({
                "at_ms": h.at_ms,
                "tick_ms": h.tick_ms,
                "brti": h.brti,
                "strike": h.strike,
                "distance_usd": d.map(|d| round(d, 8)),
                "distance_bp": d.zip(h.strike).filter(|(_, s)| *s > 0.).map(|(d, s)| round(d / s * 1e4, 3)),
            })
        });
        json!({
            "ticker": self.ticker,
            "open_ms": self.open_ms,
            "close_ms": self.close_ms,
            "halfway": halfway,
            "opening": {
                "seconds": OPENING_SECONDS,
                "yes_bid": bid,
                "yes_ask": ask,
                "spread": spread,
                "two_sided": two_sided,
                "sampled": sampled,
                "two_sided_count": two,
                "first_two_sided_s": first_two,
                "history_filled": self.slots.iter().flatten().filter(|s| s.source == "history").count(),
            },
        })
    }
}
#[derive(Default)]
pub(crate) struct Landmarks {
    pub current: Option<Marks>,
    pub previous: Option<Marks>,
}
impl Landmarks {
    pub(crate) fn section(&self) -> Value {
        json!({
            "current": self.current.as_ref().map(Marks::json),
            "previous": self.previous.as_ref().map(Marks::json),
        })
    }
}

impl State {
    /// The latest 1-second-aligned BRTI at or before `at_ms` once a tick at or
    /// after it has arrived (so the value cannot change later); within 2 s.
    fn halfway_tick(&self, at_ms: i64) -> Option<(i64, f64)> {
        let mut seen_after = false;
        for t in self.brti.iter().rev() {
            if t.ts_ms >= at_ms {
                seen_after = true;
            }
            if t.ts_ms <= at_ms {
                if !seen_after {
                    return None;
                }
                let v = t.value_e8?;
                return (at_ms - t.ts_ms <= 2000).then(|| (t.ts_ms, v as f64 / 1e8));
            }
        }
        None
    }
    /// Fills empty opening seconds that have passed from the 1 s quote series.
    /// Only seconds that have fully passed are filled, so a second still in
    /// progress (a start just after the close) is sampled live.
    fn backfill_opening(&self, marks: &mut Marks, now: i64) {
        let end = marks.open_ms + OPENING_SECONDS as i64 * 1000;
        for q in self.quote_series.iter().rev() {
            if q.ts_ms < marks.open_ms {
                break;
            }
            if q.ts_ms >= end || *q.ticker != *marks.ticker {
                continue;
            }
            let k = ((q.ts_ms - marks.open_ms) / 1000) as usize;
            if marks.open_ms + (k as i64 + 1) * 1000 <= now && marks.slots[k].is_none() {
                marks.slots[k] = Some(Slot {
                    sampled_ms: q.ts_ms,
                    bid_e4: q.yes_bid_e4,
                    ask_e4: q.yes_ask_e4,
                    source: "history",
                });
            }
        }
    }
    fn fill_halfway(&self, marks: &mut Marks, strike: Option<f64>) {
        if marks.halfway.is_none()
            && let Some((tick_ms, brti)) = self.halfway_tick(marks.open_ms + HALFWAY_MS)
        {
            marks.halfway = Some(Halfway {
                at_ms: marks.open_ms + HALFWAY_MS,
                tick_ms,
                brti,
                strike,
            });
        }
    }
    /// Runs on the landmark sampler (every 200 ms): rotates the marks at a new
    /// window, samples the opening second and records the halfway BRTI.
    pub(crate) fn sample_landmarks(&mut self, now: i64) {
        let Some(m) = self.market.as_ref() else {
            return;
        };
        let (ticker, open, close, strike) = (m.ticker.clone(), m.open_ms, m.close_ms, m.strike);
        let mut marks = std::mem::take(&mut self.desk.marks);
        if marks.current.as_ref().is_none_or(|c| c.ticker != ticker) {
            let old = marks.current.take();
            marks.previous = match old {
                Some(o) if o.close_ms <= open => Some(o),
                _ => marks.previous.take().filter(|p| p.close_ms <= open),
            };
            let mut cur = Marks::new(&ticker, open, close);
            self.backfill_opening(&mut cur, now);
            if marks.previous.as_ref().is_none_or(|p| p.close_ms != open) {
                // Start-up: rebuild the window before from the restored series.
                let prev_ticker = self
                    .quote_series
                    .iter()
                    .rev()
                    .find(|q| q.ts_ms >= open - 900_000 && q.ts_ms < open && !q.ticker.is_empty())
                    .map(|q| q.ticker.to_string())
                    .or_else(|| {
                        self.previous
                            .as_ref()
                            .filter(|p| p.close_ms == open)
                            .map(|p| p.ticker.clone())
                    });
                if let Some(pt) = prev_ticker {
                    let mut prev = Marks::new(&pt, open - 900_000, open);
                    self.backfill_opening(&mut prev, now);
                    let ps = self
                        .previous
                        .as_ref()
                        .filter(|p| p.close_ms == open)
                        .and_then(|p| p.strike)
                        .or_else(|| self.desk.windows.strike_for_close(open));
                    self.fill_halfway(&mut prev, ps);
                    marks.previous = Some(prev);
                }
            }
            marks.current = Some(cur);
        }
        let valid =
            self.current(now) && self.source_is_live("kalshi", now, 10_000) && self.book.synced;
        if let Some(cur) = marks.current.as_mut() {
            // Each second is sampled from its middle (the first pass at or after
            // +500 ms), so second 0 is read after the new book has arrived.
            let into = now - cur.open_ms;
            let k = into.div_euclid(1000);
            if (0..OPENING_SECONDS as i64).contains(&k)
                && into.rem_euclid(1000) >= 500
                && cur.slots[k as usize].is_none()
            {
                let (bid, ask) = if valid {
                    (
                        self.book.bids.last_key_value().map(|(p, _)| *p),
                        self.book.asks.first_key_value().map(|(p, _)| *p),
                    )
                } else {
                    (None, None)
                };
                cur.slots[k as usize] = Some(Slot {
                    sampled_ms: now,
                    bid_e4: bid,
                    ask_e4: ask,
                    source: "live",
                });
            }
            self.fill_halfway(cur, strike);
        }
        self.desk.marks = marks;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn market(
        ticker: &str,
        open: &str,
        close: &str,
        strike: &str,
        settle: &str,
        result: &str,
    ) -> Value {
        json!({"ticker": ticker, "event_ticker": ticker.rsplit_once('-').unwrap().0, "open_time": open, "close_time": close,
               "floor_strike": strike.parse::<f64>().unwrap(), "expiration_value": settle, "result": result, "status": "finalized",
               "custom_strike": {"round_digits": "2"}})
    }

    #[test]
    fn previous_window_move_arithmetic_sd_ratio_and_decile() {
        // Three rows from the 2026-11-19 00:41Z REST reply (research/kalshi-probes.md shape).
        let reply = json!({"markets": [
            market("KXBTC15M-26NOV181930-30", "2026-11-19T00:15:00Z", "2026-11-19T00:30:00Z", "62749.83", "62812.54", "yes"),
            market("KXBTC15M-26NOV181915-15", "2026-11-19T00:00:00Z", "2026-11-19T00:15:00Z", "63003.38", "62749.83", "no"),
            market("KXBTC15M-26NOV181900-00", "2026-11-18T23:45:00Z", "2026-11-19T00:00:00Z", "62983.33", "63003.38", "yes"),
            // Not a BTC 15m window, or not settled: skipped.
            market("KXETH15M-26NOV181930-30", "2026-11-19T00:15:00Z", "2026-11-19T00:30:00Z", "1776.73", "1780.00", "yes"),
            json!({"ticker": "KXBTC15M-26NOV181945-45", "open_time": "2026-11-19T00:30:00Z", "close_time": "2026-11-19T00:45:00Z", "floor_strike": 62812.54, "expiration_value": "", "result": ""}),
        ]});
        let mut w = PreviousWindows::default();
        assert_eq!(w.ingest_list(&reply, 1), 3);
        let s = w.section();
        assert_eq!(s["count"], 3);
        let r0 = &s["windows"][0];
        assert_eq!(r0["ticker"], "KXBTC15M-26NOV181930-30");
        assert_eq!(r0["move_usd"], 62.71);
        // 62.71 / 62749.83 × 10⁴ = 9.9936… bp.
        assert_eq!(r0["move_bp"], 9.994);
        // Thursday 00:15Z: block 00-04, weekday median 10.06 bp.
        assert_eq!(r0["utc_block"], "00-04");
        assert_eq!(r0["day_type"], "weekday");
        assert_eq!(r0["typical_median_bp"], 10.06);
        // Closes 00:30Z Thursday (Wednesday evening in New York): block 00-04,
        // weekday, sd 17.2 bp; 9.9936 / 17.2 = 0.5810, unrounded.
        assert_eq!(r0["sd_bp"], 17.2);
        assert_eq!(r0["sd_day_type"], "weekday");
        let ratio = |r: &Value| r["move_over_sd"].as_f64().unwrap();
        assert!((ratio(r0) - 62.71 / 62749.83 * 1e4 / 17.2).abs() < 1e-12);
        // |ln(62812.54 / 62749.83)| × 10⁴ = 9.9886 bp → decile 6 (7.52–10.00).
        assert_eq!(r0["abs_log_move_bp"], 9.989);
        assert_eq!(r0["decile"], 6);
        let r1 = &s["windows"][1];
        assert_eq!(r1["move_usd"], -253.55);
        assert_eq!(r1["move_bp"], -40.244);
        assert_eq!(r1["decile"], 10);
        assert!((ratio(r1) + 253.55 / 63003.38 * 1e4 / 17.2).abs() < 1e-12);
        // 35.16 / 63512.97 × 10⁴ = 5.536 bp over sd 15.8
        // (04-08 weekday) is 0.3504, which prints +0.4 at one decimal; the
        // value rounded to 0.350 first printed +0.3.
        let mut v4 = PreviousWindows::default();
        v4.ingest_list(
            &json!({"markets": [market("KXBTC15M-26NOV190245-45", "2026-11-19T07:30:00Z", "2026-11-19T07:45:00Z", "63512.97", "63548.13", "yes")]}),
            1,
        );
        let x = ratio(&v4.section()["windows"][0]);
        assert_eq!(v4.section()["windows"][0]["sd_bp"], 15.8);
        assert!((x - 35.16 / 63512.97 * 1e4 / 15.8).abs() < 1e-12);
        assert!(x > 0.35, "{x}");
        // 23:45Z on Wednesday is block 20-24 weekday, median 7.06.
        assert_eq!(s["windows"][2]["typical_median_bp"], 7.06);
        assert_eq!(s["windows"][2]["move_usd"], 20.05);
        // The flip reference belongs to the newest window's decile.
        assert_eq!(
            s["previous_decile_flip"]["ticker"],
            "KXBTC15M-26NOV181930-30"
        );
        assert_eq!(s["previous_decile_flip"]["decile"], 6);
        assert_eq!(s["previous_decile_flip"]["flip_rate"], 0.518);
        assert_eq!(s["previous_decile_flip"]["n"], 643);
    }

    #[test]
    fn previous_windows_keep_the_newest_24_and_detail_upserts() {
        let mut w = PreviousWindows::default();
        let base = 1_795_000_500_000_i64;
        for k in 0..30 {
            w.upsert(Settled {
                ticker: format!("KXBTC15M-T{k}"),
                open_ms: base + k * 900_000,
                close_ms: base + (k + 1) * 900_000,
                strike_e8: Some(6_000_000_000_000),
                settlement_e8: Some(6_000_100_000_000),
                result: Some("yes".into()),
                status: "finalized".into(),
                source: "rest_list",
            });
        }
        let s = w.section();
        assert_eq!(s["count"], WINDOW_ROWS);
        assert_eq!(s["windows"][0]["ticker"], "KXBTC15M-T29");
        assert_eq!(s["windows"][23]["ticker"], "KXBTC15M-T6");
        assert_eq!(s["windows"][0]["move_usd"], 1.0);
        assert_eq!(w.newest_close(), Some(base + 30 * 900_000));
    }

    #[test]
    fn landmarks_sample_opening_seconds_halfway_and_rotate() {
        use crate::{Market, series::BrtiTick};
        let open = 1_795_043_700_000_i64;
        let mut s = State::new();
        let m = |t: &str, o: i64| Market {
            ticker: t.into(),
            open_ms: o,
            close_ms: o + 900_000,
            strike: Some(62000.0),
            status: "active".into(),
            selection_state: "current".into(),
            ..Market::default()
        };
        s.market = Some(m("KXBTC15M-A", open));
        // A synced two-sided book: bid 0.45, ask 0.47 (1e-4 USD units).
        s.book.bids.insert(4500, 100);
        s.book.asks.insert(4700, 100);
        s.book.synced = true;
        s.source("kalshi").state = "live".into();
        for k in 0..70_i64 {
            // Passes at +100 ms are before the middle of the second and sample nothing.
            s.sample_landmarks(open + k * 1000 + 100);
            let now = open + k * 1000 + 600;
            s.source("kalshi").received_ms = Some(now);
            s.sample_landmarks(now);
        }
        let cur = s.desk.marks.current.as_ref().unwrap();
        assert!(cur.slots.iter().all(|x| {
            x.as_ref()
                .is_some_and(|x| x.bid_e4 == Some(4500) && x.ask_e4 == Some(4700))
        }));
        let j = s.desk.marks.section();
        assert_eq!(j["current"]["opening"]["spread"][0], 2.0);
        assert_eq!(j["current"]["opening"]["two_sided_count"], 60);
        assert_eq!(j["current"]["opening"]["first_two_sided_s"], 0);
        assert!(j["current"]["halfway"].is_null());
        // BRTI ticks at 5 Hz around the halfway mark.
        let half = open + 450_000;
        for k in -10..=0_i64 {
            s.brti.push(BrtiTick {
                ts_ms: half + k * 200,
                value_e8: Some(6_210_000_000_000 + k * 1_000_000),
                avg60_e8: None,
            });
        }
        s.sample_landmarks(half + 50);
        assert!(s.desk.marks.current.as_ref().unwrap().halfway.is_some());
        let j = s.desk.marks.section();
        assert_eq!(j["current"]["halfway"]["brti"], 62100.0);
        assert_eq!(j["current"]["halfway"]["tick_ms"], half);
        assert_eq!(j["current"]["halfway"]["distance_usd"], 100.0);
        assert_eq!(j["current"]["halfway"]["distance_bp"], 16.129);
        // Rollover: the next market rotates current into previous. The empty
        // quote row the rollover writes does not fill second 0 in advance.
        s.market = Some(m("KXBTC15M-B", open + 900_000));
        s.push_quote("KXBTC15M-B", open + 900_000 + 1, None);
        s.book.synced = false;
        s.sample_landmarks(open + 900_000 + 30);
        assert_eq!(s.desk.marks.section()["current"]["opening"]["sampled"], 0);
        s.sample_landmarks(open + 900_000 + 520);
        let j = s.desk.marks.section();
        assert_eq!(j["previous"]["ticker"], "KXBTC15M-A");
        assert_eq!(j["current"]["ticker"], "KXBTC15M-B");
        assert_eq!(j["current"]["opening"]["two_sided"][0], false);
        assert_eq!(j["current"]["opening"]["sampled"], 1);
        assert!(j["current"]["opening"]["two_sided"][1].is_null());
    }
}
