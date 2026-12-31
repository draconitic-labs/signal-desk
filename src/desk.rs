//! Package B2b sections for `get_delta`: other Kalshi markets (S13), previous
//! windows (S14), time of day and live volatility (S15), the calendar (S7) and
//! window landmarks. Holds their state, the REST task that discovers markets
//! and settlements, and the landmark sampler.
use crate::kalshi_more::{
    self, LADDERS, MACROS, More, WINDOW_MS, grid_close, hour_close, hourly_event, parse_mkt,
};
use crate::windows::{Landmarks, PreviousWindows, Settled};
use crate::{Engine, State, now_ms, reference, series_ticker};
use serde_json::{Value, json};
use tokio::time::{Duration, Instant, sleep_until};

const REST: &str = "https://external-api.kalshi.com/trade-api/v2/markets";
/// Spacing between this task's REST reads, and the hold after HTTP 429.
const REST_SPACING: Duration = Duration::from_millis(750);
const REST_HOLD_429: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(crate) struct Desk {
    pub more: More,
    pub windows: PreviousWindows,
    pub marks: Landmarks,
    /// Realized volatility (15 and 60 minutes) and the second it was computed in.
    rv: Option<(i64, Value, Value)>,
}

fn round(x: f64, digits: i32) -> f64 {
    let p = 10_f64.powi(digits);
    (x * p).round() / p
}

pub(crate) async fn run(engine: Engine) {
    tokio::join!(rest(engine.clone()), sampler(engine));
}

/// Every 200 ms: opening-second and halfway landmarks, and dropping markets of
/// windows that have closed. Every 10 s: the diagnostics copy the section shows.
async fn sampler(engine: Engine) {
    let mut shown = i64::MIN / 2;
    while !engine.stopped() {
        engine.with_state(|s| {
            let now = now_ms();
            s.sample_landmarks(now);
            s.desk.more.prune(grid_close(now));
            if now - shown >= 10_000 {
                shown = now;
                s.desk.more.diag_shown = s.desk.more.diag.clone();
            }
        });
        engine.pause(200).await;
    }
}

/// Paced, paginated reads of Kalshi's public `/markets` endpoint.
struct Rest {
    client: reqwest::Client,
    next: Instant,
}
impl Rest {
    async fn page(&self, query: &[(&str, &str)]) -> Result<Value, (String, bool)> {
        let r = self
            .client
            .get(REST)
            .query(query)
            .send()
            .await
            .map_err(|e| (format!("request failed: {}", e.without_url()), false))?;
        let status = r.status();
        if !status.is_success() {
            return Err((format!("HTTP {status}"), status.as_u16() == 429));
        }
        r.json()
            .await
            .map_err(|e| (format!("body: {}", e.without_url()), false))
    }
    /// Markets for `query`, following the cursor for up to `pages` pages.
    async fn markets(
        &mut self,
        engine: &Engine,
        query: &[(&str, &str)],
        pages: usize,
    ) -> Option<Vec<Value>> {
        let mut out = Vec::new();
        let mut cursor = String::new();
        for _ in 0..pages {
            sleep_until(self.next).await;
            self.next = Instant::now() + REST_SPACING;
            let mut q = query.to_vec();
            if !cursor.is_empty() {
                q.push(("cursor", &cursor));
            }
            let r = self.page(&q).await;
            engine.with_state(|s| {
                let d = &mut s.desk.more.diag;
                d.rest_requests += 1;
                if let Err((e, _)) = &r {
                    d.rest_errors += 1;
                    d.last_rest_error = Some(e.clone());
                }
            });
            let v = match r {
                Ok(v) => v,
                Err((_, limited)) => {
                    if limited {
                        self.next = Instant::now() + REST_HOLD_429;
                    }
                    return None;
                }
            };
            out.extend(v["markets"].as_array().cloned().unwrap_or_default());
            match v["cursor"].as_str().filter(|c| !c.is_empty()) {
                Some(c) => cursor = c.to_owned(),
                None => return Some(out),
            }
        }
        Some(out)
    }
}

