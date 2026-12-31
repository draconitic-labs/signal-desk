//! Bundled reference tables (`data/*.json`) and the clock-derived reads built on them: the UTC
//! block and its typical 15-minute move, previous-move deciles, the NYSE session
//! clock, and the release calendar with release-window moves.
use crate::eastern_offset_hours;
use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Timelike, Utc, Weekday};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::OnceLock;

const STATIC_TABLES: &str = include_str!("../data/static-tables.json");
const RELEASE_MOVES: &str = include_str!("../data/release-window-moves.json");
const MACRO_CALENDAR: &str = include_str!("../data/macro-calendar.json");
const NYSE_CALENDAR: &str = include_str!("../data/nyse-calendar.json");

/// A typical-move row: |expiration_value − floor_strike| / floor_strike in bp.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub(crate) struct Typical {
    pub n: u64,
    pub median_bp: f64,
    pub p25_bp: f64,
    pub p75_bp: f64,
    pub p90_bp: f64,
}
struct TypicalRow {
    key: String,
    split: String,
    row: Typical,
}
/// Standard deviation of the 15-minute log move for one UTC block of the close
/// and one US-Eastern day type (`btc_move_stdev_by_utc_block_day_type`).
#[derive(Clone, Debug, Serialize, PartialEq)]
pub(crate) struct Sd {
    pub sd_bp: f64,
    pub n: u64,
    pub utc_block: String,
    pub day_type: String,
}
#[derive(Clone, Debug)]
pub(crate) struct Event {
    pub name: String,
    pub agency: String,
    pub time_ms: i64,
    pub et: String,
    pub source_url: String,
    pub note: Option<String>,
    pub derived_from: Option<String>,
    /// The release-window-moves type this event belongs to, when it has one.
    pub kind: Option<&'static str>,
}
pub(crate) struct Reference {
    block: Vec<TypicalRow>,
    hour: Vec<TypicalRow>,
    sd: Vec<Sd>,
    pub decile_edges: Vec<f64>,
    flips: Vec<(u8, f64, u64)>,
    pub flip_overall: f64,
    pub flip_pairs: u64,
    release_rows: Vec<(String, Value)>,
    pub events: Vec<Event>,
    holidays: Vec<(NaiveDate, String)>,
    early_closes: Vec<NaiveDate>,
    pub calendar_through: Option<NaiveDate>,
    /// Kalshi's scheduled closures from `weekly_pause`: weekday and
    /// [start, end) in minutes of the US Eastern day.
    pauses: Vec<(Weekday, u32, u32)>,
}

pub(crate) fn get() -> &'static Reference {
    static R: OnceLock<Reference> = OnceLock::new();
    R.get_or_init(|| Reference::load().expect("bundled reference data parses"))
}

fn f(v: &Value) -> Option<f64> {
    v.as_f64()
}
fn typical_rows(table: &Value, key: &str) -> Option<Vec<TypicalRow>> {
    table["rows"]
        .as_array()?
        .iter()
        .map(|r| {
            Some(TypicalRow {
                key: r[key].as_str()?.into(),
                split: r["split"].as_str()?.into(),
                row: Typical {
                    n: r["n"].as_u64()?,
                    median_bp: f(&r["median"])?,
                    p25_bp: f(&r["p25"])?,
                    p75_bp: f(&r["p75"])?,
                    p90_bp: f(&r["p90"])?,
                },
            })
        })
        .collect()
}
fn date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// Release-window-moves type for a calendar event, by agency and title.
pub(crate) fn release_kind(agency: &str, name: &str) -> Option<&'static str> {
    match agency {
        "BLS" if name.starts_with("Consumer Price Index") => Some("CPI"),
        "BLS" if name.starts_with("Producer Price Index") => Some("PPI"),
        "BLS" if name.starts_with("Employment Situation") => Some("EmpSit"),
        "BEA" if name.starts_with("Personal Income and Outlays") => Some("PCE"),
        "BEA" if name.starts_with("GDP (") => Some("GDP"),
        "Census" if name.starts_with("Advance Monthly Sales for Retail and Food Services") => {
            Some("RetailSales")
        }
        "DOL ETA" if name.starts_with("Unemployment Insurance Weekly Claims") => Some("Claims"),
        "Federal Reserve" if name.starts_with("FOMC meeting decision") => Some("FOMCStatement"),
        _ => None,
    }
}

