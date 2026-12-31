//! Bounded live measurement of the round-2 feeds.
//!
//! measure_feeds SECONDS
//!
//! Runs the engine live (credential through Config::load(); history folder from
//! SIGNAL_DESK_HISTORY_DIR when set) and, for SECONDS after a 20 s warm-up:
//! - polls get_delta every 200 ms with a client cursor, as CONTRACT.md's reducer,
//!   and counts reply bytes per section and series;
//! - every 60 s prints each round-2 socket's counters and the process RSS;
//! - at the end prints, per socket: messages, data messages, data rate over the
//!   window, reconnects, last error, and its last value with that value's age.
//!
//! Prints one JSON object per line; no credential is printed.
use signal_desk_core::{Config, DeltaRequest, Engine, now_ms};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::time::{Duration, Instant, sleep_until};

fn rss_kb() -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
}

/// The value each socket feeds and the time it was received, read from the
/// sections the interface gets.
fn last_value(id: &str, snap: &Value, now: i64) -> Value {
    let age = |t: &Value| t.as_i64().map(|t| now - t);
    let row = |list: &Value, key: &str, val: &str| -> Value {
        list.as_array()
            .and_then(|a| a.iter().find(|r| r[key] == val))
            .cloned()
            .unwrap_or(Value::Null)
    };
    match id {
        "gemini" | "lmax" | "bullish" | "cryptocom" => {
            let r = row(&snap["constituents"]["venues"], "venue", id);
            json!({"mid": r["mid"], "mid_minus_brti_bp": r["mid_minus_brti_bp"], "from_median_pct": r["from_median_pct"], "age_ms": r["receipt_age_ms"]})
        }
        "binance_spot" => {
            let b = &snap["binance"];
            json!({"spot_mid_usdt": b["spot"]["mid"], "spot_mid_usd": b["spot_mid_usd"], "coinbase_premium_bp": b["coinbase_premium_bp"], "flow_net_btc": b["spot_flow"]["net_btc"], "age_ms": age(&b["spot"]["received_ms"])})
        }
        "binance_futures" => {
            let p = &snap["binance"]["perp"];
            json!({"mark": p["mark"], "funding_8h_bp": p["rate_8h_bp"], "next_funding_ms": p["next_funding_ms"], "perp_flow_net_btc": snap["binance"]["perp_flow"]["net_btc"], "age_ms": age(&p["received_ms"])})
        }
        "kraken_fx" => {
            let eur = row(&snap["macro"]["fx"], "pair", "EUR/USD");
            json!({"usdt_usd": snap["binance"]["usdt_usd"]["mid"], "eur_usd": eur["mid"], "eur_change_15m_bp": eur["change_15m_bp"], "paxg": snap["macro"]["gold"]["mid"], "age_ms": age(&eur["received_ms"])})
        }
        "hyperliquid_xyz" => {
            let sp = row(&snap["macro"]["hyperliquid"], "coin", "xyz:SP500");
            json!({"sp500_mark": sp["mark"], "change_15m_pct": sp["change_15m_pct"], "change_60m_pct": sp["change_60m_pct"], "reference_60m": sp["reference_60m"], "volume_24h_usd": sp["volume_24h_usd"], "age_ms": age(&sp["received_ms"])})
        }
        "deribit_iv" => {
            let iv = &snap["implied_vol"];
            json!({"dvol": iv["dvol"], "dvol_15m_bp": iv["dvol_implied_15m_bp"], "atm": iv["atm"]["instrument"], "atm_mark_iv": iv["atm"]["mark_iv"], "atm_15m_bp": iv["atm"]["implied_15m_bp"], "age_ms": age(&iv["dvol_received_ms"])})
        }
        _ => {
            let venue = match id {
                "cryptocom_perp" => "cryptocom",
                v => v,
            };
            let f = row(&snap["derivatives"]["funding"], "venue", venue);
            let oi = row(&snap["derivatives"]["open_interest"], "venue", venue);
            json!({"funding_rate": f["rate"], "interval_hours": f["interval_hours"], "funding_8h_bp": f["rate_8h_bp"], "oi_btc": oi["btc"], "oi_usd": oi["usd"], "oi_change_15m_btc": oi["change_15m_btc"], "age_ms": age(&f["received_ms"])})
        }
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let seconds: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(60)
        .clamp(5, 3600);
    let engine = Engine::new(Config::load());
    let runner = tokio::spawn(engine.clone().run());
    tokio::time::sleep(Duration::from_secs(20)).await;
    println!(
        "{}",
        json!({"warmup_done_ms": now_ms(), "rss_kb": rss_kb()})
    );

    let mut cursor = DeltaRequest {
        history_ms: Some(30 * 60 * 1000),
        ..DeltaRequest::default()
    };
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
    let first = engine.delta(&cursor);
    println!(
        "{}",
        json!({"get_delta_full_reply_bytes": serde_json::to_vec(&first).unwrap().len()})
    );
    apply(&first, &mut cursor);

    let start_ms = now_ms();
    let stats0: BTreeMap<String, (u64, u64)> = engine
        .feed_stats()
        .into_iter()
        .map(|s| (s.id.to_string(), (s.messages, s.accepted)))
        .collect();
    let start = Instant::now();
    let mut next = start;
    let mut total = 0usize;
    let mut by_part: BTreeMap<String, usize> = BTreeMap::new();
    let mut liquidation_rows = 0usize;
    // Every liquidation row received in the window: (venue, side, qty, usd).
    let mut liquidations: Vec<Value> = Vec::new();
    let mut premium_rows = 0usize;
    let mut polls = 0usize;
    while next < start + Duration::from_secs(seconds) {
        sleep_until(next).await;
        let r = engine.delta(&cursor);
        total += serde_json::to_vec(&r).unwrap().len();
        for (k, v) in &r.sections {
            *by_part.entry(format!("section {k}")).or_default() +=
                serde_json::to_vec(v).unwrap().len();
        }
        for (k, v) in &r.series {
            *by_part.entry(format!("series {k}")).or_default() +=
                serde_json::to_vec(v).unwrap().len();
            if !v.reset {
                let n = v.columns["seq"].len();
                match *k {
                    "liquidations" => {
                        liquidation_rows += n;
                        for i in 0..n {
                            liquidations.push(json!({
                                "ts": v.columns["ts"][i],
                                "venue": v.columns["venue"][i],
                                "side": v.columns["side"][i],
                                "qty": v.columns["qty"][i],
                                "price": v.columns["price"][i],
                                "usd": v.columns["usd"][i],
                            }));
                        }
                    }
                    "premium" => premium_rows += n,
                    _ => {}
                }
            }
        }
        if let Some(c) = &r.candles {
            *by_part.entry("candles".into()).or_default() += serde_json::to_vec(c).unwrap().len();
        }
        apply(&r, &mut cursor);
        polls += 1;
        next += Duration::from_millis(200);
        let elapsed = next.duration_since(start).as_millis();
        if elapsed.is_multiple_of(60_000) {
            let stats: Vec<Value> = engine
                .feed_stats()
                .into_iter()
                .map(|s| json!({"id": s.id, "state": s.state, "messages": s.messages, "accepted": s.accepted, "reconnects": s.reconnects, "last_error": s.last_error}))
                .collect();
            println!(
                "{}",
                json!({"minute": elapsed / 60_000, "rss_kb": rss_kb(), "get_delta_bytes_so_far": total, "feeds": stats})
            );
        }
    }
    let end_ms = now_ms();
    let window_s = (end_ms - start_ms) as f64 / 1000.;
    let snap = serde_json::to_value(engine.snapshot()).unwrap();
    let feeds: Vec<Value> = engine
        .feed_stats()
        .into_iter()
        .map(|s| {
            let (m0, a0) = stats0.get(s.id).copied().unwrap_or((0, 0));
            json!({
                "id": s.id,
                "state": s.state,
                "connects": s.connects,
                "reconnects": s.reconnects,
                "messages_total": s.messages,
                "data_messages_total": s.accepted,
                "data_messages_in_window": s.accepted - a0,
                "data_rate_per_s": (s.accepted - a0) as f64 / window_s,
                "message_rate_per_s": (s.messages - m0) as f64 / window_s,
                "bytes_total": s.bytes,
                "last_data_age_ms": s.last_accepted_ms.map(|t| end_ms - t),
                "last_source_age_ms": s.last_source_ms.map(|t| end_ms - t),
                "last_error": s.last_error,
                "last_error_age_ms": s.last_error_ms.map(|t| end_ms - t),
                "last_value": last_value(s.id, &snap, end_ms),
            })
        })
        .collect();
    println!(
        "{}",
        json!({"summary": {
            "seconds": seconds,
            "window_s": window_s,
            "get_delta_polls": polls,
            "get_delta_bytes_per_s": total as f64 / window_s,
            "get_delta_bytes_per_s_by_part": by_part.iter().map(|(k, v)| (k.clone(), *v as f64 / window_s)).collect::<BTreeMap<_, _>>(),
            "liquidation_rows_in_window": liquidation_rows,
            "liquidation_rows": liquidations,
            "premium_rows_in_window": premium_rows,
            "rss_kb_end": rss_kb(),
            "feeds": feeds,
            "sections_end": {
                "constituents": snap["constituents"],
                "binance": snap["binance"],
                "derivatives": snap["derivatives"],
                "implied_vol": snap["implied_vol"],
                "macro": snap["macro"],
            },
            "sources_end": snap["sources"],
        }})
    );
    engine.shutdown();
    let _ = runner.await;
}