/// Whether a read is due: never succeeded and last tried `retry_ms` ago, or
/// succeeded more than `refresh_ms` ago.
fn due(f: Option<&kalshi_more::Fetch>, now: i64, retry_ms: i64, refresh_ms: i64) -> bool {
    match f {
        None => true,
        Some(f) => match f.ok_ms {
            None => now - f.attempt_ms >= retry_ms,
            Some(ok) => now - ok >= refresh_ms && now - f.attempt_ms >= retry_ms,
        },
    }
}

async fn rest(engine: Engine) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
    else {
        return;
    };
    let mut rest = Rest {
        client,
        next: Instant::now(),
    };
    let started = now_ms();
    while !engine.stopped() {
        let now = now_ms();
        let close = grid_close(now);
        let prev = close - WINDOW_MS;

        // Previous BTC windows: the settled list at start (and again while it
        // lacks the window that closed at the current open); the bound market's
        // predecessor, read by detail in the metadata task, is folded in when
        // it settles, and each closed window's read below adds its row.
        let windows_due = engine.with_state(|s| {
            if let Some(p) = s.previous.as_ref()
                && let Some(e) = p.expiration_value
            {
                let e8 = |x: f64| (x * 1e8).round() as i64;
                s.desk.windows.upsert(Settled {
                    ticker: p.ticker.clone(),
                    open_ms: p.close_ms - WINDOW_MS,
                    close_ms: p.close_ms,
                    strike_e8: p.strike.map(e8),
                    settlement_e8: Some(e8(e)),
                    result: p.result.clone(),
                    status: p.status.clone(),
                    source: "rest_detail",
                });
            }
            let w = &mut s.desk.windows;
            let empty = w.newest_close().is_none();
            let behind = w.newest_close().is_none_or(|c| c < prev) && now >= prev + 40_000;
            let due = (empty || behind) && now - w.rest_attempt_ms >= 30_000;
            if due {
                w.rest_attempt_ms = now;
            }
            due
        });
        if windows_due {
            let r = rest
                .markets(
                    &engine,
                    &[
                        ("series_ticker", "KXBTC15M"),
                        ("status", "settled"),
                        ("limit", "30"),
                    ],
                    1,
                )
                .await;
            engine.with_state(|s| match r {
                Some(list) => {
                    s.desk
                        .windows
                        .ingest_list(&json!({ "markets": list }), now_ms());
                }
                None => s.desk.windows.rest_error = s.desk.more.diag.last_rest_error.clone(),
            });
        }

        // Ladders: the hourly event closing at or after the window close, and
        // the one after it from two minutes before that close; re-read every 15 min.
        let h = hour_close(close);
        for series in LADDERS {
            for c in [h, h + 3_600_000] {
                if c != h && now < h - 120_000 {
                    continue;
                }
                let go = engine.with_state(|s| {
                    let reads = &mut s.desk.more.reads;
                    let go = due(reads.get(&(series, c)), now, 15_000, 900_000);
                    if go {
                        reads.entry((series, c)).or_default().attempt_ms = now;
                    }
                    go
                });
                if !go {
                    continue;
                }
                let event = hourly_event(series, c);
                let Some(list) = rest
                    .markets(&engine, &[("event_ticker", &event), ("limit", "1000")], 1)
                    .await
                else {
                    continue;
                };
                let mut mk: Vec<_> = list.iter().filter_map(parse_mkt).collect();
                let mut raw = list;
                let mut at = c;
                if mk.is_empty() && c == h {
                    // No event under the hourly name: the next open event of the series.
                    if let Some(open) = rest
                        .markets(
                            &engine,
                            &[
                                ("series_ticker", series),
                                ("status", "open"),
                                ("limit", "1000"),
                            ],
                            1,
                        )
                        .await
                    {
                        let all: Vec<_> = open.iter().filter_map(parse_mkt).collect();
                        if let Some(first) =
                            all.iter().map(|m| m.close_ms).filter(|t| *t >= close).min()
                        {
                            at = first;
                            mk = all.into_iter().filter(|m| m.close_ms == first).collect();
                            raw = open;
                        }
                    }
                }
                engine.with_state(|s| {
                    let received = now_ms();
                    s.desk
                        .more
                        .put_markets(series, at, mk, &raw, received, true);
                    s.desk.more.reads.entry((series, c)).or_default().ok_ms = Some(received);
                });
            }
        }
        // 15-minute series. A series with no markets known for the current
        // window (start-up) is read by event ticker. From two minutes before
        // the close the next window's markets are read in one request by their
        // tickers, and a series not found that way by event ticker.
        let (batch, unknown) = engine.with_state(|s| {
            let more = &mut s.desk.more;
            let next = close + WINDOW_MS;
            let mut events: Vec<(&'static str, i64)> = Vec::new();
            for series in kalshi_more::fifteen_minute_series() {
                for c in [close, next] {
                    if c == next && now < close - 120_000 {
                        continue;
                    }
                    // The next window waits for its ticker read first.
                    if c == next && more.windows.get(&next).is_none_or(|f| f.ok_ms.is_none()) {
                        continue;
                    }
                    let entry = more.slots.get(series).and_then(|sl| sl.by_close.get(&c));
                    let wait = match entry {
                        None => 15_000,
                        Some(v) if v.is_empty() => 300_000,
                        Some(_) => continue,
                    };
                    let f = more.reads.entry((series, c)).or_default();
                    if now - f.attempt_ms >= wait {
                        f.attempt_ms = now;
                        events.push((series, c));
                    }
                }
            }
            let mut batch = None;
            if now >= close - 120_000 {
                let f = more.windows.entry(next).or_default();
                if f.ok_ms.is_none() && now - f.attempt_ms >= 15_000 {
                    f.attempt_ms = now;
                    batch = Some(more.next_tickers(close).0);
                }
            }
            // Current markets read before they opened (status still
            // "initialized") or still without a strike 10 s after the open
            // (the coin race has none).
            let stale: Vec<String> = kalshi_more::fifteen_minute_series()
                .flat_map(|series| more.current(series, close).iter().map(move |m| (series, m)))
                .filter(|(series, m)| {
                    matches!(m.status.as_str(), "initialized" | "unopened")
                        && now >= m.open_ms + 3_000
                        || *series != kalshi_more::LEAD
                            && m.strike.is_none()
                            && matches!(m.status.as_str(), "active" | "open")
                            && now >= m.open_ms + 10_000
                })
                .map(|(_, m)| m.ticker.clone())
                .collect();
            let strikes = (!stale.is_empty() && now - more.strike_read_ms >= 5_000).then(|| {
                more.strike_read_ms = now;
                stale
            });
            ((batch, strikes), events)
        });
        let (next_batch, strike_batch) = batch;
        for (tickers, is_next) in [(next_batch, true), (strike_batch, false)] {
            let Some(tickers) = tickers.filter(|t| !t.is_empty()) else {
                if is_next {
                    // Nothing current to derive tickers from: event reads cover it.
                    engine.with_state(|s| {
                        s.desk
                            .more
                            .windows
                            .entry(close + WINDOW_MS)
                            .or_default()
                            .ok_ms = Some(now)
                    });
                }
                continue;
            };
            let joined = tickers.join(",");
            let n = tickers.len().to_string();
            if let Some(list) = rest
                .markets(&engine, &[("tickers", &joined), ("limit", &n)], 1)
                .await
            {
                engine.with_state(|s| {
                    let received = now_ms();
                    s.desk.more.put_list(&list, received);
                    if is_next {
                        s.desk
                            .more
                            .windows
                            .entry(close + WINDOW_MS)
                            .or_default()
                            .ok_ms = Some(received);
                    }
                });
            }
        }
        for (series, c) in unknown {
            let event = series_ticker(series, c).0;
            if let Some(list) = rest
                .markets(&engine, &[("event_ticker", &event), ("limit", "100")], 1)
                .await
            {
                engine.with_state(|s| {
                    let received = now_ms();
                    let held = s.desk.more.put_list(&list, received);
                    if !held.contains(series) {
                        // Listed nothing for this window.
                        s.desk
                            .more
                            .put_markets(series, c, Vec::new(), &[], received, false);
                    }
                    s.desk.more.reads.entry((series, c)).or_default().ok_ms = Some(received);
                });
            }
        }

        // The window that closed at the current open, for its macro
        // settlements (last settled move), from 8 s after the close until
        // every one of them has settled.
        let settle = engine.with_state(|s| {
            let more = &mut s.desk.more;
            let tickers = more.closed.get(&prev).cloned().unwrap_or_default();
            let f = more.settles.entry(prev).or_default();
            let go = !tickers.is_empty()
                && now >= prev + 8_000
                && now < prev + 300_000
                && (f.ok_ms.is_none() || f.pending)
                && now - f.attempt_ms >= 10_000;
            if go {
                f.attempt_ms = now;
            }
            go.then_some(tickers)
        });
        if let Some(tickers) = settle {
            let joined = tickers.join(",");
            let n = tickers.len().to_string();
            if let Some(list) = rest
                .markets(&engine, &[("tickers", &joined), ("limit", &n)], 1)
                .await
            {
                engine.with_state(|s| {
                    let pending = s.desk.more.put_settled(&list);
                    let f = s.desk.more.settles.entry(prev).or_default();
                    f.ok_ms = Some(now_ms());
                    f.pending = pending;
                });
            }
        }

        // A macro series that did not trade in the window before (an equity
        // or Treasury series outside its hours) has its own last settled read.
        if now - started >= 20_000 {
            for m in &MACROS {
                let go = engine.with_state(|s| {
                    let slot = s.desk.more.slots.entry(m.series).or_default();
                    let go =
                        slot.last_settled.is_none() && now - slot.settled_attempt_ms >= 300_000;
                    if go {
                        slot.settled_attempt_ms = now;
                    }
                    go
                });
                if go
                    && let Some(list) = rest
                        .markets(
                            &engine,
                            &[
                                ("series_ticker", m.series),
                                ("status", "settled"),
                                ("limit", "1"),
                            ],
                            1,
                        )
                        .await
                {
                    engine.with_state(|s| {
                        s.desk.more.put_settled(&list);
                    });
                }
            }
        }

        engine.pause(1000).await;
    }
}

