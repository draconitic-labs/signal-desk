//! Bounded read-only probe of the Kalshi channels package B2b uses. Writes public
//! frames only; no credential is printed.
//!
//! probe_more OUT.jsonl SECONDS TICKERS ADD_TICKER [PYTH_SYMBOLS]
//!
//! - `cfbenchmarks_value_5hz` for the eight other 15-minute coins' CF indices;
//! - `ticker` with `send_initial_snapshot` for the comma-separated TICKERS;
//! - once that subscription answers, `update_subscription` `add_markets`
//!   ADD_TICKER (initial snapshot) and then `delete_markets` it again;
//! - a second `ticker` subscribe naming a ticker that does not exist;
//! - when PYTH_SYMBOLS (comma-separated) are given, a `pyth_value` subscribe for them.
//!
//! Lifecycle frames are not subscribed. Every frame is written with its local
//! receipt time.
use futures_util::{SinkExt, StreamExt};
use signal_desk_core::{Config, connect_kalshi, now_ms};
use serde_json::{Value, json};
use std::io::Write;
use tokio_tungstenite::tungstenite::Message;

const INDICES: [&str; 8] = [
    "ETHUSD_RTI",
    "SOLUSD_RTI",
    "XRPUSD_RTI",
    "DOGEUSD_RTI",
    "BNBUSD_RTI",
    "HYPEUSD_RTI",
    "NEARUSD_RTI",
    "ZECUSD_RTI",
];

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = args.get(1).expect("output path");
    let seconds: i64 = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(60)
        .clamp(1, 600);
    let tickers: Vec<String> = args
        .get(3)
        .map(|s| s.split(',').map(str::to_owned).collect())
        .unwrap_or_default();
    let add = args.get(4).cloned().unwrap_or_default();
    let pyth: Option<Vec<String>> = args
        .get(5)
        .map(|s| s.split(',').map(str::to_owned).collect());
    let mut file = std::io::BufWriter::new(std::fs::File::create(out).expect("output file"));
    let mut ws = match connect_kalshi(&Config::load()).await {
        Ok(ws) => ws,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let mut cmds = vec![
        json!({"id":1,"cmd":"subscribe","params":{"channels":["cfbenchmarks_value_5hz"],"index_ids":INDICES}}),
        json!({"id":2,"cmd":"subscribe","params":{"channels":["ticker"],"market_tickers":tickers,"send_initial_snapshot":true}}),
        json!({"id":3,"cmd":"subscribe","params":{"channels":["ticker"],"market_tickers":["KXETH15M-26JAN010000-00X"],"send_initial_snapshot":true}}),
    ];
    if let Some(p) = &pyth {
        cmds.push(json!({"id":6,"cmd":"subscribe","params":{"channels":["pyth_value"],"underlying_tickers":p}}));
    }
    for cmd in cmds {
        writeln!(file, "{}", json!({"local_ms":now_ms(),"sent":cmd})).ok();
        ws.send(Message::Text(cmd.to_string().into()))
            .await
            .expect("send");
    }
    let start = now_ms();
    let end = start + seconds * 1000;
    let mut ticker_sid: Option<u64> = None;
    let mut added_at: Option<i64> = None;
    let mut deleted = false;
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(100));
    loop {
        let now = now_ms();
        if now >= end {
            break;
        }
        if let (Some(sid), None) = (ticker_sid, added_at)
            && !add.is_empty()
        {
            let cmd = json!({"id":4,"cmd":"update_subscription","params":{"sid":sid,"action":"add_markets","market_tickers":[add],"send_initial_snapshot":true}});
            writeln!(file, "{}", json!({"local_ms":now,"sent":cmd})).ok();
            ws.send(Message::Text(cmd.to_string().into()))
                .await
                .expect("send");
            added_at = Some(now);
        }
        if let (Some(sid), Some(at), false) = (ticker_sid, added_at, deleted)
            && now - at > 10_000
        {
            let cmd = json!({"id":5,"cmd":"update_subscription","params":{"sid":sid,"action":"delete_markets","market_tickers":[add]}});
            writeln!(file, "{}", json!({"local_ms":now,"sent":cmd})).ok();
            ws.send(Message::Text(cmd.to_string().into()))
                .await
                .expect("send");
            deleted = true;
        }
        tokio::select! {
            _ = tick.tick() => {}
            frame = ws.next() => {
                let received = now_ms();
                match frame {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                        if v["type"] == "subscribed" && v["id"] == 2 {
                            ticker_sid = v["msg"]["sid"].as_u64();
                        }
                        writeln!(file, "{}", json!({"local_ms":received,"frame":v})).ok();
                    }
                    Some(Ok(Message::Ping(p))) => { let _ = ws.send(Message::Pong(p)).await; }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => { writeln!(file, "{}", json!({"local_ms":received,"probe":"error","detail":e.to_string()})).ok(); break; }
                    None => break,
                }
            }
        }
    }
    writeln!(
        file,
        "{}",
        json!({"local_ms":now_ms(),"probe":"end","start_ms":start})
    )
    .ok();
    let _ = ws.close(None).await;
}
