//! Bounded read-only Kalshi WebSocket probe. Writes public frames only.
//!
//! kalshi_probe OUT.jsonl SECONDS [NEXT_TICKER SUBSCRIBE_AT_MS]
//!
//! Subscribes BRTI on `cfbenchmarks_value_5hz` and `cfbenchmarks_value`, plus
//! `market_lifecycle_v2`. When NEXT_TICKER is given, subscribes its
//! orderbook_delta, ticker and trade channels at SUBSCRIBE_AT_MS (unix ms).
//! Every BRTI and KXBTC15M frame is written with its local receipt time; other
//! lifecycle frames are only counted.
use futures_util::{SinkExt, StreamExt};
use signal_desk_core::{Config, connect_kalshi, now_ms};
use serde_json::{Value, json};
use std::io::Write;
use tokio_tungstenite::tungstenite::Message;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = args.get(1).expect("output path");
    let seconds: i64 = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(60)
        .clamp(1, 600);
    let next = args.get(3).cloned();
    let at: i64 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut file = std::io::BufWriter::new(std::fs::File::create(out).expect("output file"));
    let mut ws = match connect_kalshi(&Config::load()).await {
        Ok(ws) => ws,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    for cmd in [
        json!({"id":1,"cmd":"subscribe","params":{"channels":["cfbenchmarks_value_5hz"],"index_ids":["BRTI"]}}),
        json!({"id":2,"cmd":"subscribe","params":{"channels":["cfbenchmarks_value"],"index_ids":["BRTI"]}}),
        json!({"id":3,"cmd":"subscribe","params":{"channels":["market_lifecycle_v2"]}}),
    ] {
        ws.send(Message::Text(cmd.to_string().into()))
            .await
            .expect("send");
    }
    let start = now_ms();
    let end = start + seconds * 1000;
    let mut subscribed_next = next.is_none();
    let mut sid_5hz: Option<u64> = None;
    let mut asked_indexlist = false;
    let mut other_lifecycle = 0u64;
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(100));
    loop {
        let now = now_ms();
        if now >= end {
            break;
        }
        if !subscribed_next && now >= at {
            let t = next.clone().unwrap();
            for (id, cmd) in [
                (
                    10,
                    json!({"channels":["orderbook_delta"],"market_tickers":[t],"use_yes_price":true,"update_interval_ms":0}),
                ),
                (11, json!({"channels":["ticker"],"market_tickers":[t]})),
                (12, json!({"channels":["trade"],"market_tickers":[t]})),
            ] {
                let cmd = json!({"id":id,"cmd":"subscribe","params":cmd});
                ws.send(Message::Text(cmd.to_string().into()))
                    .await
                    .expect("send");
            }
            writeln!(
                file,
                "{}",
                json!({"local_ms":now,"probe":"subscribed_next","ticker":t})
            )
            .ok();
            subscribed_next = true;
        }
        if let (Some(sid), false) = (sid_5hz, asked_indexlist) {
            let cmd = json!({"id":4,"cmd":"update_subscription","params":{"sids":[sid],"action":"indexlist"}});
            ws.send(Message::Text(cmd.to_string().into()))
                .await
                .expect("send");
            asked_indexlist = true;
        }
        tokio::select! {
            _ = tick.tick() => {}
            frame = ws.next() => {
                let received = now_ms();
                match frame {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                        let kind = v["type"].as_str().unwrap_or("");
                        if kind == "subscribed" && v["msg"]["channel"] == "cfbenchmarks_value_5hz" {
                            sid_5hz = v["msg"]["sid"].as_u64();
                        }
                        let ticker = v["msg"]["market_ticker"].as_str().unwrap_or("");
                        let keep = kind != "market_lifecycle_v2" || ticker.starts_with("KXBTC15M-");
                        if keep {
                            writeln!(file, "{}", json!({"local_ms":received,"frame":v})).ok();
                        } else {
                            other_lifecycle += 1;
                        }
                    }
                    Some(Ok(Message::Ping(p))) => { let _ = ws.send(Message::Pong(p)).await; }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => { writeln!(file, "{}", json!({"local_ms":received,"probe":"error","detail":e.to_string()})).ok(); break; }
                    None => break,
                }
            }
        }
    }
    writeln!(file, "{}", json!({"local_ms":now_ms(),"probe":"end","start_ms":start,"other_lifecycle_frames":other_lifecycle})).ok();
    let _ = ws.close(None).await;
}