impl State {
    /// 1-second log returns of the BRTI series over the last `window_ms`: every
    /// tick paired with the tick exactly 1 s earlier (5 per second at 5 Hz), no
    /// gap marker between them. Scaled to a 15-minute equivalent in bp.
    pub(crate) fn realized_volatility(&self, window_ms: i64) -> Value {
        let Some(end) = self.brti.back().map(|t| t.ts_ms) else {
            return Value::Null;
        };
        let start = end - window_ms;
        let mut ticks: Vec<(i64, Option<i64>)> = self
            .brti
            .iter()
            .rev()
            .take_while(|t| t.ts_ms > start - 1000)
            .map(|t| (t.ts_ms, t.value_e8))
            .collect();
        ticks.reverse();
        let (mut n, mut sum) = (0_u64, 0_f64);
        let (mut j, mut last_gap) = (0_usize, None::<usize>);
        for i in 0..ticks.len() {
            let (ts, v) = ticks[i];
            let Some(v) = v else {
                last_gap = Some(i);
                continue;
            };
            if ts <= start {
                continue;
            }
            while ticks[j].0 < ts - 1000 {
                j += 1;
            }
            if ticks[j].0 == ts - 1000
                && let Some(p) = ticks[j].1
                && last_gap.is_none_or(|g| g < j)
                && p > 0
                && v > 0
            {
                let r = (v as f64 / p as f64).ln();
                sum += r * r;
                n += 1;
            }
        }
        let expected = (window_ms / 200) as u64;
        json!({
            "window_s": window_ms / 1000,
            "end_ms": end,
            "returns": n,
            "expected_returns": expected,
            "coverage": round(n as f64 / expected as f64, 3),
            "bp_15m": (n > 0).then(|| round((sum / n as f64 * 900.).sqrt() * 1e4, 3)),
        })
    }

