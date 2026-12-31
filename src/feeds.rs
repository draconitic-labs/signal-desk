use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use rsa::{
    RsaPrivateKey,
    pkcs1::DecodeRsaPrivateKey,
    pkcs8::DecodePrivateKey,
    pss::SigningKey,
    signature::{RandomizedSigner, SignatureEncoding},
};
use sha2::Sha256;
use tokio::time::{Duration, Instant, timeout};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{
        Message, client::IntoClientRequest, http::HeaderValue, protocol::WebSocketConfig,
    },
};
use zeroize::Zeroizing;

const WS: &str = "wss://external-api-ws.kalshi.com/trade-api/ws/v2";
const REST: &str = "https://external-api.kalshi.com/trade-api/v2/markets";

/// Sensitive errors are intentionally collapsed before entering any state or diagnostic.
fn signed_request(
    config: &Config,
) -> Result<tokio_tungstenite::tungstenite::http::Request<()>, ()> {
    let credential =
        Zeroizing::new(std::fs::read_to_string(&config.credential_path).map_err(|_| ())?);
    let values: Value = serde_json::from_str(&credential).map_err(|_| ())?;
    let id = ["key_id", "api_key_id", "api_key"]
        .iter()
        .find_map(|k| values[*k].as_str())
        .ok_or(())?;
    let pem = Zeroizing::new(std::fs::read_to_string(&config.private_key_path).map_err(|_| ())?);
    let key = RsaPrivateKey::from_pkcs8_pem(&pem)
        .or_else(|_| RsaPrivateKey::from_pkcs1_pem(&pem))
        .map_err(|_| ())?;
    let stamp = now_ms().to_string();
    let signature = SigningKey::<Sha256>::new(key).sign_with_rng(
        &mut rand::rngs::OsRng,
        format!("{stamp}GET/trade-api/ws/v2").as_bytes(),
    );
    let mut req = WS.into_client_request().map_err(|_| ())?;
    for (name, value) in [
        ("KALSHI-ACCESS-KEY", id.to_owned()),
        ("KALSHI-ACCESS-TIMESTAMP", stamp),
        (
            "KALSHI-ACCESS-SIGNATURE",
            STANDARD.encode(signature.to_bytes()),
        ),
    ] {
        let mut h = HeaderValue::from_str(&value).map_err(|_| ())?;
        h.set_sensitive(true);
        req.headers_mut().insert(name, h);
    }
    Ok(req)
}

/// Authenticated read-only Kalshi WebSocket for bounded probes. The credential is
/// read through `Config` and never leaves the signed handshake.
pub type KalshiSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
pub async fn connect_kalshi(config: &Config) -> Result<KalshiSocket, String> {
    let request = signed_request(config).map_err(|()| "credential unavailable".to_string())?;
    let (ws, _) = timeout(
        Duration::from_secs(12),
        tokio_tungstenite::connect_async_with_config(
            request,
            Some(
                WebSocketConfig::default()
                    .max_message_size(Some(2_000_000))
                    .max_frame_size(Some(2_000_000)),
            ),
            false,
        ),
    )
    .await
    .map_err(|_| "connect timeout".to_string())?
    .map_err(|e| format!("connect failed: {e}"))?;
    Ok(ws)
}

pub(super) async fn run(engine: Engine) {
    // Fixed concurrency: metadata, contract, benchmark, two spot sources, sampler.
    tokio::join!(
        metadata(engine.clone()),
        kalshi(engine.clone(), false),
        kalshi(engine.clone(), true),
        spot(engine.clone(), "coinbase"),
        spot(engine.clone(), "kraken"),
        sampler(engine)
    );
}
async fn sampler(engine: Engine) {
    while !engine.stopped() {
        let now = now_ms();
        let bitstamp = engine.context.bitstamp_quote(now);
        let streamed = engine.hub.venue_quotes(now);
        let (rolled, close) = engine.with_state(|s| {
            let rolled = s.roll_over(now);
            s.sample_quotes(now);
            s.sample_venues(now, bitstamp, &streamed);
            s.update_bars(now);
            (rolled, s.market.as_ref().map(|m| m.close_ms))
        });
        if rolled {
            engine.market_wake.notify_one();
            engine.metadata_wake.notify_one();
        }
        // Wake at the close itself so the successor is bound without delay.
        let wait = close
            .map(|c| c - now_ms())
            .filter(|d| *d > 0)
            .map_or(250, |d| d.min(250));
        engine.pause(wait as u64).await;
    }
}

