//! Bounded live measurement of `get_delta` as the interface polls it.
//!
//! measure_delta OUT_DIR SECONDS [WARMUP_SECONDS]
//!
//! Runs the engine live (credential through Config::load(); history folder from
//! SIGNAL_DESK_HISTORY_DIR when set). After a warm-up (default 20 s) it takes
//! one full reply, then polls every 200 ms with a client cursor (CONTRACT.md's reducer,
//! applied to whatever parts the reply carries) and writes to OUT_DIR:
//! - `first.json`: the first full reply's size, by part, its time after the
//!   engine started, and per candle part the bars held by grid with their range;
//! - `seconds.jsonl`: per second, the reply bytes, poll count and call times;
//! - `minutes.jsonl`: per minute, RSS, process CPU, the sources rows' states
//!   and reconnects, and the bound market's volume and open interest next to
//!   Kalshi's public REST figures for the same market and the sum of the
//!   `kalshi_trades` quantities received for it;
//! - `summary.json`: bytes per second by part, call-time percentiles, process
//!   CPU over the window, BRTI gaps seen in the `brti` series, and the size of a
//!   second full reply at the end.
//!
//! No credential is printed.
use signal_desk_core::{Config, DeltaRequest, Engine, now_ms};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use tokio::time::{Duration, Instant, sleep_until};

const REST: &str = "https://api.elections.kalshi.com/trade-api/v2/markets";
const CANDLE_PARTS: [&str; 3] = ["candles", "candles_brti", "candles_coinbase"];

fn proc_status(key: &str) -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix(key))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
}
/// utime + stime of this process in seconds.
fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let after = stat.rsplit_once(')').map_or("", |(_, r)| r);
    let f: Vec<&str> = after.split_whitespace().collect();
    let ticks = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.);
    // Fields 14 and 15 of stat; `after` starts at field 3.
    (ticks(11) + ticks(12)) / 100.
}
fn bytes(v: &Value) -> usize {
    serde_json::to_vec(v).map_or(0, |b| b.len())
}
/// Bytes of one reply by part: `section X`, `series X`, the candle parts and
/// the envelope (contract, session, now_ms, full and the JSON punctuation).
fn by_part(r: &Value) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    let mut parts = 0;
    for (group, label) in [("sections", "section"), ("series", "series")] {
        if let Some(o) = r[group].as_object() {
            for (k, v) in o {
                let n = bytes(v);
                parts += n;
                out.insert(format!("{label} {k}"), n);
            }
        }
    }
    for k in CANDLE_PARTS {
        if !r[k].is_null() {
            let n = bytes(&r[k]);
            parts += n;
            out.insert(k.to_string(), n);
        }
    }
    out.insert("envelope".into(), bytes(r).saturating_sub(parts));
    out
}