    /// The B2b sections, deterministic for a given `now`, except those named in
    /// `skip`. Realized volatility is recomputed once a second (each pass reads
    /// up to an hour of 5 Hz ticks).
    pub(crate) fn desk_sections(
        &mut self,
        now: i64,
        skip: &std::collections::BTreeSet<&str>,
    ) -> Vec<(&'static str, Value)> {
        let second = now.div_euclid(1000);
        if self.desk.rv.as_ref().is_none_or(|(s, _, _)| *s != second) {
            let rv15 = self.realized_volatility(900_000);
            let rv60 = self.realized_volatility(3_600_000);
            self.desk.rv = Some((second, rv15, rv60));
        }
        let r = reference::get();
        let close = grid_close(now);
        let market = self.market.as_ref().filter(|_| self.current(now));
        let (open, window_close) =
            market.map_or((close - WINDOW_MS, close), |m| (m.open_ms, m.close_ms));
        let fresh = self.source_is_live("brti", now, 5000)
            && self
                .benchmark
                .source_ms
                .is_some_and(|t| (0..=5000).contains(&now.saturating_sub(t)));
        let brti = self.benchmark.value.filter(|_| fresh);
        let strike = market.and_then(|m| m.strike).filter(|s| *s > 0.);
        let distance_bp = brti.zip(strike).map(|(v, s)| (v - s) / s * 1e4);
        let more = &self.desk.more;

        let typical_block = r.typical_block(open);
        let sd = r.sd_15m(window_close);
        let time_of_day = json!({
            "basis_open_ms": open,
            "utc_hour": reference::utc(open).format("%H").to_string().parse::<u32>().unwrap_or(0),
            "utc_block": reference::utc_block(open),
            "day_type": reference::day_type(open),
            "typical_block": typical_block,
            "typical_hour": r.typical_hour(open),
            "sd_15m": sd,
            "source": "data/static-tables.json btc_typical_move_by_utc_block and btc_typical_move_by_utc_hour: |expiration_value − floor_strike| / floor_strike, 6,449 settled KXBTC15M windows opening 2026-09-01 to 2026-11-08; sd_15m: btc_move_stdev_by_utc_block_day_type, sd of ln(expiration_value / floor_strike) by UTC block of the close and US-Eastern weekday/weekend",
        });

        let (_, rv15, rv60) = self.desk.rv.clone().expect("computed above");
        let seconds_left = (window_close - now).max(0) as f64 / 1000.;
        let factor = (seconds_left / 900.).sqrt();
        let norm = |typical: Option<f64>| {
            json!({
                "typical_bp": typical,
                "normalized": distance_bp
                    .zip(typical)
                    .filter(|(_, t)| *t > 0. && factor > 0.)
                    .map(|(d, t)| round(d / (t * factor), 4)),
            })
        };
        let volatility = json!({
            "rv_15m": rv15,
            "rv_60m": rv60,
            "distance": {
                "brti": brti,
                "strike": strike,
                "distance_bp": distance_bp.map(|d| round(d, 4)),
                "seconds_left": seconds_left,
                "time_factor": round(factor, 6),
                "static_sd": norm(sd.as_ref().map(|t| t.sd_bp)),
                "rv_15m": norm(rv15["bp_15m"].as_f64()),
                "rv_60m": norm(rv60["bp_15m"].as_f64()),
            },
        });

        let window = Some((open, window_close));
        let (calendar, countdown) = if skip.contains("calendar")
            && skip.contains("calendar_countdown")
        {
            (Value::Null, Value::Null)
        } else {
            let (next, inside) = reference::releases(now, 5, window);
            let nyse = r.nyse(now);
            let secs = |t: i64| (t - now).div_euclid(1000);
            let countdown = json!({
                "nyse_to_open_s": nyse.next_open_ms.map(secs),
                "nyse_to_close_s": nyse.next_close_ms.map(secs),
                "next_releases_s": next.iter().map(|e| secs(e.time_ms)).collect::<Vec<_>>(),
                "window_releases_s": inside.iter().map(|e| secs(e.time_ms)).collect::<Vec<_>>(),
            });
            let pause = r.kalshi_pause(now);
            let calendar = json!({
                "nyse": nyse,
                "kalshi_pause": pause.map(|(start, end)| json!({
                    "active": start <= now,
                    "start_ms": start,
                    "end_ms": end,
                    "source": "data/static-tables.json weekly_pause (Kalshi exchange schedule, US Eastern)",
                })),
                "next_releases": next.iter().map(|e| reference::release_json(e, window)).collect::<Vec<_>>(),
                "window_open_ms": open,
                "window_close_ms": window_close,
                "window_contains_release": !inside.is_empty(),
                "window_releases": inside.iter().map(|e| reference::release_json(e, window)).collect::<Vec<_>>(),
            });
            (calendar, countdown)
        };

        // Each list is built with the quote columns that line up with it.
        let both = |a: &str, b: &str| skip.contains(a) && skip.contains(b);
        let (coins, coins_live) = if both("kalshi_coins", "kalshi_coins_live") {
            (Value::Null, Value::Null)
        } else {
            more.coins_sections(close, distance_bp)
        };
        let (ladder, ladder_quotes) = if both("kalshi_ladder", "kalshi_ladder_quotes") {
            (Value::Null, Value::Null)
        } else {
            more.ladder_sections(close, brti)
        };
        let (macros, macros_live) = if both("kalshi_macro", "kalshi_macro_live") {
            (Value::Null, Value::Null)
        } else {
            more.macro_sections(close)
        };
        let mut out = vec![
            ("kalshi_coins", coins),
            ("kalshi_coins_live", coins_live),
            ("kalshi_ladder", ladder),
            ("kalshi_ladder_quotes", ladder_quotes),
            ("kalshi_macro", macros),
            ("kalshi_macro_live", macros_live),
            (
                "more_diagnostics",
                serde_json::to_value(&more.diag_shown).unwrap_or(Value::Null),
            ),
            ("time_of_day", time_of_day),
            ("volatility", volatility),
            ("calendar", calendar),
            ("calendar_countdown", countdown),
        ];
        if !skip.contains("previous_windows") {
            out.push(("previous_windows", self.desk.windows.section()));
        }
        if !skip.contains("landmarks") {
            out.push(("landmarks", self.desk.marks.section()));
        }
        out.retain(|(name, _)| !skip.contains(name));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Market, series::BrtiTick};