/// Detail of one market. The list endpoint is served with `max-age=15` and was
/// observed to lag a close by about 30 s; the detail endpoint (`max-age=5`)
/// reports the successor active about 1 s after the close.
async fn market_detail(client: &reqwest::Client, ticker: &str) -> Result<Option<Value>, ()> {
    let r = client
        .get(format!("{REST}/{ticker}"))
        .send()
        .await
        .map_err(|_| ())?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !r.status().is_success() {
        return Err(());
    }
    r.json::<Value>().await.map(Some).map_err(|_| ())
}

async fn metadata(engine: Engine) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
    else {
        return;
    };
    let mut last_list = i64::MIN / 2;
    while !engine.stopped() {
        let now = now_ms();
        // Within two minutes of the close, read the successor Kalshi lists ahead
        // of time, so the rollover binds its exact identity.
        let wanted = engine.with_state(|s| {
            let m = s.market.as_ref()?;
            let next = series_ticker(BTC.series, m.close_ms + 900_000).1;
            let known = s.upcoming.as_ref().is_some_and(|u| u.ticker == next)
                || s.successor_absent.as_deref() == Some(next.as_str());
            (!known && m.close_ms - now < 120_000 && now < m.close_ms).then_some(next)
        });
        if let Some(next) = wanted {
            match market_detail(&client, &next).await {
                Ok(Some(v)) => {
                    if let Some(m) = parse_market(&v["market"]).filter(|m| m.ticker == next) {
                        engine.with_state(|s| s.upcoming = Some(m));
                    }
                }
                Ok(None) => engine.with_state(|s| s.successor_absent = Some(next)),
                Err(()) => {}
            }
        }
        // With no current market (start-up, or after an outage) the window that
        // contains now is named by the series schedule; its detail answers before
        // the cached list catches up (observed about 32 s after a close).
        let cold = engine.with_state(|s| {
            (!s.current(now))
                .then(|| series_ticker(BTC.series, (now.div_euclid(900_000) + 1) * 900_000).1)
        });
        if let Some(ticker) = cold
            && let Ok(Some(v)) = market_detail(&client, &ticker).await
        {
            let received_ms = now_ms();
            if let Some(m) = parse_market(&v["market"]).filter(|m| {
                m.ticker == ticker
                    && m.open_ms <= received_ms
                    && received_ms < m.close_ms
                    && matches!(m.status.as_str(), "active" | "open")
            }) {
                engine.with_state(|s| s.metadata_received(Some(m), received_ms));
                engine.market_wake.notify_one();
            }
        }
        // After a rollover the bound market is read by detail until Kalshi
        // confirms its strike; the cached list is not consulted for it.
        let unconfirmed = engine.with_state(|s| {
            s.market
                .as_ref()
                .filter(|m| s.current(now_ms()) && m.strike_source.as_deref() != Some("confirmed"))
                .map(|m| m.ticker.clone())
        });
        let list_due = unconfirmed.is_none() || now - last_list >= 15_000;
        if let Some(ticker) = unconfirmed
            && let Ok(Some(v)) = market_detail(&client, &ticker).await
        {
            let received_ms = now_ms();
            if let Some(m) = parse_market(&v["market"]).filter(|m| m.ticker == ticker) {
                engine.with_state(|s| s.metadata_received(Some(m), received_ms));
            }
        }
        if list_due {
            last_list = now;
            let result = client
                .get(REST)
                .query(&[
                    ("series_ticker", BTC.series),
                    ("status", "open"),
                    ("limit", "100"),
                ])
                .send()
                .await;
            let value = match result {
                Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
                _ => None,
            };
            let mut received_ms = now_ms();
            if let Some(v) = value {
                let mut chosen = select_market(&v, received_ms);
                if chosen.is_none() {
                    let current =
                        engine.with_state(|s| s.market.as_ref().map(|m| m.ticker.clone()));
                    if let Some(ticker) = current
                        && let Ok(Some(detail)) = market_detail(&client, &ticker).await
                    {
                        received_ms = now_ms();
                        chosen = parse_market(&detail["market"]).filter(|m| m.ticker == ticker);
                    }
                }
                let changed = engine.with_state(|s| {
                    let before = s.market.as_ref().map(|m| m.ticker.clone());
                    s.metadata_received(chosen, received_ms);
                    before != s.market.as_ref().map(|m| m.ticker.clone())
                });
                if changed {
                    engine.market_wake.notify_one();
                }
            } else {
                engine.with_state(|s| s.source("metadata").state = "unavailable".into());
            }
        }
        let previous = engine.with_state(|s| {
            s.previous
                .as_ref()
                .filter(|p| {
                    p.expiration_value.is_none()
                        || p.result.is_none()
                        || p.status != "settled" && p.status != "finalized"
                })
                .map(|p| p.ticker.clone())
        });
        if let Some(ticker) = previous
            && let Ok(Some(v)) = market_detail(&client, &ticker).await
        {
            let m = &v["market"];
            engine.with_state(|s| {
                if let Some(p) = s.previous.as_mut().filter(|p| p.ticker == ticker) {
                    p.expiration_value = number(&m["expiration_value"]);
                    p.result = m["result"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    if let Some(status) = m["status"].as_str() {
                        p.status = status.into();
                    }
                }
            });
        }
        let (near, unconfirmed, fresh_rollover) = engine.with_state(|s| {
            let now = now_ms();
            (
                s.market
                    .as_ref()
                    .is_none_or(|m| (m.close_ms - now).abs() < 15000),
                s.market.as_ref().is_some_and(|m| {
                    s.current(now) && m.strike_source.as_deref() != Some("confirmed")
                }),
                now < s.rollover_hold_until,
            )
        });
        let wait = if unconfirmed && fresh_rollover {
            1000
        } else if unconfirmed {
            5000
        } else if near {
            3000
        } else {
            15000
        };
        tokio::select! {
            _=engine.pause(wait)=>{},
            _=engine.metadata_wake.notified()=>{engine.pause(250).await;},
        }
    }
}

