//! One reconnecting public WebSocket per feed: bounded connect, subscribe,
//! keepalive, idle watchdog and exponential backoff. Every feed runs in its own
//! task on its own socket, so a stalled or closed venue never holds up another.
//! No credentials or account endpoints are used here.
use crate::feedhub::Hub;
use futures_util::{SinkExt, StreamExt};
use tokio::time::{Duration, timeout};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

/// Client keepalive. LMAX disconnects a client that pings more than once per
/// 30 s, so it uses `None` and only answers the server's pings.
#[derive(Clone, Copy)]
pub(crate) enum Keepalive {
    None,
    /// A WebSocket ping frame every N seconds.
    WsPing(u64),
    /// An application text message every N seconds (Bybit, OKX, Hyperliquid).
    Text(u64, &'static str),
}

pub(crate) struct Spec {
    pub id: &'static str,
    pub url: String,
    pub subscribe: Vec<String>,
    /// Crypto.com asks clients to wait about 1 s after connecting.
    pub subscribe_delay_ms: u64,
    pub keepalive: Keepalive,
    /// Reconnect when nothing useful arrived for this long.
    pub idle_ms: i64,
}

/// What one text frame produced.
#[derive(Default)]
pub(crate) struct Step {
    /// The frame carried data the dashboard uses.
    pub accepted: bool,
    /// The venue's own timestamp of that data, when it has one.
    pub source_ms: Option<i64>,
    /// Messages to send back (heartbeat replies, subscription changes).
    pub replies: Vec<String>,
}
impl Step {
    pub(crate) fn data(source_ms: Option<i64>) -> Self {
        Self {
            accepted: true,
            source_ms,
            replies: Vec::new(),
        }
    }
}

pub(crate) trait Feed: Send {
    fn on_text(&mut self, hub: &Hub, text: &str, now: i64) -> Step;
    fn on_connect(&mut self, _hub: &Hub, _now: i64) {}
    fn on_disconnect(&mut self, _hub: &Hub, _now: i64) {}
    /// Called once a second while connected; returns messages to send.
    fn tick(&mut self, _hub: &Hub, _now: i64) -> Vec<String> {
        Vec::new()
    }
}

pub(crate) const BACKOFF_START_MS: u64 = 1000;
pub(crate) const BACKOFF_MAX_MS: u64 = 30_000;

/// (wait now, next wait) after a connection attempt: the wait restarts at 1 s
/// once a connection delivered data, else it doubles up to 30 s.
pub(crate) fn backoff(current: u64, delivered: bool) -> (u64, u64) {
    let wait = if delivered { BACKOFF_START_MS } else { current };
    (wait, (wait * 2).min(BACKOFF_MAX_MS))
}

/// The feed's task, boxed so that joining many feeds keeps each one's state on
/// the heap rather than in one large future.
pub(crate) fn run(
    hub: Hub,
    spec: Spec,
    feed: impl Feed + 'static,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(run_feed(hub, spec, feed))
}

async fn run_feed(hub: Hub, spec: Spec, mut feed: impl Feed) {
    let id = spec.id;
    let mut next_wait = BACKOFF_START_MS;
    let config = WebSocketConfig::default()
        .max_message_size(Some(4_000_000))
        .max_frame_size(Some(4_000_000));
    while !hub.stopped() {
        hub.with(|h| h.health_mut(id).state = "connecting");
        let mut delivered = false;
        let error = match timeout(
            Duration::from_secs(12),
            connect_async_with_config(spec.url.as_str(), Some(config), false),
        )
        .await
        {
            Err(_) => "connect timeout after 12 s".to_string(),
            Ok(Err(e)) => format!("connect failed: {e}"),
            Ok(Ok((mut ws, _))) => {
                let opened = crate::now_ms();
                hub.with(|h| {
                    let s = h.health_mut(id);
                    s.state = "connected";
                    s.connects += 1;
                    s.connected_since_ms = Some(opened);
                });
                feed.on_connect(&hub, opened);
                if spec.subscribe_delay_ms > 0 {
                    hub.pause(spec.subscribe_delay_ms).await;
                }
                let mut error = None;
                for m in &spec.subscribe {
                    if let Err(e) = ws.send(Message::Text(m.clone().into())).await {
                        error = Some(format!("subscribe send failed: {e}"));
                        break;
                    }
                }
                let mut last_useful = crate::now_ms();
                let mut last_keepalive = crate::now_ms();
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                while error.is_none() && !hub.stopped() {
                    let mut out: Vec<Message> = Vec::new();
                    tokio::select! {
                        _ = hub.wake.notified() => {},
                        _ = tick.tick() => {
                            let now = crate::now_ms();
                            if now - last_useful > spec.idle_ms {
                                error = Some(format!("no data for {} s", (now - last_useful) / 1000));
                                break;
                            }
                            match spec.keepalive {
                                Keepalive::WsPing(s) if now - last_keepalive >= s as i64 * 1000 => {
                                    out.push(Message::Ping(Vec::new().into()));
                                    last_keepalive = now;
                                }
                                Keepalive::Text(s, text) if now - last_keepalive >= s as i64 * 1000 => {
                                    out.push(Message::Text(text.into()));
                                    last_keepalive = now;
                                }
                                _ => {}
                            }
                            out.extend(feed.tick(&hub, now).into_iter().map(|t| Message::Text(t.into())));
                        },
                        frame = ws.next() => {
                            let now = crate::now_ms();
                            let text = match frame {
                                Some(Ok(Message::Text(t))) => Some(t.to_string()),
                                Some(Ok(Message::Binary(b))) => String::from_utf8(b.to_vec()).ok(),
                                Some(Ok(Message::Ping(p))) => {
                                    out.push(Message::Pong(p));
                                    None
                                }
                                Some(Ok(Message::Close(c))) => {
                                    error = Some(c.map_or_else(
                                        || "closed by server (no close frame)".to_string(),
                                        |c| {
                                            let code = u16::from(c.code);
                                            if c.reason.is_empty() {
                                                format!("closed by server: code {code}")
                                            } else {
                                                format!("closed by server: code {code} {}", c.reason)
                                            }
                                        },
                                    ));
                                    None
                                }
                                Some(Ok(_)) => None,
                                Some(Err(e)) => {
                                    error = Some(format!("read failed: {e}"));
                                    None
                                }
                                None => {
                                    error = Some("stream ended".into());
                                    None
                                }
                            };
                            if let Some(text) = text {
                                let step = feed.on_text(&hub, &text, now);
                                if step.accepted {
                                    last_useful = now;
                                    delivered = true;
                                }
                                hub.with(|h| {
                                    let s = h.health_mut(id);
                                    s.messages += 1;
                                    s.bytes += text.len() as u64;
                                    s.last_message_ms = Some(now);
                                    if step.accepted {
                                        s.accepted += 1;
                                        s.state = "live";
                                        s.last_accepted_ms = Some(now);
                                        s.first_accepted_ms.get_or_insert(now);
                                        if step.source_ms.is_some() {
                                            s.last_source_ms = step.source_ms;
                                        }
                                    }
                                });
                                out.extend(step.replies.into_iter().map(|t| Message::Text(t.into())));
                            }
                        }
                    }
                    for m in out {
                        if let Err(e) = ws.send(m).await {
                            error.get_or_insert(format!("send failed: {e}"));
                            break;
                        }
                    }
                }
                let _ = timeout(Duration::from_millis(300), ws.close(None)).await;
                feed.on_disconnect(&hub, crate::now_ms());
                error.unwrap_or_else(|| "stopped".into())
            }
        };
        if hub.stopped() {
            break;
        }
        hub.with(|h| {
            let s = h.health_mut(id);
            s.state = "reconnecting";
            s.reconnects += 1;
            s.connected_since_ms = None;
            s.last_error = Some(error);
            s.last_error_ms = Some(crate::now_ms());
        });
        let (wait, next) = self::backoff(next_wait, delivered);
        next_wait = next;
        hub.pause(wait).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backoff_doubles_to_the_cap_and_restarts_after_data() {
        let mut next = BACKOFF_START_MS;
        let mut waits = Vec::new();
        for _ in 0..7 {
            let (wait, n) = backoff(next, false);
            waits.push(wait);
            next = n;
        }
        assert_eq!(waits, [1000, 2000, 4000, 8000, 16000, 30000, 30000]);
        assert_eq!(backoff(next, true), (1000, 2000));
    }

    struct Count;
    impl Feed for Count {
        fn on_text(&mut self, _hub: &Hub, text: &str, _now: i64) -> Step {
            if text.contains("data") {
                Step::data(None)
            } else {
                Step::default()
            }
        }
    }

    /// A local server that sends one data message per connection, then either
    /// closes with code 1000 (as LMAX did after about 29 s in P1) or goes silent.
    async fn server(close: bool) -> String {
        use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else {
                        return;
                    };
                    let _ = ws.send(Message::Text(r#"{"data":1}"#.into())).await;
                    if close {
                        let _ = ws
                            .close(Some(CloseFrame {
                                code: CloseCode::Normal,
                                reason: "".into(),
                            }))
                            .await;
                    } else {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                });
            }
        });
        url
    }