    #[test]
    fn normalized_distance_arithmetic_with_static_and_live_volatility() {
        let mut s = State::new();
        // Wednesday 2026-11-18 13:30Z window: block 12-16 weekday, median 14.49 bp.
        let open = chrono::DateTime::parse_from_rfc3339("2026-11-18T13:30:00Z")
            .unwrap()
            .timestamp_millis();
        s.market = Some(Market {
            ticker: "KXBTC15M-26NOV180845-45".into(),
            open_ms: open,
            close_ms: open + 900_000,
            strike: Some(62_000.0),
            status: "active".into(),
            selection_state: "current".into(),
            ..Market::default()
        });
        // 15 minutes of 5 Hz BRTI alternating ±1e-4 in log terms every second
        // pair: each 1 s return is exactly ±ln(1.0001) or 0.
        let mut v = 6_200_000_000_000_f64;
        for k in 0..=4500_i64 {
            let ts = open + k * 200;
            if k % 5 == 0 && k > 0 {
                v *= if (k / 5) % 2 == 0 {
                    1.0 / 1.0001
                } else {
                    1.0001
                };
            }
            s.brti.push(BrtiTick {
                ts_ms: ts,
                value_e8: Some(v.round() as i64),
                avg60_e8: None,
            });
        }
        let now = open + 900_000 - 225_000; // 225 s left
        let last = s.brti.back().unwrap().ts_ms;
        s.benchmark.value = Some(62_062.0);
        s.benchmark.source_ms = Some(now);
        s.source("brti").state = "live".into();
        s.source("brti").received_ms = Some(now);
        let rv = s.realized_volatility(900_000);
        assert_eq!(rv["end_ms"], last);
        assert_eq!(rv["expected_returns"], 4500);
        // Returns end in (open, open + 900 s] and need a partner 1 s earlier:
        // ticks 5..=4500.
        assert_eq!(rv["returns"], 4496);
        // Each 1 s return spans exactly one multiplicative step: |r| = ln(1.0001).
        let step = 1.0001_f64.ln();
        let expected = round((step * step * 900.).sqrt() * 1e4, 3);
        assert!(
            (rv["bp_15m"].as_f64().unwrap() - expected).abs() < 0.01,
            "{rv}"
        );
        let sections = s.desk_sections(now, &Default::default());
        let vol = &sections.iter().find(|(n, _)| *n == "volatility").unwrap().1;
        let d = &vol["distance"];
        // (62062 − 62000) / 62000 × 10⁴ = 10 bp; factor √(225/900) = 0.5.
        assert_eq!(d["distance_bp"], 10.0);
        assert_eq!(d["seconds_left"], 225.0);
        assert_eq!(d["time_factor"], 0.5);
        // Window closing 13:45Z Wednesday: sd 31.3 bp (block 12-16, weekday).
        assert_eq!(d["static_sd"]["typical_bp"], 31.3);
        // 10 / (31.3 × 0.5) = 0.639.
        assert_eq!(d["static_sd"]["normalized"], 0.639);
        let rv15 = d["rv_15m"]["typical_bp"].as_f64().unwrap();
        assert_eq!(d["rv_15m"]["normalized"], round(10. / (rv15 * 0.5), 4));
        let tod = &sections
            .iter()
            .find(|(n, _)| *n == "time_of_day")
            .unwrap()
            .1;
        assert_eq!(tod["utc_block"], "12-16");
        assert_eq!(tod["utc_hour"], 13);
        assert_eq!(tod["day_type"], "weekday");
        assert_eq!(tod["typical_block"]["p90_bp"], 43.79);
        assert_eq!(tod["typical_hour"]["n"], 192);
        assert_eq!(tod["sd_15m"]["sd_bp"], 31.3);
        assert_eq!(tod["sd_15m"]["utc_block"], "12-16");
        assert_eq!(tod["sd_15m"]["day_type"], "weekday");
        // A gap marker inside the window removes the returns that cross it.
        s.brti.push(BrtiTick {
            ts_ms: last + 1,
            value_e8: None,
            avg60_e8: None,
        });
        for k in 1..=10_i64 {
            s.brti.push(BrtiTick {
                ts_ms: last + 1000 + k * 200,
                value_e8: Some(6_200_000_000_000),
                avg60_e8: None,
            });
        }
        let rv = s.realized_volatility(900_000);
        // The window moved 3 s: old returns from ticks 16..=4500 (4485); of the
        // ten new ticks only the five 1 s after another new tick pair, and no
        // return crosses the gap marker.
        assert_eq!(rv["returns"], 4485 + 5);
    }

