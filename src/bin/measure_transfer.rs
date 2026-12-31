//! Bounded live measurement of what the interface receives.
//!
//! measure_transfer SECONDS
//!
//! Runs the engine live (credential through Config::load(); history folder from
//! SIGNAL_DESK_HISTORY_DIR when set) and, for SECONDS after a 20 s warm-up:
//! - serializes get_snapshot every 250 ms (the current 4 Hz poll), also without
//!   the fields this round added (the master-era field set);
//! - polls get_delta every 200 ms with a client cursor, as CONTRACT.md's reducer;
//! - counts BRTI points arriving through the `brti` series per second.
//!
//! Byte counts are the serde_json bodies Tauri returns for those commands.
//! Prints one JSON object per second and a summary; no credential is printed.
use signal_desk_core::{Config, DeltaRequest, Engine};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::time::{Duration, Instant, sleep_until};

/// get_snapshot without the fields added in this round.
fn master_fields(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        o.remove("rollover");
        o.remove("coinbase");
    }
    for (path, keys) in [
        ("benchmark", &["channel", "settlement"][..]),
        (
            "market",
            &[
                "strike_source",
                "computed_strike",
                "computed_strike_count",
                "strike_confirmed_ms",
                "strike_decimals",
                "identity_source",
            ][..],
        ),
        (
            "previous_market",
            &["computed_expiration_value", "computed_count"][..],
        ),
        (
            "diagnostics",
            &[
                "benchmark_values_5hz",
                "history_loaded_records",
                "history_bytes_written",
                "history_write_errors",
            ][..],
        ),
    ] {
        if let Some(o) = v[path].as_object_mut() {
            for k in keys {
                o.remove(*k);
            }
        }
    }
    v
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let seconds: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(60)
        .clamp(5, 600);
    let engine = Engine::new(Config::load());
    let runner = tokio::spawn(engine.clone().run());
    tokio::time::sleep(Duration::from_secs(20)).await;

    let mut cursor = DeltaRequest {
        history_ms: Some(30 * 60 * 1000),
        ..DeltaRequest::default()
    };
    let first = engine.delta(&cursor);
    let first_bytes = serde_json::to_vec(&first).unwrap().len();
    let apply = |r: &signal_desk_core::DeltaResponse, c: &mut DeltaRequest| {
        c.session = Some(r.session.clone());
        for (k, s) in &r.sections {
            c.sections.insert((*k).into(), s.version);
        }
        for (k, s) in &r.series {
            c.series.insert((*k).into(), s.last_seq);
        }
        if let Some(cd) = &r.candles {
            c.candles = Some(cd.revision);
        }
    };
    apply(&first, &mut cursor);
    let snap0: Value = serde_json::to_value(engine.snapshot()).unwrap();
    let sizes = |v: &Value| {
        json!({
            "total": serde_json::to_vec(v).unwrap().len(),
            "history.benchmark": serde_json::to_vec(&v["history"]["benchmark"]).unwrap().len(),
            "history.benchmark_points": v["history"]["benchmark"].as_array().map_or(0, Vec::len),
            "history.quotes": serde_json::to_vec(&v["history"]["quotes"]).unwrap().len(),
            "history.quotes_points": v["history"]["quotes"].as_array().map_or(0, Vec::len),
            "context.candles": serde_json::to_vec(&v["context"]["candles"]).unwrap().len(),
            "context.candles_count": v["context"]["candles"].as_array().map_or(0, Vec::len),
        })
    };
    println!(
        "{}",
        json!({"start": {"get_delta_full_reply_bytes": first_bytes, "full_reply_series_points": first.series.iter().map(|(k, s)| (k.to_string(), s.columns["seq"].len())).collect::<BTreeMap<_, _>>(), "get_snapshot": sizes(&snap0), "get_snapshot_master_fields": sizes(&master_fields(snap0.clone()))}})
    );

    let start = Instant::now();
    let mut next_snap = start;
    let mut next_delta = start;
    let (mut tot_snap, mut tot_master, mut tot_delta, mut tot_points) =
        (0usize, 0usize, 0usize, 0usize);
    let mut per_second_points = Vec::new();
    let mut by_part: BTreeMap<String, usize> = BTreeMap::new();
    // Coinbase best bid/offer: changes seen at the 4 Hz polls, and how many of
    // them came with no new Coinbase trade since the previous poll.
    let (mut cb_changes, mut cb_changes_without_trade) = (0usize, 0usize);
    let mut cb_last: Option<(Value, Value, Value)> = None;
    for second in 0..seconds {
        let end = start + Duration::from_secs(second + 1);
        let (mut snap_b, mut master_b, mut delta_b, mut points, mut polls, mut snaps) =
            (0, 0, 0, 0, 0, 0);
        while next_snap < end || next_delta < end {
            if next_snap <= next_delta {
                sleep_until(next_snap).await;
                let v = serde_json::to_value(engine.snapshot()).unwrap();
                let cb = (
                    v["coinbase"]["bid"].clone(),
                    v["coinbase"]["ask"].clone(),
                    v["coinbase"]["trades"][0]["id"].clone(),
                );
                if let Some(last) = &cb_last
                    && (last.0 != cb.0 || last.1 != cb.1)
                {
                    cb_changes += 1;
                    if last.2 == cb.2 {
                        cb_changes_without_trade += 1;
                    }
                }
                cb_last = Some(cb);
                snap_b += serde_json::to_vec(&v).unwrap().len();
                master_b += serde_json::to_vec(&master_fields(v)).unwrap().len();
                snaps += 1;
                next_snap += Duration::from_millis(250);
            } else {
                sleep_until(next_delta).await;
                let r = engine.delta(&cursor);
                delta_b += serde_json::to_vec(&r).unwrap().len();
                for (k, v) in &r.sections {
                    *by_part.entry(format!("section {k}")).or_default() +=
                        serde_json::to_vec(v).unwrap().len();
                }
                for (k, v) in &r.series {
                    *by_part.entry(format!("series {k}")).or_default() +=
                        serde_json::to_vec(v).unwrap().len();
                }
                if let Some(c) = &r.candles {
                    *by_part.entry("candles".into()).or_default() +=
                        serde_json::to_vec(c).unwrap().len();
                }
                if let Some(b) = r.series.get("brti").filter(|b| !b.reset) {
                    points += b.columns["v"].iter().filter(|v| !v.is_null()).count();
                }
                apply(&r, &mut cursor);
                polls += 1;
                next_delta += Duration::from_millis(200);
            }
        }
        tot_snap += snap_b;
        tot_master += master_b;
        tot_delta += delta_b;
        tot_points += points;
        per_second_points.push(points);
        println!(
            "{}",
            json!({"second": second, "get_snapshot_calls": snaps, "get_snapshot_bytes": snap_b, "get_snapshot_master_fields_bytes": master_b, "get_delta_calls": polls, "get_delta_bytes": delta_b, "brti_points": points})
        );
    }
    let n = seconds as f64;
    let snap1: Value = serde_json::to_value(engine.snapshot()).unwrap();
    println!(
        "{}",
        json!({"summary": {
            "seconds": seconds,
            "get_snapshot_bytes_per_s": tot_snap as f64 / n,
            "get_snapshot_master_fields_bytes_per_s": tot_master as f64 / n,
            "get_delta_bytes_per_s": tot_delta as f64 / n,
            "brti_points_per_s": tot_points as f64 / n,
            "coinbase_bbo_changes_at_4hz_polls": cb_changes,
            "coinbase_bbo_changes_with_no_new_trade": cb_changes_without_trade,
            "get_delta_bytes_per_s_by_part": by_part.iter().map(|(k, v)| (k.clone(), *v as f64 / n)).collect::<BTreeMap<_, _>>(),
            "brti_points_per_s_min": per_second_points.iter().min(),
            "brti_points_per_s_max": per_second_points.iter().max(),
            "end_get_snapshot": sizes(&snap1),
            "end_get_snapshot_master_fields": sizes(&master_fields(snap1)),
        }})
    );
    engine.shutdown();
    let _ = runner.await;
}