impl Reference {
    fn load() -> Option<Self> {
        let st: Value = serde_json::from_str(STATIC_TABLES).ok()?;
        let t = &st["tables"];
        let flip = &t["flip_rate_by_prev_move_decile"];
        let flips = flip["btc"]["rows"]
            .as_array()?
            .iter()
            .map(|r| {
                Some((
                    r["decile"].as_u64()? as u8,
                    f(&r["flip_rate"])?,
                    r["n"].as_u64()?,
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        let moves: Value = serde_json::from_str(RELEASE_MOVES).ok()?;
        let strip = |v: &Value| {
            let mut v = v.clone();
            if let Some(o) = v.as_object_mut() {
                o.remove("source");
            }
            v
        };
        let release_rows = moves["tables_by_type"]
            .as_array()?
            .iter()
            .map(|r| {
                let label = r["label"].as_str()?.to_owned();
                let row = json!({
                    "label": label,
                    "instances": r["instances"],
                    "release_window": strip(&r["release_window"]),
                    "after_window": strip(&r["after_window"]),
                    "baseline_same_utc_hour": strip(&r["baseline_same_utc_hour"]),
                    "baseline_same_utc_slot": strip(&r["baseline_same_utc_slot"]),
                    "source": format!("data/release-window-moves.json tables_by_type[{label}]; {}", moves["unit"].as_str().unwrap_or("")),
                });
                Some((label, row))
            })
            .collect::<Option<Vec<_>>>()?;
        let cal: Value = serde_json::from_str(MACRO_CALENDAR).ok()?;
        let mut events = Vec::new();
        for e in cal["events"].as_array()? {
            let name = e["name"].as_str()?.to_owned();
            let agency = e["agency"].as_str()?.to_owned();
            let time_ms = crate::timestamp(&e["datetime_utc"])?;
            let kind = release_kind(&agency, &name);
            let event = Event {
                name,
                agency,
                time_ms,
                et: e["datetime_america_new_york"].as_str()?.into(),
                source_url: e["source_url"].as_str().unwrap_or("").into(),
                note: e["note"].as_str().map(str::to_owned),
                derived_from: e["derived_from"].as_str().map(str::to_owned),
                kind,
            };
            if kind == Some("FOMCStatement") {
                // The press conference follows each decision at 2:30 p.m. ET
                // (release-window-moves FOMCPressConf instances, Fed calendar pages).
                let t = time_ms + 30 * 60_000;
                events.push(Event {
                    name: "FOMC press conference".into(),
                    agency: event.agency.clone(),
                    time_ms: t,
                    et: et_string(t),
                    source_url: event.source_url.clone(),
                    note: None,
                    derived_from: Some(
                        "statement time + 30 min: the Fed holds its press conference at 2:30 p.m. ET on decision days (release-window-moves FOMCPressConf instances 2026-09-16, 2026-10-28)"
                            .into(),
                    ),
                    kind: Some("FOMCPressConf"),
                });
            }
            events.push(event);
        }
        events.sort_by_key(|e| e.time_ms);
        let nyse: Value = serde_json::from_str(NYSE_CALENDAR).ok()?;
        let holidays = nyse["holidays_market_closed"]
            .as_array()?
            .iter()
            .map(|h| Some((date(h["date"].as_str()?)?, h["name"].as_str()?.to_owned())))
            .collect::<Option<Vec<_>>>()?;
        let early_closes = nyse["early_close_1pm_et"]
            .as_array()?
            .iter()
            .map(|h| date(h["date"].as_str()?))
            .collect::<Option<Vec<_>>>()?;
        let calendar_through = holidays
            .iter()
            .map(|h| h.0)
            .max()
            .and_then(|d| NaiveDate::from_ymd_opt(d.year(), 12, 31));
        let sd = t["btc_move_stdev_by_utc_block_day_type"]["rows"]
            .as_array()?
            .iter()
            .map(|r| {
                Some(Sd {
                    sd_bp: f(&r["sd_bp"])?,
                    n: r["n"].as_u64()?,
                    utc_block: r["block"].as_str()?.into(),
                    day_type: r["day_type"].as_str()?.into(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let pauses = weekly_pauses(t["weekly_pause"]["schedule"]["hours"].as_str()?)?;
        Some(Self {
            block: typical_rows(&t["btc_typical_move_by_utc_block"], "block")?,
            hour: typical_rows(&t["btc_typical_move_by_utc_hour"], "utc_hour")?,
            sd,
            decile_edges: flip["btc_decile_upper_edges_bp"]["values"]
                .as_array()?
                .iter()
                .map(f)
                .collect::<Option<Vec<_>>>()?,
            flips,
            flip_overall: f(&flip["btc"]["overall"])?,
            flip_pairs: flip["btc"]["n_pairs"].as_u64()?,
            release_rows,
            events,
            holidays,
            early_closes,
            calendar_through,
            pauses,
        })
    }
    /// Kalshi's scheduled closure in progress at `now`, else the next one
    /// within a week: (start_ms, end_ms).
    pub(crate) fn kalshi_pause(&self, now: i64) -> Option<(i64, i64)> {
        let today = et_local(now).date();
        (0..8)
            .flat_map(|k| {
                let d = today + Duration::days(k);
                self.pauses
                    .iter()
                    .filter(move |p| p.0 == d.weekday())
                    .map(move |&(_, a, b)| {
                        let at = |m: u32| {
                            if m >= 24 * 60 {
                                et_ms(d + Duration::days(1), 0, 0)
                            } else {
                                et_ms(d, m / 60, m % 60)
                            }
                        };
                        (at(a), at(b))
                    })
            })
            .find(|&(_, end)| end > now)
    }

    /// The typical BTC 15m move for windows opening in this UTC block, split by
    /// weekday (Mon–Fri UTC) or weekend.
    pub(crate) fn typical_block(&self, open_ms: i64) -> Option<Typical> {
        let (block, split) = (utc_block(open_ms), day_type(open_ms));
        self.block
            .iter()
            .find(|r| r.key == block && r.split == split)
            .map(|r| r.row.clone())
    }
    /// The standard deviation of the BTC 15-minute move for a window closing at
    /// `close_ms`: its UTC block of the close and weekday/weekend by the US
    /// Eastern date of the close (the published table's convention).
    pub(crate) fn sd_15m(&self, close_ms: i64) -> Option<Sd> {
        let (block, day) = (utc_block(close_ms), et_day_type(close_ms));
        self.sd
            .iter()
            .find(|r| r.utc_block == block && r.day_type == day)
            .cloned()
    }
    pub(crate) fn typical_hour(&self, open_ms: i64) -> Option<Typical> {
        let (hour, split) = (format!("{:02}", utc(open_ms).hour()), day_type(open_ms));
        self.hour
            .iter()
            .find(|r| r.key == hour && r.split == split)
            .map(|r| r.row.clone())
    }
    /// Decile of a previous window's |move| against the BTC upper edges: the
    /// first decile whose upper edge is at or above it.
    pub(crate) fn decile(&self, abs_bp: f64) -> u8 {
        1 + self.decile_edges.iter().filter(|e| abs_bp > **e).count() as u8
    }
    /// The BTC flip rate and its pair count for a decile.
    pub(crate) fn flip(&self, decile: u8) -> Option<(f64, u64)> {
        self.flips
            .iter()
            .find(|r| r.0 == decile)
            .map(|r| (r.1, r.2))
    }
    pub(crate) fn release_row(&self, kind: &str) -> Option<&Value> {
        self.release_rows.iter().find(|r| r.0 == kind).map(|r| &r.1)
    }
    fn holiday(&self, d: NaiveDate) -> Option<&str> {
        self.holidays
            .iter()
            .find(|h| h.0 == d)
            .map(|h| h.1.as_str())
    }
    fn trading_day(&self, d: NaiveDate) -> bool {
        !matches!(d.weekday(), Weekday::Sat | Weekday::Sun) && self.holiday(d).is_none()
    }
    /// Regular-session [open, close) of a trading day, in UTC ms.
    fn session(&self, d: NaiveDate) -> Option<(i64, i64)> {
        self.trading_day(d).then(|| {
            let close = if self.early_closes.contains(&d) {
                13
            } else {
                16
            };
            (et_ms(d, 9, 30), et_ms(d, close, 0))
        })
    }
    /// NYSE session state at `now`, from the bundled holiday and early-close
    /// lists plus the regular hours in America/New_York.
    pub(crate) fn nyse(&self, now: i64) -> Nyse {
        let local = et_local(now);
        let d = local.date();
        let minute = local.hour() * 60 + local.minute();
        let early = self.early_closes.contains(&d);
        let holiday = self.holiday(d).map(str::to_owned);
        let state = if !self.trading_day(d) {
            if holiday.is_some() {
                "holiday"
            } else {
                "closed"
            }
        } else {
            let close = if early { 13 * 60 } else { 16 * 60 };
            let late_end = if early { 17 * 60 } else { 20 * 60 };
            match minute {
                m if m < 4 * 60 => "closed",
                m if m < 9 * 60 + 30 => "pre_market",
                m if m < close => "regular",
                m if m < late_end => "after_hours",
                _ => "closed",
            }
        };
        let today = self.session(d);
        let mut next_open = None;
        let mut next_close = today.filter(|(_, c)| *c > now).map(|(_, c)| c);
        for k in 0..15 {
            let Some((o, c)) = self.session(d + Duration::days(k)) else {
                continue;
            };
            if next_open.is_none() && o > now {
                next_open = Some(o);
            }
            if next_close.is_none() && c > now {
                next_close = Some(c);
            }
            if next_open.is_some() && next_close.is_some() {
                break;
            }
        }
        Nyse {
            state,
            early_close_day: early,
            holiday,
            session_open_ms: today.map(|s| s.0),
            session_close_ms: today.map(|s| s.1),
            next_open_ms: next_open,
            next_close_ms: next_close,
            calendar_through: self.calendar_through.map(|d| d.to_string()),
        }
    }
}

/// The closures in Kalshi's weekly exchange schedule, quoted in the
/// `weekly_pause` table as `"thursday":[{"close_time":"03:00","open_time":"00:00"},…]`:
/// for each day, the gaps between its sessions (a close at 00:00 is the end
/// of the day).
fn weekly_pauses(quote: &str) -> Option<Vec<(Weekday, u32, u32)>> {
    let days: Value = serde_json::from_str(&format!("{{{quote}}}")).ok()?;
    let minute = |v: &Value| -> Option<u32> {
        let (h, m) = v.as_str()?.split_once(':')?;
        Some(h.parse::<u32>().ok()? * 60 + m.parse::<u32>().ok()?)
    };
    let mut out = Vec::new();
    for (name, sessions) in days.as_object()? {
        let day: Weekday = name.parse().ok()?;
        let mut spans = sessions
            .as_array()?
            .iter()
            .map(|s| {
                let open = minute(&s["open_time"])?;
                let close = minute(&s["close_time"])?;
                Some((open, if close == 0 { 24 * 60 } else { close }))
            })
            .collect::<Option<Vec<_>>>()?;
        spans.sort_unstable();
        let mut at = 0;
        for (open, close) in spans {
            if open > at {
                out.push((day, at, open));
            }
            at = at.max(close);
        }
        if at < 24 * 60 {
            out.push((day, at, 24 * 60));
        }
    }
    Some(out)
}

/// NYSE regular-session clock. `state` is "pre_market" (04:00–09:30 ET),
/// "regular", "after_hours" (to 20:00 ET, 17:00 on early-close days),
/// "closed" or "holiday".
#[derive(Clone, Debug, Serialize, PartialEq)]
pub(crate) struct Nyse {
    pub state: &'static str,
    pub early_close_day: bool,
    pub holiday: Option<String>,
    pub session_open_ms: Option<i64>,
    pub session_close_ms: Option<i64>,
    pub next_open_ms: Option<i64>,
    pub next_close_ms: Option<i64>,
    pub calendar_through: Option<String>,
}

pub(crate) fn utc(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap_or_default()
}
/// "00-04" … "20-24": the UTC four-hour block of an instant.
pub(crate) fn utc_block(ms: i64) -> String {
    let b = utc(ms).hour() / 4 * 4;
    format!("{:02}-{:02}", b, b + 4)
}
/// "weekday" (Mon–Fri UTC) or "weekend".
pub(crate) fn day_type(ms: i64) -> &'static str {
    match utc(ms).weekday() {
        Weekday::Sat | Weekday::Sun => "weekend",
        _ => "weekday",
    }
}
/// "weekday" or "weekend" by the US Eastern date of an instant.
pub(crate) fn et_day_type(ms: i64) -> &'static str {
    match et_local(ms).weekday() {
        Weekday::Sat | Weekday::Sun => "weekend",
        _ => "weekday",
    }
}
fn et_local(ms: i64) -> chrono::NaiveDateTime {
    let u = utc(ms);
    u.naive_utc() + Duration::hours(eastern_offset_hours(u))
}
fn et_string(ms: i64) -> String {
    let u = utc(ms);
    let off = eastern_offset_hours(u);
    format!(
        "{}{:+03}:00",
        (u.naive_utc() + Duration::hours(off)).format("%Y-%m-%dT%H:%M:%S"),
        off
    )
}
/// UTC ms of a wall-clock time in America/New_York (hours away from the 02:00
/// switch, so each has exactly one instant).
pub(crate) fn et_ms(d: NaiveDate, h: u32, m: u32) -> i64 {
    let local = d.and_hms_opt(h, m, 0).expect("valid time");
    for off in [-4, -5] {
        let utc = Utc.from_utc_datetime(&(local - Duration::hours(off)));
        if eastern_offset_hours(utc) == off {
            return utc.timestamp_millis();
        }
    }
    Utc.from_utc_datetime(&(local + Duration::hours(5)))
        .timestamp_millis()
}

/// One calendar release as sent to the interface.
pub(crate) fn release_json(e: &Event, window: Option<(i64, i64)>) -> Value {
    let r = get();
    json!({
        "name": e.name,
        "agency": e.agency,
        "time_ms": e.time_ms,
        "time_et": e.et,
        "type": e.kind,
        "in_current_window": window.is_some_and(|(o, c)| o <= e.time_ms && e.time_ms < c),
        "source_url": e.source_url,
        "note": e.note,
        "derived_from": e.derived_from,
        "window_moves": e.kind.and_then(|k| r.release_row(k)),
    })
}
/// The next `n` releases strictly after `now`, and every release whose time
/// lies in the window [open, close).
pub(crate) fn releases(
    now: i64,
    n: usize,
    window: Option<(i64, i64)>,
) -> (Vec<&'static Event>, Vec<&'static Event>) {
    let r = get();
    let next = r
        .events
        .iter()
        .filter(|e| e.time_ms > now)
        .take(n)
        .collect();
    let inside = window.map_or_else(Vec::new, |(o, c)| {
        r.events
            .iter()
            .filter(|e| o <= e.time_ms && e.time_ms < c)
            .collect()
    });
    (next, inside)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ms(rfc: &str) -> i64 {
        DateTime::parse_from_rfc3339(rfc)
            .unwrap()
            .timestamp_millis()
    }

    #[test]
    fn bundled_tables_load_with_their_counts() {
        let r = get();
        assert_eq!(r.block.len(), 21);
        assert_eq!(r.sd.len(), 21);
        assert_eq!(r.hour.len(), 72);
        assert_eq!(r.decile_edges.len(), 9);
        assert_eq!(r.flips.len(), 10);
        assert_eq!(r.release_rows.len(), 9);
        // 335 calendar events plus one press conference per FOMC decision.
        let fomc = r
            .events
            .iter()
            .filter(|e| e.kind == Some("FOMCStatement"))
            .count();
        assert_eq!(fomc, 9);
        assert_eq!(r.events.len(), 335 + fomc);
        assert_eq!(r.holidays.len(), 20);
        assert_eq!(r.early_closes.len(), 3);
        assert_eq!(r.calendar_through.unwrap().to_string(), "2027-12-31");
        assert!(r.events.windows(2).all(|w| w[0].time_ms <= w[1].time_ms));
    }

    #[test]
    fn typical_move_lookup_uses_open_block_and_utc_weekday() {
        let r = get();
        // Wednesday 2026-11-18 13:30Z: block 12-16, weekday.
        let t = r.typical_block(ms("2026-11-18T13:30:00Z")).unwrap();
        assert_eq!(
            t,
            Typical {
                n: 768,
                median_bp: 14.49,
                p25_bp: 7.2,
                p75_bp: 27.82,
                p90_bp: 43.79
            }
        );
        // Saturday 2026-11-21 23:45Z: block 20-24, weekend.
        let t = r.typical_block(ms("2026-11-21T23:45:00Z")).unwrap();
        assert_eq!(
            (t.n, t.median_bp, t.p75_bp, t.p90_bp),
            (320, 5.14, 11.23, 20.84)
        );
        // Monday 00:00Z is a weekday in UTC even though it is Sunday evening in New York.
        let t = r.typical_block(ms("2026-11-23T00:00:00Z")).unwrap();
        assert_eq!((t.n, t.median_bp), (768, 10.06));
        assert_eq!(utc_block(ms("2026-11-23T03:59:59Z")), "00-04");
        assert_eq!(utc_block(ms("2026-11-23T20:00:00Z")), "20-24");
        let h = r.typical_hour(ms("2026-11-18T00:15:00Z")).unwrap();
        assert_eq!((h.n, h.median_bp), (192, 8.18));
    }

    /// The weekly pause from the exchange schedule quoted in
    /// `weekly_pause`: Thursday 03:00–05:00 US Eastern.
    #[test]
    fn kalshi_weekly_pause_from_the_exchange_schedule() {
        let r = get();
        assert_eq!(r.pauses, vec![(Weekday::Thu, 180, 300)]);
        // Thursday 2026-11-19 03:30 ET: inside, ends 05:00 ET (10:00Z).
        assert_eq!(
            r.kalshi_pause(ms("2026-11-19T08:30:00Z")),
            Some((ms("2026-11-19T08:00:00Z"), ms("2026-11-19T10:00:00Z")))
        );
        // After it ends: the next Thursday.
        assert_eq!(
            r.kalshi_pause(ms("2026-11-19T10:00:00Z")),
            Some((ms("2026-11-26T08:00:00Z"), ms("2026-11-26T10:00:00Z")))
        );
        // In daylight time the same wall clock is an hour earlier in UTC.
        assert_eq!(
            r.kalshi_pause(ms("2026-07-01T12:00:00Z")),
            Some((ms("2026-07-02T07:00:00Z"), ms("2026-07-02T09:00:00Z")))
        );
    }

    #[test]
    fn sd_rows_reproduce_the_published_block_table_and_lookup_uses_the_close() {
        let r = get();
        let st: Value = serde_json::from_str(STATIC_TABLES).unwrap();
        let published = &st["tables"]["btc_move_stdev_by_utc_block_published"]["values_bp"];
        // Rows over all days are the published block values; rows over all
        // blocks are the published weekday/weekend values.
        for row in &r.sd {
            let key = match (row.utc_block.as_str(), row.day_type.as_str()) {
                ("all", "all") => continue,
                ("all", "weekday") => "wkday",
                ("all", "weekend") => "wkend",
                (b, "all") => b,
                _ => continue,
            };
            assert_eq!(published[key].as_f64(), Some(row.sd_bp), "{key}");
        }
        // Wednesday 2026-11-18 window 13:30–13:45Z: block 12-16, weekday.
        let s = r.sd_15m(ms("2026-11-18T13:45:00Z")).unwrap();
        assert_eq!(
            (s.utc_block.as_str(), s.day_type.as_str(), s.sd_bp, s.n),
            ("12-16", "weekday", 31.3, 768)
        );
        // The window 03:45–04:00Z belongs to the block of its close, 04-08.
        assert_eq!(r.sd_15m(ms("2026-11-19T04:00:00Z")).unwrap().sd_bp, 15.8);
        // Monday 2026-11-23 02:00Z is still Sunday in New York: weekend.
        let s = r.sd_15m(ms("2026-11-23T02:00:00Z")).unwrap();
        assert_eq!(
            (s.utc_block.as_str(), s.day_type.as_str(), s.sd_bp),
            ("00-04", "weekend", 15.0)
        );
        // Saturday 2026-11-21 14:00Z (09:00 ET): weekend, block 12-16.
        assert_eq!(r.sd_15m(ms("2026-11-21T14:00:00Z")).unwrap().sd_bp, 10.6);
    }

    #[test]
    fn decile_lookup_against_btc_edges() {
        let r = get();
        assert_eq!(r.decile(0.0), 1);
        assert_eq!(r.decile(1.15), 1);
        assert_eq!(r.decile(1.16), 2);
        assert_eq!(r.decile(7.51), 5);
        assert_eq!(r.decile(7.52), 6);
        assert_eq!(r.decile(25.95), 9);
        assert_eq!(r.decile(25.96), 10);
        assert_eq!(r.decile(204.7), 10);
        assert_eq!(r.flip(3), Some((0.474, 644)));
        assert_eq!(r.flip(10), Some((0.494, 644)));
        assert_eq!(r.flip(11), None);
        assert_eq!((r.flip_overall, r.flip_pairs), (0.507, 6438));
    }

    #[test]
    fn nyse_states_across_dst_and_an_early_close() {
        let r = get();
        let state = |s: &str| r.nyse(ms(s)).state;
        // Friday 2026-03-06, EST (UTC−5).
        assert_eq!(state("2026-03-06T08:59:00Z"), "closed");
        assert_eq!(state("2026-03-06T09:00:00Z"), "pre_market");
        assert_eq!(state("2026-03-06T14:29:59Z"), "pre_market");
        assert_eq!(state("2026-03-06T14:30:00Z"), "regular");
        assert_eq!(state("2026-03-06T21:00:00Z"), "after_hours");
        assert_eq!(state("2026-03-07T01:00:00Z"), "closed");
        // Weekend across the 2026-03-08 switch to EDT (UTC−4).
        let n = r.nyse(ms("2026-03-07T15:00:00Z"));
        assert_eq!(n.state, "closed");
        assert_eq!(n.next_open_ms, Some(ms("2026-03-09T13:30:00Z")));
        assert_eq!(n.next_close_ms, Some(ms("2026-03-09T20:00:00Z")));
        assert_eq!(state("2026-03-09T13:29:59Z"), "pre_market");
        assert_eq!(state("2026-03-09T13:30:00Z"), "regular");
        assert_eq!(state("2026-03-09T20:00:00Z"), "after_hours");
        // Back to EST after 2026-11-01.
        assert_eq!(state("2026-11-02T14:29:00Z"), "pre_market");
        assert_eq!(state("2026-11-02T14:30:00Z"), "regular");
        // Thanksgiving holiday, then the 13:00 ET early close on 2026-11-27.
        let n = r.nyse(ms("2026-11-26T15:00:00Z"));
        assert_eq!(n.state, "holiday");
        assert_eq!(n.holiday.as_deref(), Some("Thanksgiving Day"));
        assert_eq!(n.next_open_ms, Some(ms("2026-11-27T14:30:00Z")));
        assert_eq!(n.next_close_ms, Some(ms("2026-11-27T18:00:00Z")));
        let n = r.nyse(ms("2026-11-27T17:59:59Z"));
        assert_eq!((n.state, n.early_close_day), ("regular", true));
        assert_eq!(n.session_close_ms, Some(ms("2026-11-27T18:00:00Z")));
        assert_eq!(state("2026-11-27T18:00:00Z"), "after_hours");
        assert_eq!(state("2026-11-27T21:59:59Z"), "after_hours");
        assert_eq!(state("2026-11-27T22:00:00Z"), "closed");
        // Friday evening: next open is Monday, next close Monday's close.
        let n = r.nyse(ms("2026-11-27T23:00:00Z"));
        assert_eq!(n.next_open_ms, Some(ms("2026-11-30T14:30:00Z")));
        assert_eq!(n.next_close_ms, Some(ms("2026-11-30T21:00:00Z")));
        // In session the next close is today's.
        let n = r.nyse(ms("2026-11-18T15:00:00Z"));
        assert_eq!(n.state, "regular");
        assert_eq!(n.next_close_ms, Some(ms("2026-11-18T21:00:00Z")));
        assert_eq!(n.next_open_ms, Some(ms("2026-11-19T14:30:00Z")));
        // Christmas Eve early close falls in EST.
        assert_eq!(r.nyse(ms("2026-12-24T18:00:00Z")).state, "after_hours");
    }

    #[test]
    fn release_lookup_finds_window_and_type_rows() {
        // The 2026-12-10 CPI release at 13:30Z sits in the window [13:30, 13:45).
        let (_, inside) = releases(
            0,
            0,
            Some((ms("2026-12-10T13:30:00Z"), ms("2026-12-10T13:45:00Z"))),
        );
        let names: Vec<_> = inside.iter().map(|e| (e.kind, e.name.as_str())).collect();
        assert!(
            names.contains(&(Some("CPI"), "Consumer Price Index")),
            "{names:?}"
        );
        let cpi = inside.iter().find(|e| e.kind == Some("CPI")).unwrap();
        let j = release_json(
            cpi,
            Some((ms("2026-12-10T13:30:00Z"), ms("2026-12-10T13:45:00Z"))),
        );
        assert_eq!(j["in_current_window"], true);
        assert_eq!(j["window_moves"]["release_window"]["n"], 3);
        assert_eq!(j["window_moves"]["release_window"]["median_bp"], 62.358);
        assert_eq!(j["window_moves"]["baseline_same_utc_hour"]["n"], 406);
        // The window before does not contain it.
        let (_, before) = releases(
            0,
            0,
            Some((ms("2026-12-10T13:15:00Z"), ms("2026-12-10T13:30:00Z"))),
        );
        assert!(before.iter().all(|e| e.kind != Some("CPI")));
        // Next five after 2026-11-18 23:00Z begin with the 2026-11-19 claims.
        let (next, _) = releases(ms("2026-11-18T23:00:00Z"), 5, None);
        assert_eq!(next.len(), 5);
        assert_eq!(next[0].kind, Some("Claims"));
        assert_eq!(next[0].time_ms, ms("2026-11-19T13:30:00Z"));
        // FOMC: the statement at 19:00Z and the press conference at 19:30Z.
        let (fomc, _) = releases(ms("2026-12-09T18:00:00Z"), 2, None);
        assert_eq!(fomc[0].kind, Some("FOMCStatement"));
        assert_eq!(fomc[0].time_ms, ms("2026-12-09T19:00:00Z"));
        assert_eq!(fomc[1].kind, Some("FOMCPressConf"));
        assert_eq!(fomc[1].time_ms, ms("2026-12-09T19:30:00Z"));
        assert_eq!(fomc[1].et, "2026-12-09T14:30:00-05:00");
        let j = release_json(fomc[1], None);
        assert_eq!(j["window_moves"]["release_window"]["median_bp"], 32.482);
        // Unmapped releases carry no row; GDP by county is not the GDP release.
        assert_eq!(
            release_kind("BEA", "GDP by County and Personal Income by County, 2025"),
            None
        );
        assert_eq!(
            release_kind(
                "BEA",
                "GDP (Second Estimate) and Corporate Profits, 3rd Quarter 2026"
            ),
            Some("GDP")
        );
    }
}
