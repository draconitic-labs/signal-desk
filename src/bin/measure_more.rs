//! Bounded live measurement of the B2b sections (other Kalshi markets, previous
//! windows, time of day, calendar, landmarks).
//!
//! measure_more OUT_DIR SECONDS
//!
//! Runs the engine live (credential through Config::load(); history folder from
//! SIGNAL_DESK_HISTORY_DIR when set) and polls get_delta every 200 ms with a
//! client cursor, as CONTRACT.md's reducer. Writes to OUT_DIR:
//! - `seconds.jsonl`: one line per second with the get_delta bytes of that
//!   second (all sections, and the B2b sections alone) and a short reading of
//!   the B2b sections;
//! - `sections-<label>.json`: every B2b section in full, every 60 s and at
//!   close −2 s, +1 s, +3 s, +5 s, +10 s, +30 s, +60 s and halfway +2 s;
//! - `summary.json`: bytes per second by part, and per crossed close the time
//!   until the other coins showed the new window's tickers, quotes and strikes.
//!
//! No credential is printed.
use signal_desk_core::{Config, DeltaRequest, Engine, now_ms};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use tokio::time::{Duration, Instant, sleep_until};

const DESK: [&str; 13] = [
    "kalshi_coins",
    "kalshi_coins_live",
    "kalshi_ladder",
    "kalshi_ladder_quotes",
    "kalshi_macro",
    "kalshi_macro_live",
    "more_diagnostics",
    "previous_windows",
    "time_of_day",
    "volatility",
    "calendar",
    "calendar_countdown",
    "landmarks",
];

fn count(v: &Value, f: impl Fn(&Value) -> bool) -> usize {
    v.as_array()
        .map_or(0, |a| a.iter().filter(|x| f(x)).count())
}