fn market_channels(ticker: &str) -> [Value; 3] {
    [
        serde_json::json!({"channels":["orderbook_delta"],"market_tickers":[ticker],"use_yes_price":true,"update_interval_ms":0}),
        serde_json::json!({"channels":["ticker"],"market_tickers":[ticker]}),
        serde_json::json!({"channels":["trade"],"market_tickers":[ticker]}),
    ]
}

/// Moves the market channels to a new ticker on the open socket: unsubscribe
/// the old subscriptions, subscribe the new market (fresh sids and snapshots).
async fn resubscribe(
    ws: &mut KalshiSocket,
    sids: &mut Vec<u64>,
    ticker: &str,
    next_id: &mut u64,
) -> bool {
    let mut commands = Vec::new();
    if !sids.is_empty() {
        commands.push(
            serde_json::json!({"id":*next_id,"cmd":"unsubscribe","params":{"sids":sids.clone()}}),
        );
        *next_id += 1;
        sids.clear();
    }
    for params in market_channels(ticker) {
        commands.push(serde_json::json!({"id":*next_id,"cmd":"subscribe","params":params}));
        *next_id += 1;
    }
    for c in commands {
        if ws.send(Message::Text(c.to_string().into())).await.is_err() {
            return false;
        }
    }
    true
}

/// The current market's ticker after giving the rollover a chance to run.
fn bound_market(engine: &Engine) -> Option<String> {
    let (bound, rolled) = engine.with_state(|s| {
        let now = now_ms();
        let rolled = s.roll_over(now);
        (
            s.market
                .as_ref()
                .filter(|_| s.current(now))
                .map(|m| m.ticker.clone()),
            rolled,
        )
    });
    if rolled {
        engine.metadata_wake.notify_one();
    }
    bound
}

