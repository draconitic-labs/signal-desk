//! Fixed public market-data workers; no credentials or account endpoints.
use crate::context::{Candle, ContextEngine, Trade};
use chrono::DateTime;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::time::{Duration, sleep, timeout};
use tokio_tungstenite::{connect_async, tungstenite::Message};
fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
}
fn stamp(v: &Value) -> Option<i64> {
    DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|t| t.timestamp_millis())
}
fn clock_valid(ts: i64, receipt: i64) -> bool {
    ts <= receipt + 2000 && ts >= receipt - 60_000
}
pub(crate) async fn run(e: ContextEngine) {
    tokio::join!(
        kraken(e.clone(), 1),
        kraken(e.clone(), 5),
        socket(e.clone(), 1),
        socket(e, 2)
    );
}
async fn pause(e: &ContextEngine, seconds: u64) {
    for _ in 0..seconds * 4 {
        if e.stopped() {
            break;
        }
        sleep(Duration::from_millis(250)).await;
    }
}
async fn bootstrap(e: &ContextEngine, interval: u32) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
    else {
        return;
    };
    for minutes in [interval] {
        if e.stopped() {
            return;
        }
        let Ok(r) = client
            .get("https://api.kraken.com/0/public/OHLC")
            .query(&[("pair", "XBTUSD"), ("interval", &minutes.to_string())])
            .send()
            .await
        else {
            continue;
        };
        let Ok(v) = r.json::<Value>().await else {
            continue;
        };
        let Some(rows) = v["result"].as_object().and_then(|o| {
            o.iter()
                .find(|(k, _)| k.as_str() != "last")
                .and_then(|(_, v)| v.as_array())
        }) else {
            continue;
        };
        let receipt = now();
        for (i, r) in rows.iter().enumerate() {
            let Some(a) = r.as_array().filter(|a| a.len() >= 8) else {
                continue;
            };
            let Some(start) = a[0].as_i64().map(|n| n * 1000) else {
                continue;
            };
            let Some((open, high, low, close, volume)) = ohlcv(&a[1], &a[2], &a[3], &a[4], &a[6])
            else {
                continue;
            };
            e.insert_bar(
                Candle {
                    interval_seconds: minutes * 60,
                    start_ms: start,
                    open,
                    high,
                    low,
                    close,
                    vwap: number(&a[5]),
                    volume_btc: volume,
                    trades: a[7].as_u64().unwrap_or(0),
                    complete: i + 1 < rows.len() && start + i64::from(minutes) * 60_000 <= receipt,
                },
                receipt,
                false,
            );
        }
        let mut s = e.inner.lock().unwrap();
        if s.candle_source.received_ms.is_none() {
            s.candle_source.state = "bootstrap".into();
            s.candle_source.received_ms = Some(receipt);
        }
    }
}
fn ohlcv(
    o: &Value,
    h: &Value,
    l: &Value,
    c: &Value,
    v: &Value,
) -> Option<(f64, f64, f64, f64, f64)> {
    Some((number(o)?, number(h)?, number(l)?, number(c)?, number(v)?))
}
async fn kraken(e: ContextEngine, interval: u32) {
    while !e.stopped() {
        // Bootstrap precedes stream connection, so REST can never race a newer live frame.
        bootstrap(&e, interval).await;
        let Ok(Ok((mut ws, _))) = timeout(
            Duration::from_secs(10),
            connect_async("wss://ws.kraken.com/v2"),
        )
        .await
        else {
            pause(&e, 3).await;
            continue;
        };
        // Kraken permits only one OHLC interval per symbol on each connection.
        let mut requests = vec![
            json!({"method":"subscribe","params":{"channel":"ohlc","symbol":["BTC/USD"],"interval":interval}}),
        ];
        if interval == 1 {
            requests.push(json!({"method":"subscribe","params":{"channel":"trade","symbol":["BTC/USD"],"snapshot":false}}));
        }
        for req in requests {
            if ws
                .send(Message::Text(req.to_string().into()))
                .await
                .is_err()
            {
                break;
            }
        }
        if interval == 1 {
            let mut s = e.inner.lock().unwrap();
            s.trades.clear();
            s.flow_since = None;
            s.flow_connected = true;
            s.flow_received = None;
            s.flow_source = None;
        }
        let mut useful = now();
        while !e.stopped() {
            let frame = tokio::select! {v=timeout(Duration::from_secs(20),ws.next())=>v,_=sleep(Duration::from_millis(250))=>{if now()-useful>60_000 {break}continue}};
            let Ok(Some(Ok(msg))) = frame else { break };
            match msg {
                Message::Text(text) => {
                    let Ok(v) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if decode_kraken(&e, &v, now()) {
                        useful = now();
                    }
                }
                Message::Ping(p) => {
                    if ws.send(Message::Pong(p)).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = timeout(Duration::from_secs(1), ws.close(None)).await;
        {
            let mut s = e.inner.lock().unwrap();
            if interval == 1 {
                s.flow_connected = false;
                s.flow_since = None;
            }
            s.candle_source.state = "reconnecting".into();
        }
        pause(&e, 3).await;
    }
}
fn decode_kraken(e: &ContextEngine, v: &Value, receipt: i64) -> bool {
    let Some(rows) = v["data"].as_array() else {
        return false;
    };
    let mut accepted = false;
    if v["channel"] == "ohlc" {
        for r in rows {
            if r["symbol"] != "BTC/USD" {
                continue;
            }
            let Some(interval) = r["interval"].as_u64().filter(|i| [1, 5].contains(i)) else {
                continue;
            };
            let Some(start) = stamp(&r["interval_begin"]) else {
                continue;
            };
            let Some((open, high, low, close, volume)) =
                ohlcv(&r["open"], &r["high"], &r["low"], &r["close"], &r["volume"])
            else {
                continue;
            };
            if start > receipt + 2000 {
                continue;
            }
            let grid = interval as u32 * 60; // A later observed interval closes prior intervals; silence alone never invents bars.
            let bar = Candle {
                interval_seconds: grid,
                start_ms: start,
                open,
                high,
                low,
                close,
                vwap: number(&r["vwap"]),
                volume_btc: volume,
                trades: r["trades"].as_u64().unwrap_or(0),
                complete: false,
            };
            if !crate::context::valid_bar(&bar) {
                continue;
            }
            {
                let mut s = e.inner.lock().unwrap();
                let mut completed = Vec::new();
                for b in s
                    .bars
                    .values_mut()
                    .filter(|b| b.interval_seconds == grid && b.start_ms < start && !b.complete)
                {
                    b.complete = true;
                    completed.push((b.interval_seconds, b.start_ms));
                }
                for key in completed {
                    s.changed(key);
                }
                // OHLC supplies interval starts, not an event timestamp. The deprecated
                // row timestamp has the same meaning; receipt remains a separate clock.
                s.candle_source.source_ms = None;
            }
            e.insert_bar(bar, receipt, true);
            accepted = true;
        }
    }
    if v["channel"] == "trade" && v["type"] == "update" {
        let mut s = e.inner.lock().unwrap();
        for r in rows {
            if r["symbol"] != "BTC/USD" {
                continue;
            }
            let Some(ts) = stamp(&r["timestamp"]) else {
                continue;
            };
            let timely = (0..=15_000).contains(&(receipt - ts));
            // Delayed traffic cannot attest continuous coverage of the current window.
            if !timely {
                s.flow_since = None;
            }
            if !clock_valid(ts, receipt) {
                continue;
            }
            let Some(id) = r["trade_id"].as_u64() else {
                continue;
            };
            let Some(price) = number(&r["price"]).filter(|p| *p > 0.) else {
                continue;
            };
            let Some(qty) = number(&r["qty"]).filter(|q| *q > 0.) else {
                continue;
            };
            let buy = match r["side"].as_str() {
                Some("buy") => true,
                Some("sell") => false,
                _ => continue,
            };
            if s.trades.iter().any(|t| t.id == id) {
                continue;
            }
            if s.trades.len() >= 20_000 {
                s.trades.pop_front();
                s.flow_since = Some(receipt);
            }
            s.trades.push_back(Trade {
                id,
                ts,
                price,
                qty,
                buy,
            });
            if timely {
                s.flow_since.get_or_insert(receipt);
            }
            s.flow_source = Some(s.flow_source.map_or(ts, |old| old.max(ts)));
            s.flow_received = Some(receipt);
            accepted = true;
        }
        s.trades.retain(|t| t.ts > receipt - 60_000);
    }
    accepted
}
async fn socket(e: ContextEngine, lane: u8) {
    let (url, request) = if lane == 1 {
        (
            "wss://ws.bitstamp.net",
            json!({"event":"bts:subscribe","data":{"channel":"order_book_btcusd"}}),
        )
    } else {
        (
            "wss://www.deribit.com/ws/api/v2",
            json!({"jsonrpc":"2.0","id":1,"method":"public/subscribe","params":{"channels":["ticker.BTC-PERPETUAL.100ms"]}}),
        )
    };
    while !e.stopped() {
        if let Ok(Ok((mut ws, _))) = timeout(Duration::from_secs(10), connect_async(url)).await {
            if ws
                .send(Message::Text(request.to_string().into()))
                .await
                .is_ok()
            {
                let mut useful = now();
                while !e.stopped() {
                    let frame = tokio::select! {v=timeout(Duration::from_secs(20),ws.next())=>v,_=sleep(Duration::from_millis(250))=>{if now()-useful>30_000 {break}continue}};
                    let Ok(Some(Ok(msg))) = frame else { break };
                    match msg {
                        Message::Text(text) => {
                            if let Ok(v) = serde_json::from_str::<Value>(&text)
                                && decode_lane(&e, lane, &v, now())
                            {
                                useful = now();
                            }
                        }
                        Message::Ping(p) => {
                            if ws.send(Message::Pong(p)).await.is_err() {
                                break;
                            }
                        }
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
            }
            let _ = timeout(Duration::from_secs(1), ws.close(None)).await;
        }
        {
            let mut s = e.inner.lock().unwrap();
            if lane == 1 {
                s.bitstamp.state = "reconnecting".into()
            } else {
                s.derivative.state = "reconnecting".into()
            }
        }
        pause(&e, 3).await;
    }
}
fn decode_lane(e: &ContextEngine, lane: u8, v: &Value, receipt: i64) -> bool {
    if lane == 1 {
        if v["event"] != "data" || v["channel"] != "order_book_btcusd" {
            return false;
        }
        let r = &v["data"];
        let Some(ts) = r["microtimestamp"]
            .as_str()
            .and_then(|s| s.parse::<i64>().ok())
            .map(|n| n / 1000)
            .or_else(|| {
                r["timestamp"]
                    .as_str()?
                    .parse::<i64>()
                    .ok()
                    .map(|n| n * 1000)
            })
            .filter(|ts| clock_valid(*ts, receipt))
        else {
            return false;
        };
        let Some(bid) = r["bids"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|a| number(&a[0]))
            .filter(|p| *p > 0.)
        else {
            return false;
        };
        let Some(ask) = r["asks"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|a| number(&a[0]))
            .filter(|p| *p >= bid)
        else {
            return false;
        };
        let mut s = e.inner.lock().unwrap();
        if s.bitstamp.source_ms.is_some_and(|old| old > ts) {
            return false;
        }
        s.bitstamp.source_ms = Some(ts);
        s.bitstamp.received_ms = Some(receipt);
        s.bitstamp.bid = Some(bid);
        s.bitstamp.ask = Some(ask);
        s.bitstamp.state = "live".into();
        true
    } else {
        if v["params"]["channel"] != "ticker.BTC-PERPETUAL.100ms" {
            return false;
        }
        let r = &v["params"]["data"];
        if r["instrument_name"] != "BTC-PERPETUAL" {
            return false;
        }
        let Some(ts) = r["timestamp"]
            .as_i64()
            .filter(|ts| clock_valid(*ts, receipt))
        else {
            return false;
        };
        let Some(mark) = number(&r["mark_price"]).filter(|p| *p > 0.) else {
            return false;
        };
        let Some(index) = number(&r["index_price"]).filter(|p| *p > 0.) else {
            return false;
        };
        let mut s = e.inner.lock().unwrap();
        let d = &mut s.derivative;
        if d.source_ms.is_some_and(|old| old > ts) {
            return false;
        }
        d.mark_price = Some(mark);
        d.index_price = Some(index);
        d.basis_bps = Some(10_000. * (mark / index - 1.));
        d.funding_8h_pct = number(&r["funding_8h"]).map(|r| 100. * r);
        d.open_interest_usd = number(&r["open_interest"]).filter(|oi| *oi >= 0.);
        d.source_ms = Some(ts);
        d.received_ms = Some(receipt);
        d.state = "live".into();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ohlc_uses_receipt_without_inventing_an_event_clock() {
        let e = ContextEngine::new();
        let v = json!({
            "channel": "ohlc", "type": "update",
            "timestamp": "2026-11-17T00:00:30Z",
            "data": [{
                "symbol": "BTC/USD", "interval": 1,
                "interval_begin": "2026-11-17T00:00:00Z",
                "timestamp": "2026-11-17T00:00:00Z",
                "open": 90000, "high": 90002, "low": 89999,
                "close": 90001, "volume": 2, "vwap": 90000, "trades": 3
            }]
        });
        let receipt = stamp(&json!("2026-11-17T00:00:31Z")).unwrap();
        e.inner.lock().unwrap().candle_source.source_ms = Some(receipt - 1000);
        assert!(decode_kraken(&e, &v, receipt));
        let snap = e.snapshot(receipt);
        assert_eq!(snap.candle_source.source_ms, None);
        assert_eq!(snap.candle_source.received_ms, Some(receipt));
        assert_eq!(snap.candles[0].start_ms, receipt - 31000);
        assert_eq!(snap.candles[0].close, 90001.);
    }
    #[test]
    fn duplicate_trades_snapshot_exclusion_and_reconnect() {
        let e = ContextEngine::new();
        let mut v = json!({"channel":"trade","type":"snapshot","data":[{"symbol":"BTC/USD","timestamp":"2026-11-17T00:00:00Z","trade_id":1,"price":90000,"qty":2,"side":"buy"}]});
        let receipt = stamp(&v["data"][0]["timestamp"]).unwrap();
        assert!(!decode_kraken(&e, &v, receipt));
        v["type"] = json!("update");
        {
            let mut s = e.inner.lock().unwrap();
            s.flow_connected = true;
        }
        assert!(decode_kraken(&e, &v, receipt));
        assert!(!decode_kraken(&e, &v, receipt));
        let flow = e.snapshot(receipt).spot_flow;
        assert_eq!(flow.trade_count, 1);
        assert_eq!(flow.buy_btc, Some(2.));
        assert!(!flow.complete);
        e.inner.lock().unwrap().flow_connected = false;
        assert_eq!(e.snapshot(receipt).spot_flow.buy_btc, None);
    }
    #[test]
    fn delayed_flow_cannot_claim_current_coverage_and_recovery_waits() {
        let e = ContextEngine::new();
        e.inner.lock().unwrap().flow_connected = true;
        let start = 1_800_000_000_000i64;
        let update = |id: u64, ts: i64| json!({"channel":"trade","type":"update","data":[{"symbol":"BTC/USD","timestamp":chrono::DateTime::from_timestamp_millis(ts).unwrap().to_rfc3339(),"trade_id":id,"price":90000,"qty":2,"side":"buy"}]});
        for second in 0..=30 {
            let receipt = start + second * 1000;
            assert!(decode_kraken(
                &e,
                &update(second as u64, receipt - 50_000),
                receipt
            ));
        }
        let delayed = e.snapshot(start + 30_000).spot_flow;
        assert!(!delayed.complete);
        assert_eq!(delayed.buy_btc, None);
        assert_eq!(delayed.sell_btc, None);
        assert_eq!(delayed.observed_seconds, 0.);
        for second in 31..=60 {
            let receipt = start + second * 1000;
            assert!(decode_kraken(&e, &update(second as u64, receipt), receipt));
            assert!(!e.snapshot(receipt).spot_flow.complete);
        }
        let receipt = start + 61_000;
        assert!(decode_kraken(&e, &update(61, receipt), receipt));
        assert!(e.snapshot(receipt).spot_flow.complete);
        // Source freshness expires even if a receipt clock is independently recent.
        {
            let mut state = e.inner.lock().unwrap();
            state.flow_received = Some(receipt + 16_000);
        }
        assert_eq!(e.snapshot(receipt + 16_000).spot_flow.buy_btc, None);
        // Another delayed event interrupts established coverage; fresh recovery restarts.
        assert!(decode_kraken(
            &e,
            &update(62, receipt - 40_000),
            receipt + 1000
        ));
        assert!(decode_kraken(
            &e,
            &update(63, receipt + 2000),
            receipt + 2000
        ));
        assert_eq!(e.snapshot(receipt + 2000).spot_flow.observed_seconds, 0.);
        assert!(!e.snapshot(receipt + 2000).spot_flow.complete);
    }
    #[test]
    fn quote_and_derivative_clocks_units() {
        let e = ContextEngine::new();
        let q = json!({"event":"data","channel":"order_book_btcusd","data":{"microtimestamp":"1000000000000","bids":[["100","2"]],"asks":[["101","3"]]}});
        assert!(decode_lane(&e, 1, &q, 1_000_000_000));
        assert!(!decode_lane(&e, 1, &q, 1_000_100_000));
        let d = json!({"params":{"channel":"ticker.BTC-PERPETUAL.100ms","data":{"instrument_name":"BTC-PERPETUAL","timestamp":1000000000,"mark_price":101,"index_price":100,"funding_8h":0.0001,"open_interest":2000}}});
        assert!(decode_lane(&e, 2, &d, 1_000_000_000));
        let s = e.snapshot(1_000_000_000);
        assert_eq!(s.derivative.funding_8h_pct, Some(0.01));
        assert!((s.derivative.basis_bps.unwrap() - 100.).abs() < 1e-9);
        assert_eq!(s.derivative.open_interest_delay_hours, 8);
        assert_eq!(e.snapshot(1_000_020_000).bitstamp.state, "stale");
    }
}