/// The CONTRACT.md client: sections, series and candle parts as received.
#[derive(Default)]
struct Client {
    session: Option<String>,
    sections: BTreeMap<String, (u64, Value)>,
    series: BTreeMap<String, (u64, Map<String, Value>)>,
    revisions: BTreeMap<&'static str, u64>,
    candles: BTreeMap<&'static str, usize>,
}
impl Client {
    fn request(&self, history_ms: i64) -> DeltaRequest {
        let mut req = json!({
            "session": self.session,
            "history_ms": history_ms,
            "sections": self.sections.iter().map(|(k, v)| (k.clone(), json!(v.0))).collect::<Map<_, _>>(),
            "series": self.series.iter().map(|(k, v)| (k.clone(), json!(v.0))).collect::<Map<_, _>>(),
        });
        for (k, rev) in &self.revisions {
            req[*k] = json!(rev);
        }
        serde_json::from_value(req).expect("request shape")
    }
    /// Applies a reply; returns the new `brti` rows (ts, value) when not a reset.
    fn apply(&mut self, r: &Value) -> Vec<(i64, Option<f64>)> {
        if r["full"] == true {
            *self = Client::default();
        }
        self.session = r["session"].as_str().map(str::to_owned);
        if let Some(o) = r["sections"].as_object() {
            for (k, s) in o {
                self.sections.insert(
                    k.clone(),
                    (s["version"].as_u64().unwrap_or(0), s["data"].clone()),
                );
            }
        }
        let mut brti = Vec::new();
        if let Some(o) = r["series"].as_object() {
            for (k, d) in o {
                let entry = self.series.entry(k.clone()).or_default();
                if d["reset"] == true {
                    entry.1.clear();
                } else if k == "brti" {
                    let n = d["columns"]["seq"].as_array().map_or(0, Vec::len);
                    for i in 0..n {
                        let ts = d["columns"]["ts"][i].as_i64().unwrap_or(0);
                        brti.push((ts, d["columns"]["v"][i].as_f64()));
                    }
                }
                for (col, vals) in d["columns"].as_object().into_iter().flatten() {
                    let dst = entry
                        .1
                        .entry(col.clone())
                        .or_insert_with(|| Value::Array(Vec::new()));
                    if let (Some(dst), Some(src)) = (dst.as_array_mut(), vals.as_array()) {
                        dst.extend(src.iter().cloned());
                    }
                }
                entry.0 = d["last_seq"].as_u64().unwrap_or(0);
            }
        }
        for k in CANDLE_PARTS {
            if let Some(c) = r[k].as_object() {
                if let Some(rev) = c["revision"].as_u64() {
                    self.revisions.insert(k, rev);
                }
                let held = self.candles.entry(k).or_default();
                if c["reset"] == true {
                    *held = 0;
                }
                *held += c["bars"].as_array().map_or(0, Vec::len);
            }
        }
        brti
    }
    fn section(&self, name: &str) -> &Value {
        self.sections.get(name).map_or(&Value::Null, |s| &s.1)
    }
    /// Sum of `kalshi_trades` quantities held for one ticker.
    fn traded(&self, ticker: &str) -> f64 {
        let Some((_, cols)) = self.series.get("kalshi_trades") else {
            return 0.;
        };
        let (Some(t), Some(q)) = (cols["ticker"].as_array(), cols["qty"].as_array()) else {
            return 0.;
        };
        t.iter()
            .zip(q)
            .filter(|(t, _)| t.as_str() == Some(ticker))
            .filter_map(|(_, q)| q.as_f64())
            .sum()
    }
}