async fn kalshi(engine: Engine, benchmark: bool) {
    let id = if benchmark { "brti" } else { "kalshi" };
    let mut retry = 1000;
    while !engine.stopped() {
        let bound = bound_market(&engine);
        if !benchmark && bound.is_none() {
            tokio::select! {
                _ = engine.pause(500) => {},
                _ = engine.market_wake.notified() => {},
            }
            continue;
        }
        let request = match signed_request(&engine.config) {
            Ok(r) => r,
            Err(()) => {
                engine.with_state(|s| s.source(id).state = "credential unavailable".into());
                engine.pause(30000).await;
                continue;
            }
        };
        let socket = timeout(
            Duration::from_secs(12),
            tokio_tungstenite::connect_async_with_config(
                request,
                Some(
                    WebSocketConfig::default()
                        .max_message_size(Some(2_000_000))
                        .max_frame_size(Some(2_000_000)),
                ),
                false,
            ),
        )
        .await;
        if let Ok(Ok((mut ws, _))) = socket {
            let mut ticker = bound.unwrap_or_default();
            let mut market_sids: Vec<u64> = Vec::new();
            let mut next_id = 10_u64;
            let mut sent = true;
            // The benchmark socket also carries the other Kalshi markets (kalshi_more).
            let mut more = crate::kalshi_more::Subscription::new();
            let mut more_sync = benchmark;
            let requests = if benchmark {
                let mut r = vec![
                    serde_json::json!({"id":1,"cmd":"subscribe","params":{"channels":["cfbenchmarks_value_5hz"],"index_ids":[BTC.index]}}),
                    serde_json::json!({"id":2,"cmd":"subscribe","params":{"channels":["cfbenchmarks_value"],"index_ids":[BTC.index]}}),
                ];
                r.extend(more.initial());
                r
            } else {
                vec![
                    serde_json::json!({"id":4,"cmd":"subscribe","params":{"channels":["market_lifecycle_v2"]}}),
                ]
            };
            for r in requests {
                if ws.send(Message::Text(r.to_string().into())).await.is_err() {
                    sent = false;
                    break;
                }
            }
            if sent && !benchmark {
                sent = resubscribe(&mut ws, &mut market_sids, &ticker, &mut next_id).await;
            }
            let mut useful = Instant::now();
            let mut live = false;
            let mut check = tokio::time::interval(Duration::from_millis(500));
            while sent && !engine.stopped() {
                let mut switch = false;
                let to_close = crate::kalshi_more::grid_close(now_ms()) - now_ms() + 5;
                tokio::select! {
                    _ = engine.wake.notified() => { if engine.stopped() { break; } },
                    _ = engine.market_wake.notified(), if !benchmark => { switch = true; },
                    _ = tokio::time::sleep(Duration::from_millis(to_close.max(1) as u64)), if benchmark => { more_sync = true; },
                    _ = check.tick() => {
                        if useful.elapsed() > Duration::from_secs(if benchmark { 12 } else { 25 }) {
                            break;
                        }
                        switch = !benchmark;
                        more_sync = benchmark;
                    },
                    frame = ws.next() => {
                        match frame {
                            Some(Ok(Message::Text(text))) => {
                                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                                    if benchmark && more.owns(&v) {
                                        more.reply(&v);
                                        engine.with_state(|s| s.desk.more.frame(&v, now_ms()));
                                    } else {
                                    if !benchmark
                                        && v["type"] == "subscribed"
                                        && let (Some(channel), Some(sid)) = (v["msg"]["channel"].as_str(), v["msg"]["sid"].as_u64())
                                        && ["orderbook_delta", "ticker", "trade"].contains(&channel)
                                    {
                                        market_sids.push(sid);
                                    }
                                    let (keep, productive) = engine.with_state(|s| {
                                        let before = (s.diagnostics.benchmark_values, s.diagnostics.book_deltas, s.diagnostics.book_snapshots);
                                        if !benchmark && v["type"] == "market_lifecycle_v2" {
                                            s.desk.more.lifecycle(&v);
                                        }
                                        let keep = if benchmark { s.brti_frame(&v, now_ms()) } else { s.market_frame(&v, &ticker, now_ms()) };
                                        let after = (s.diagnostics.benchmark_values, s.diagnostics.book_deltas, s.diagnostics.book_snapshots);
                                        (keep, before != after)
                                    });
                                    if productive {
                                        useful = Instant::now();
                                        live = true;
                                        retry = 1000;
                                    }
                                    if !benchmark
                                        && v["type"] == "market_lifecycle_v2"
                                        && v["msg"]["market_ticker"].as_str().is_some_and(|t| t.starts_with("KXBTC15M-"))
                                    {
                                        engine.metadata_wake.notify_one();
                                    }
                                    if !keep {
                                        break;
                                    }
                                    }
                                }
                            },
                            Some(Ok(Message::Ping(p))) => { if ws.send(Message::Pong(p)).await.is_err() { break; } },
                            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                            _ => {}
                        }
                    }
                }
                if more_sync {
                    more_sync = false;
                    let commands = engine.with_state(|s| {
                        let (want, keep) = s.desk.more.wanted(now_ms(), s.benchmark.value);
                        let commands = more.sync(&want, &keep);
                        s.desk.more.diag.subscribed_markets = more.subscribed();
                        s.desk.more.diag.subscribe_commands += commands.len() as u64;
                        commands
                    });
                    for c in commands {
                        if ws.send(Message::Text(c.to_string().into())).await.is_err() {
                            sent = false;
                            break;
                        }
                    }
                }
                if switch {
                    match bound_market(&engine) {
                        None => break,
                        Some(next) if next != ticker => {
                            if !resubscribe(&mut ws, &mut market_sids, &next, &mut next_id).await {
                                break;
                            }
                            ticker = next;
                            useful = Instant::now();
                        }
                        Some(_) => {}
                    }
                }
            }
            let _ = timeout(Duration::from_millis(300), ws.close(None)).await;
            if live {
                retry = 1000;
            }
        }
        if engine.stopped() {
            break;
        }
        engine.with_state(|s| s.disconnect(id, now_ms()));
        engine.pause(retry).await;
        retry = (retry * 2).min(30000);
    }
}