fn reading(s: &BTreeMap<String, Value>) -> Value {
    let null = Value::Null;
    let get = |k: &str| s.get(k).unwrap_or(&null);
    let coins = get("kalshi_coins");
    let live = &get("kalshi_coins_live")["coins"];
    let close = &coins["close_ms"];
    let ladder = &get("kalshi_ladder")["ladders"];
    let macros = &get("kalshi_macro")["markets"];
    let vol = get("volatility");
    let n = live["yes_bid"].as_array().map_or(0, Vec::len);
    let quoted = (0..n)
        .filter(|i| live["yes_bid"][i].is_number() || live["yes_ask"][i].is_number())
        .count();
    json!({
        "coins_close_ms": close,
        "coins_with_ticker": count(&coins["coins"], |c| c["ticker"].is_string()),
        "coins_ticker_for_close": count(&coins["coins"], |c| &c["close_ms"] == close),
        "coins_with_quote": quoted,
        "coins_ws_quote": count(&live["quote_source"], |q| q == "ws"),
        "coins_with_strike": count(&coins["coins"], |c| c["strike"].is_number()),
        "coins_with_index": count(&live["index_value"], Value::is_number),
        "above_count": get("kalshi_coins_live")["above_count"],
        "known_count": get("kalshi_coins_live")["known_count"],
        "race_markets": coins["coin_race"]["markets"].as_array().map(Vec::len),
        "ladder_rungs": [ladder[0]["rungs"].as_array().map(Vec::len), ladder[1]["rungs"].as_array().map(Vec::len)],
        "ladder_events": [ladder[0]["event_ticker"].clone(), ladder[1]["event_ticker"].clone()],
        "macro_with_ticker": count(macros, |m| m["ticker"].is_string()),
        "macro_with_underlying": count(&get("kalshi_macro_live")["underlying"], Value::is_number),
        "macro_with_settled": count(macros, |m| m["last_settled"].is_object()),
        "previous_windows": get("previous_windows")["count"],
        "rv_15m_bp": vol["rv_15m"]["bp_15m"],
        "rv_15m_coverage": vol["rv_15m"]["coverage"],
        "rv_60m_bp": vol["rv_60m"]["bp_15m"],
        "rv_60m_coverage": vol["rv_60m"]["coverage"],
        "distance_bp": vol["distance"]["distance_bp"],
        "z_static": vol["distance"]["static_median"]["normalized"],
        "z_rv15": vol["distance"]["rv_15m"]["normalized"],
        "nyse": get("calendar")["nyse"]["state"],
        "next_release_s": get("calendar_countdown")["next_releases_s"][0],
        "subscribed": get("more_diagnostics")["subscribed_markets"],
        "ws_errors": get("more_diagnostics")["ws_errors"],
        "rest_errors": get("more_diagnostics")["rest_errors"],
        "rest_requests": get("more_diagnostics")["rest_requests"],
        "opening_sampled": get("landmarks")["current"]["opening"]["sampled"],
        "halfway": get("landmarks")["current"]["halfway"]["brti"],
    })
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = std::path::PathBuf::from(args.get(1).expect("output folder"));
    let seconds: u64 = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(60)
        .clamp(10, 3600);
    std::fs::create_dir_all(&dir).expect("output folder");
    let mut lines = std::io::BufWriter::new(
        std::fs::File::create(dir.join("seconds.jsonl")).expect("seconds file"),
    );
    let engine = Engine::new(Config::load());
    let runner = tokio::spawn(engine.clone().run());

    let mut cursor = DeltaRequest {
        history_ms: Some(30 * 60 * 1000),
        ..DeltaRequest::default()
    };
    let mut sections: BTreeMap<String, Value> = BTreeMap::new();
    let mut by_part: BTreeMap<String, usize> = BTreeMap::new();
    let (mut total, mut desk_total) = (0usize, 0usize);
    let mut first_reply_bytes = None;
    let start = Instant::now();
    let start_ms = now_ms();
    let mut next = start;
    let mut dumps: Vec<(i64, String)> = Vec::new();
    // Per close: ms after the close at which the coins first showed the new
    // window's tickers, quotes from the ticker channel, and strikes.
    let mut closes: BTreeMap<i64, BTreeMap<&str, i64>> = BTreeMap::new();
    let mut last_second = -1_i64;
    let (mut sec_bytes, mut sec_desk) = (0usize, 0usize);
    loop {
        sleep_until(next).await;
        next += Duration::from_millis(200);
        let now = now_ms();
        let r = engine.delta(&cursor);
        let bytes = serde_json::to_vec(&r).unwrap().len();
        // The first (full) reply is reported on its own, not in the rates.
        let first = first_reply_bytes.is_none();
        if first {
            first_reply_bytes = Some(bytes);
        } else {
            total += bytes;
            sec_bytes += bytes;
        }
        cursor.session = Some(r.session.clone());
        for (k, s) in &r.sections {
            cursor.sections.insert((*k).into(), s.version);
            let b = serde_json::to_vec(s).unwrap().len();
            if !first {
                *by_part.entry(format!("section {k}")).or_default() += b;
                if DESK.contains(k) {
                    desk_total += b;
                    sec_desk += b;
                }
            }
            sections.insert((*k).into(), s.data.clone());
        }
        for (k, s) in &r.series {
            cursor.series.insert((*k).into(), s.last_seq);
            if !first {
                *by_part.entry(format!("series {k}")).or_default() +=
                    serde_json::to_vec(s).unwrap().len();
            }
        }
        if let Some(c) = &r.candles {
            cursor.candles = Some(c.revision);
            if !first {
                *by_part.entry("candles".into()).or_default() +=
                    serde_json::to_vec(c).unwrap().len();
            }
        }
        let close = sections
            .get("kalshi_coins")
            .and_then(|c| c["close_ms"].as_i64())
            .unwrap_or(0);
        let read = reading(&sections);
        // Rollover timing against the close that just passed.
        let prev_close = close - 900_000;
        if prev_close > start_ms && now - prev_close < 120_000 {
            let e = closes.entry(prev_close).or_default();
            let after = now - prev_close;
            if read["coins_ticker_for_close"] == 8 {
                e.entry("coins_new_tickers_ms").or_insert(after);
            }
            if read["coins_ticker_for_close"] == 8 && read["coins_ws_quote"] == 8 {
                e.entry("coins_new_ws_quotes_ms").or_insert(after);
            }
            if read["coins_ticker_for_close"] == 8 && read["coins_with_strike"] == 8 {
                e.entry("coins_new_strikes_ms").or_insert(after);
            }
            if read["macro_with_ticker"].as_u64().unwrap_or(0) > 0 {
                e.entry("macro_new_tickers_ms").or_insert(after);
            }
        }
        // Full dumps.
        let open = close - 900_000;
        let marks: [(i64, &str); 8] = [
            (close - 2_000, "close-2s"),
            (prev_close + 1_000, "close+1s"),
            (prev_close + 3_000, "close+3s"),
            (prev_close + 5_000, "close+5s"),
            (prev_close + 10_000, "close+10s"),
            (prev_close + 30_000, "close+30s"),
            (prev_close + 60_000, "close+60s"),
            (open + 452_000, "halfway+2s"),
        ];
        let mut label = None;
        for (t, l) in marks {
            if now >= t && now - t < 200 {
                label = Some(format!("{}-{l}", t / 1000));
            }
        }
        let elapsed = (now - start_ms) / 1000;
        if label.is_none() && elapsed % 60 == 0 && elapsed != last_second {
            label = Some(format!("{}-t{elapsed}", now / 1000));
        }
        if let Some(l) = label {
            let desk: BTreeMap<_, _> = DESK
                .iter()
                .map(|k| (*k, sections.get(*k).cloned().unwrap_or(Value::Null)))
                .collect();
            let path = dir.join(format!("sections-{l}.json"));
            std::fs::write(
                &path,
                serde_json::to_vec_pretty(&json!({"now_ms": now, "sections": desk})).unwrap(),
            )
            .ok();
            dumps.push((now, l));
        }
        if elapsed != last_second {
            writeln!(
                lines,
                "{}",
                json!({"second": elapsed, "now_ms": now, "get_delta_bytes": sec_bytes, "b2b_section_bytes": sec_desk, "reading": read})
            )
            .ok();
            lines.flush().ok();
            last_second = elapsed;
            sec_bytes = 0;
            sec_desk = 0;
        }
        if start.elapsed() >= Duration::from_secs(seconds) {
            break;
        }
    }
    let n = seconds as f64;
    let summary = json!({
        "seconds": seconds,
        "first_full_reply_bytes": first_reply_bytes,
        "get_delta_bytes_per_s": total as f64 / n,
        "b2b_sections_bytes_per_s": desk_total as f64 / n,
        "bytes_per_s_by_part": by_part.iter().map(|(k, v)| (k.clone(), (*v as f64 / n).round())).collect::<BTreeMap<_, _>>(),
        "closes": closes.iter().map(|(c, m)| (c.to_string(), m.clone())).collect::<BTreeMap<_, _>>(),
        "dumps": dumps.len(),
    });
    std::fs::write(
        dir.join("summary.json"),
        serde_json::to_vec_pretty(&summary).unwrap(),
    )
    .ok();
    println!("{summary}");
    engine.shutdown();
    let _ = runner.await;
}