    fn spec(url: String, idle_ms: i64) -> Spec {
        Spec {
            id: "lmax",
            url,
            subscribe: vec![r#"{"type":"SUBSCRIBE"}"#.into()],
            subscribe_delay_ms: 0,
            keepalive: Keepalive::None,
            idle_ms,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn server_close_is_recorded_and_the_feed_reconnects_after_one_second() {
        let hub = Hub::new();
        let url = server(true).await;
        let task = tokio::spawn(run(hub.clone(), spec(url, 30_000), Count));
        tokio::time::sleep(Duration::from_millis(3500)).await;
        hub.shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        let s = hub.with(|h| h.health["lmax"].clone());
        // Data then close each time: the wait stays at 1 s, so 3 or 4 connections in 3.5 s.
        assert!(s.connects >= 3, "connects {}", s.connects);
        assert!(s.reconnects >= 2 && s.accepted >= 3);
        assert_eq!(s.last_error.as_deref(), Some("closed by server: code 1000"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_silent_socket_is_dropped_by_the_watchdog_and_reopened() {
        let hub = Hub::new();
        let url = server(false).await;
        let task = tokio::spawn(run(hub.clone(), spec(url, 1200), Count));
        tokio::time::sleep(Duration::from_millis(4000)).await;
        hub.shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        let s = hub.with(|h| h.health["lmax"].clone());
        assert!(s.connects >= 2, "connects {}", s.connects);
        assert!(
            s.last_error
                .as_deref()
                .is_some_and(|e| e.starts_with("no data for"))
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refused_connections_back_off_doubling() {
        let hub = Hub::new();
        // A port with nothing listening: bind, read the port, drop the listener.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let task = tokio::spawn(run(
            hub.clone(),
            spec(format!("ws://127.0.0.1:{port}"), 30_000),
            Count,
        ));
        // Attempts at about 0, 1, 3, 7 s: three attempts within 4.5 s.
        tokio::time::sleep(Duration::from_millis(4500)).await;
        hub.shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        let s = hub.with(|h| h.health["lmax"].clone());
        assert_eq!(s.connects, 0);
        assert_eq!(s.reconnects, 3);
        assert!(
            s.last_error
                .as_deref()
                .is_some_and(|e| e.starts_with("connect failed"))
        );
    }
}