    #[test]
    fn calendar_sections_carry_nyse_state_releases_and_countdowns() {
        let mut s = State::new();
        // 2026-12-10 13:35Z: inside the CPI window [13:30, 13:45), NYSE pre-market.
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-10T13:35:00Z")
            .unwrap()
            .timestamp_millis();
        let sections = s.desk_sections(now, &Default::default());
        let get = |n: &str| sections.iter().find(|(k, _)| *k == n).unwrap().1.clone();
        let cal = get("calendar");
        assert_eq!(cal["nyse"]["state"], "pre_market");
        // Thursday 2026-12-10: the 03:00–05:00 ET pause is over; next Thursday's is next.
        assert_eq!(cal["kalshi_pause"]["active"], false);
        assert_eq!(cal["kalshi_pause"]["start_ms"], 1_797_494_400_000_i64);
        assert_eq!(cal["window_contains_release"], true);
        let cpi = cal["window_releases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["type"] == "CPI")
            .unwrap()
            .clone();
        assert_eq!(cpi["window_moves"]["release_window"]["n"], 3);
        assert_eq!(cal["next_releases"].as_array().unwrap().len(), 5);
        let cd = get("calendar_countdown");
        // NYSE opens 14:30Z: 55 minutes.
        assert_eq!(cd["nyse_to_open_s"], 3300);
        // The CPI release was 5 minutes ago.
        assert!(
            cd["window_releases_s"]
                .as_array()
                .unwrap()
                .contains(&json!(-300))
        );
        // Sections are identical for the same `now` (stable versions).
        assert_eq!(s.desk_sections(now, &Default::default()), sections);
    }
}