async fn spot(engine: Engine, id: &str) {
    let (url, request) = if id == "coinbase" {
        (
            "wss://ws-feed.exchange.coinbase.com",
            serde_json::json!({"type":"subscribe","product_ids":[BTC.coinbase_pair],"channels":["level2_batch","matches","heartbeat"]}),
        )
    } else {
        (
            "wss://ws.kraken.com/v2",
            serde_json::json!({"method":"subscribe","params":{"channel":"ticker","symbol":[BTC.kraken_pair],"event_trigger":"bbo","snapshot":true}}),
        )
    };
    let mut retry = 1000;
    while !engine.stopped() {
        if let Ok(Ok((mut ws, _))) = timeout(Duration::from_secs(12), connect_async(url)).await {
            if ws
                .send(Message::Text(request.to_string().into()))
                .await
                .is_ok()
            {
                let mut useful = Instant::now();
                let mut check = tokio::time::interval(Duration::from_secs(1));
                while !engine.stopped() {
                    tokio::select! {
                        _=engine.wake.notified()=>{if engine.stopped(){break;}},
                        _=check.tick()=>{if useful.elapsed()>Duration::from_secs(30){break;}},
                        frame=ws.next()=>match frame{
                            Some(Ok(Message::Text(text)))=>{
                                if let Ok(v)=serde_json::from_str::<Value>(&text){
                                    let (accepted, keep)=engine.with_state(|s|{
                                        if id=="coinbase" {
                                            s.coinbase_frame(&v,now_ms())
                                        } else {
                                            let before=s.source(id).received_ms;
                                            s.spot_frame(id,&v,now_ms());
                                            (s.source(id).received_ms!=before, true)
                                        }
                                    });
                                    if accepted{useful=Instant::now();retry=1000;}
                                    if !keep{break;}
                                }
                            },
                            Some(Ok(Message::Ping(p)))=>{if ws.send(Message::Pong(p)).await.is_err(){break;}},
                            Some(Ok(Message::Close(_)))|None|Some(Err(_))=>break,
                            _=>{}
                        }
                    }
                }
            }
            let _ = timeout(Duration::from_millis(300), ws.close(None)).await;
        }
        if engine.stopped() {
            break;
        }
        engine.with_state(|s| s.disconnect(id, now_ms()));
        engine.pause(retry).await;
        retry = (retry * 2).min(30000);
    }
}