fn percentile(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

async fn rest_market(client: &reqwest::Client, ticker: &str) -> Value {
    let reply = client
        .get(format!("{REST}/{ticker}"))
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await;
    match reply {
        Ok(r) if r.status().is_success() => {
            let v: Value = r.json().await.unwrap_or(Value::Null);
            let m = &v["market"];
            json!({"volume_fp": m["volume_fp"], "open_interest_fp": m["open_interest_fp"], "fetched_ms": now_ms()})
        }
        Ok(r) => json!({"status": r.status().as_u16()}),
        Err(e) => json!({"error": e.to_string()}),
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = std::path::PathBuf::from(args.get(1).expect("output folder"));
    let seconds: u64 = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(60)
        .clamp(10, 7200);
    std::fs::create_dir_all(&dir).expect("output folder");
    let file = |name: &str| {
        std::io::BufWriter::new(std::fs::File::create(dir.join(name)).expect("output file"))
    };
    let mut lines = file("seconds.jsonl");
    let mut minutes = file("minutes.jsonl");
    let http = reqwest::Client::new();
    let warmup: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(20);
    let history_ms = 30 * 60 * 1000;

    let engine = Engine::new(Config::load());
    let engine_start = now_ms();
    let runner = tokio::spawn(engine.clone().run());
    tokio::time::sleep(Duration::from_secs(warmup)).await;

    let mut client = Client::default();
    let t = Instant::now();
    let first = serde_json::to_value(engine.delta(&client.request(history_ms))).unwrap();
    let first_us = t.elapsed().as_micros() as u64;
    let first_parts = by_part(&first);
    // Per candle part and grid: bars, oldest and newest start, and how many
    // of them are complete.
    let mut held = Map::new();
    for k in CANDLE_PARTS {
        let mut grids: BTreeMap<u64, (usize, i64, i64, usize)> = BTreeMap::new();
        for b in first[k]["bars"].as_array().into_iter().flatten() {
            let g = b["interval_seconds"].as_u64().unwrap_or(0);
            let t = b["start_ms"].as_i64().unwrap_or(0);
            let e = grids.entry(g).or_insert((0, i64::MAX, i64::MIN, 0));
            e.0 += 1;
            e.1 = e.1.min(t);
            e.2 = e.2.max(t);
            e.3 += usize::from(b["complete"] == true);
        }
        held.insert(
            k.into(),
            json!(grids.iter().map(|(g, (n, lo, hi, c))| (g.to_string(), json!({"bars": n, "oldest_start_ms": lo, "newest_start_ms": hi, "complete": c}))).collect::<Map<_, _>>()),
        );
    }
    let brti = &first["series"]["brti"]["columns"];
    let markers: Vec<&Value> = brti["v"]
        .as_array()
        .into_iter()
        .flatten()
        .zip(brti["ts"].as_array().into_iter().flatten())
        .filter(|(v, _)| v.is_null())
        .map(|(_, t)| t)
        .collect();
    std::fs::write(
        dir.join("first.json"),
        serde_json::to_string_pretty(&json!({
            "bytes": bytes(&first),
            "call_us": first_us,
            "ms_after_engine_start": now_ms() - engine_start,
            "by_part": first_parts,
            "candle_bars": held,
            "brti_gap_markers_ts": markers,
        }))
        .unwrap(),
    )
    .expect("first.json");
    client.apply(&first);

    let start = Instant::now();
    let start_ms = now_ms();
    let cpu0 = cpu_seconds();
    let mut next = start;
    let mut total = 0usize;
    let mut parts: BTreeMap<String, usize> = BTreeMap::new();
    let mut times: Vec<u64> = Vec::new();
    let (mut sec_bytes, mut sec_polls, mut sec_us, mut sec_max) = (0usize, 0u64, 0u64, 0u64);
    let mut last_second = 0u64;
    let mut last_minute = 0u64;
    let mut last_brti: Option<i64> = client.series.get("brti").and_then(|(_, c)| {
        c.get("ts")
            .and_then(|t| t.as_array())
            .and_then(|a| a.last())
            .and_then(Value::as_i64)
    });
    let mut gaps: Vec<Value> = Vec::new();
    let mut cpu_minute = (cpu0, Instant::now());
    while next < start + Duration::from_secs(seconds) {
        sleep_until(next).await;
        next += Duration::from_millis(200);
        let t = Instant::now();
        let r = engine.delta(&client.request(history_ms));
        let us = t.elapsed().as_micros() as u64;
        let r = serde_json::to_value(r).unwrap();
        let n = bytes(&r);
        total += n;
        for (k, v) in by_part(&r) {
            *parts.entry(k).or_default() += v;
        }
        times.push(us);
        for (ts, v) in client.apply(&r) {
            match v {
                None => gaps.push(json!({"marker_ms": ts, "after_ms": last_brti})),
                Some(_) => {
                    if let Some(prev) = last_brti
                        && ts - prev > 1500
                    {
                        gaps.push(json!({"from_ms": prev, "to_ms": ts, "gap_ms": ts - prev}));
                    }
                    last_brti = Some(ts);
                }
            }
        }
        sec_bytes += n;
        sec_polls += 1;
        sec_us += us;
        sec_max = sec_max.max(us);
        let elapsed = start.elapsed().as_secs();
        if elapsed > last_second {
            writeln!(
                lines,
                "{}",
                json!({"second": last_second, "bytes": sec_bytes, "polls": sec_polls,
                       "call_us_mean": sec_us / sec_polls.max(1), "call_us_max": sec_max})
            )
            .ok();
            last_second = elapsed;
            (sec_bytes, sec_polls, sec_us, sec_max) = (0, 0, 0, 0);
        }
        if elapsed / 60 > last_minute {
            last_minute = elapsed / 60;
            let cpu = cpu_seconds();
            let cpu_pct =
                100. * (cpu - cpu_minute.0) / cpu_minute.1.elapsed().as_secs_f64().max(1.);
            cpu_minute = (cpu, Instant::now());
            let market = client.section("market").clone();
            let ticker = market["ticker"].as_str().unwrap_or("").to_string();
            let rest = if ticker.is_empty() {
                Value::Null
            } else {
                rest_market(&http, &ticker).await
            };
            let sources: Vec<Value> = client
                .section("sources")
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| json!([s["id"], s["state"], s["reconnects"], s["last_error"]]))
                .collect();
            writeln!(
                minutes,
                "{}",
                json!({"minute": last_minute, "rss_kb": proc_status("VmRSS:"),
                       "process_cpu_pct_last_minute": cpu_pct,
                       "get_delta_bytes_so_far": total,
                       "market": {"ticker": ticker, "volume": market["volume"], "volume_source": market["volume_source"],
                                  "volume_received_ms": market["volume_received_ms"],
                                  "open_interest": market["open_interest"], "open_interest_source": market["open_interest_source"]},
                       "rest": rest,
                       "kalshi_trades_qty_for_ticker": client.traded(&ticker),
                       "sources": sources})
            )
            .ok();
            minutes.flush().ok();
            lines.flush().ok();
        }
    }
    let end_ms = now_ms();
    let window_s = (end_ms - start_ms) as f64 / 1000.;
    let cpu = cpu_seconds() - cpu0;
    let t = Instant::now();
    let full_end = serde_json::to_value(engine.delta(&DeltaRequest {
        history_ms: Some(history_ms),
        ..DeltaRequest::default()
    }))
    .unwrap();
    let full_end_us = t.elapsed().as_micros() as u64;
    let mut sorted = times.clone();
    sorted.sort_unstable();
    let mut rates: Vec<(String, f64)> = parts
        .iter()
        .map(|(k, v)| (k.clone(), *v as f64 / window_s))
        .collect();
    rates.sort_by(|a, b| b.1.total_cmp(&a.1));
    std::fs::write(
        dir.join("summary.json"),
        serde_json::to_string_pretty(&json!({
            "seconds": seconds,
            "window_s": window_s,
            "polls": times.len(),
            "get_delta_bytes_per_s": total as f64 / window_s,
            "bytes_per_s_by_part": rates.iter().map(|(k, v)| json!([k, (v * 10.).round() / 10.])).collect::<Vec<_>>(),
            "first_reply_bytes": bytes(&first),
            "first_reply_call_us": first_us,
            "full_reply_at_end_bytes": bytes(&full_end),
            "full_reply_at_end_call_us": full_end_us,
            "full_reply_at_end_by_part": by_part(&full_end),
            "call_us": {"mean": times.iter().sum::<u64>() / times.len().max(1) as u64,
                        "p50": percentile(&sorted, 0.5), "p95": percentile(&sorted, 0.95),
                        "p99": percentile(&sorted, 0.99), "max": sorted.last()},
            "process_cpu_seconds": cpu,
            "process_cpu_pct": 100. * cpu / window_s,
            "rss_kb_end": proc_status("VmRSS:"),
            "brti_gaps": gaps,
            "candle_bars_held": client.candles,
            "sources_end": client.section("sources"),
        }))
        .unwrap(),
    )
    .expect("summary.json");
    lines.flush().ok();
    minutes.flush().ok();
    engine.shutdown();
    let _ = runner.await;
}
