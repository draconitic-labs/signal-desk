//! The four BRTI constituents the round-1 feeds lacked (Gemini, LMAX Digital,
//! Bullish, Crypto.com; all BTC/USD books) and the `constituents` section that
//! sets all seven against BRTI. The CF methodology (W021/W022) uses each
//! constituent's order book, leaves out a venue whose mid strays more than 5 %
//! from the median of constituent mids, and leaves out a book older than 10 s;
//! the section shows those inputs as raw numbers.
use crate::{
    Snapshot,
    feedhub::{Hub, HubState, Quote, int, median, num},
    series::Venue,
    wsfeed::{self, Feed, Keepalive, Spec, Step},
};
use serde::Serialize;
use serde_json::{Value, json};

/// Constituents streamed here: (series venue, feed id = quote key).
pub(crate) const STREAMED: [(Venue, &str); 4] = [
    (Venue::Gemini, "gemini"),
    (Venue::Lmax, "lmax"),
    (Venue::Bullish, "bullish"),
    (Venue::Cryptocom, "cryptocom"),
];

/// CF leaves out a constituent order book older than 10 s.
pub(crate) const STALE_BOOK_MS: i64 = 10_000;

fn iso_ms(v: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|t| t.timestamp_millis())
}

/// Gemini `btcusd@bookTicker`: `{"u":..,"E":ns,"s":"btcusd","b":..,"B":..,"a":..,"A":..}`.
pub(crate) fn parse_gemini(v: &Value, now: i64) -> Option<Quote> {
    if v["s"] != "btcusd" {
        return None;
    }
    let source = int(&v["E"]).map(|ns| ns / 1_000_000);
    Quote::new(num(&v["b"])?, num(&v["a"])?, source, now)
}
/// LMAX `ORDER_BOOK` for `btc-usd`: best levels are the first of `bids`/`asks`.
pub(crate) fn parse_lmax(v: &Value, now: i64) -> Option<Quote> {
    if v["type"] != "ORDER_BOOK" || v["instrument_id"] != "btc-usd" || v["status"] != "OPEN" {
        return None;
    }
    Quote::new(
        num(&v["bids"][0]["price"])?,
        num(&v["asks"][0]["price"])?,
        iso_ms(&v["timestamp"]),
        now,
    )
}
/// Bullish `V1TALevel1` for `BTCUSD`: `bid`/`ask` are `[price, quantity]`.
pub(crate) fn parse_bullish(v: &Value, now: i64) -> Option<Quote> {
    let d = &v["data"];
    if v["dataType"] != "V1TALevel1" || d["symbol"] != "BTCUSD" {
        return None;
    }
    Quote::new(
        num(&d["bid"][0])?,
        num(&d["ask"][0])?,
        int(&d["timestamp"]),
        now,
    )
}
/// Crypto.com `ticker.BTC_USD`: `b` best bid, `k` best ask, `t` time (ms).
pub(crate) fn parse_cryptocom_ticker(v: &Value, now: i64) -> Option<Quote> {
    let r = &v["result"];
    if r["channel"] != "ticker" || r["instrument_name"] != "BTC_USD" {
        return None;
    }
    let d = r["data"].as_array()?.last()?;
    Quote::new(num(&d["b"])?, num(&d["k"])?, int(&d["t"]), now)
}
/// Crypto.com asks for `public/respond-heartbeat` with the heartbeat's id.
pub(crate) fn cryptocom_heartbeat(v: &Value) -> Option<String> {
    (v["method"] == "public/heartbeat")
        .then(|| json!({"id": v["id"], "method": "public/respond-heartbeat"}).to_string())
}

struct Spot {
    id: &'static str,
    parse: fn(&Value, i64) -> Option<Quote>,
}
impl Feed for Spot {
    fn on_text(&mut self, hub: &Hub, text: &str, now: i64) -> Step {
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return Step::default();
        };
        if let Some(reply) = cryptocom_heartbeat(&v) {
            return Step {
                replies: vec![reply],
                ..Step::default()
            };
        }
        match (self.parse)(&v, now) {
            Some(q) => {
                hub.with(|h| h.quotes.insert(self.id, q));
                Step::data(q.source_ms)
            }
            None => Step::default(),
        }
    }
    fn on_disconnect(&mut self, hub: &Hub, _now: i64) {
        hub.with(|h| h.quotes.remove(self.id));
    }
}

pub(crate) async fn run(hub: Hub) {
    let spec = |id, url: &str, sub: Vec<Value>, keepalive, delay| Spec {
        id,
        url: url.into(),
        subscribe: sub.iter().map(Value::to_string).collect(),
        subscribe_delay_ms: delay,
        keepalive,
        idle_ms: 30_000,
    };
    tokio::join!(
        wsfeed::run(
            hub.clone(),
            spec(
                "gemini",
                "wss://ws.gemini.com",
                vec![json!({"method":"subscribe","params":["btcusd@bookTicker"],"id":1})],
                Keepalive::WsPing(30),
                0
            ),
            Spot {
                id: "gemini",
                parse: parse_gemini
            }
        ),
        wsfeed::run(
            hub.clone(),
            spec(
                "lmax",
                "wss://public-data-api.london-digital.lmax.com/v1/web-socket",
                vec![
                    json!({"type":"SUBSCRIBE","channels":[{"name":"ORDER_BOOK","instruments":["btc-usd"]}]})
                ],
                Keepalive::None,
                0
            ),
            Spot {
                id: "lmax",
                parse: parse_lmax
            }
        ),
        wsfeed::run(
            hub.clone(),
            spec(
                "bullish",
                "wss://api.exchange.bullish.com/trading-api/v1/market-data/orderbook",
                vec![
                    json!({"jsonrpc":"2.0","type":"command","method":"subscribe","params":{"topic":"l1Orderbook","symbol":"BTCUSD"},"id":"1"})
                ],
                Keepalive::WsPing(30),
                0
            ),
            Spot {
                id: "bullish",
                parse: parse_bullish
            }
        ),
        wsfeed::run(
            hub,
            spec(
                "cryptocom",
                "wss://stream.crypto.com/exchange/v1/market",
                vec![json!({"id":1,"method":"subscribe","params":{"channels":["ticker.BTC_USD"]}})],
                Keepalive::None,
                1000
            ),
            Spot {
                id: "cryptocom",
                parse: parse_cryptocom_ticker
            }
        ),
    );
}

#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct ConstituentRow {
    pub venue: &'static str,
    pub label: &'static str,
    pub state: String,
    pub bid: Option<f64>,
    pub ask: Option<f64>,
    pub mid: Option<f64>,
    pub spread_bp: Option<f64>,
    pub mid_minus_brti_usd: Option<f64>,
    pub mid_minus_brti_bp: Option<f64>,
    pub from_median_pct: Option<f64>,
    pub source_ms: Option<i64>,
    pub received_ms: Option<i64>,
    pub source_age_ms: Option<i64>,
    pub receipt_age_ms: Option<i64>,
    /// Received within the last 10 s, so counted in the median and the range.
    pub in_median: bool,
}
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct Constituents {
    pub brti: Option<f64>,
    pub brti_source_ms: Option<i64>,
    pub venues: Vec<ConstituentRow>,
    pub median_count: usize,
    pub median_mid: Option<f64>,
    pub median_minus_brti_usd: Option<f64>,
    pub median_minus_brti_bp: Option<f64>,
    pub mid_range_usd: Option<f64>,
    pub mid_range_bp: Option<f64>,
    pub max_abs_from_median_pct: Option<f64>,
}

/// One constituent's book as the dashboard holds it.
pub(crate) struct Book {
    pub venue: &'static str,
    pub label: &'static str,
    pub state: String,
    pub quote: Option<Quote>,
}

/// The seven constituents against BRTI. `brti` is `None` when BRTI is not live.
pub(crate) fn compute(
    books: Vec<Book>,
    brti: Option<f64>,
    brti_source_ms: Option<i64>,
    now: i64,
) -> Constituents {
    let mut rows: Vec<ConstituentRow> = books
        .into_iter()
        .map(|b| {
            let q = b.quote;
            let mid = q.map(|q| q.mid());
            ConstituentRow {
                venue: b.venue,
                label: b.label,
                state: b.state,
                bid: q.map(|q| q.bid),
                ask: q.map(|q| q.ask),
                mid,
                spread_bp: q.map(|q| q.spread_bp()),
                mid_minus_brti_usd: mid.zip(brti).map(|(m, b)| m - b),
                mid_minus_brti_bp: mid.zip(brti).map(|(m, b)| (m - b) / b * 10_000.),
                from_median_pct: None,
                source_ms: q.and_then(|q| q.source_ms),
                received_ms: q.map(|q| q.received_ms),
                source_age_ms: q.and_then(|q| q.source_ms).map(|t| now - t),
                receipt_age_ms: q.map(|q| now - q.received_ms),
                in_median: q.is_some_and(|q| now - q.received_ms <= STALE_BOOK_MS),
            }
        })
        .collect();
    let mut mids: Vec<f64> = rows
        .iter()
        .filter(|r| r.in_median)
        .filter_map(|r| r.mid)
        .collect();
    let (lo, hi) = mids
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), m| {
            (lo.min(*m), hi.max(*m))
        });
    let med = median(&mut mids);
    for r in &mut rows {
        r.from_median_pct = r.mid.zip(med).map(|(m, md)| (m - md) / md * 100.);
    }
    let max_abs = rows
        .iter()
        .filter(|r| r.in_median)
        .filter_map(|r| r.from_median_pct.map(f64::abs))
        .reduce(f64::max);
    Constituents {
        brti,
        brti_source_ms,
        median_count: mids.len(),
        median_mid: med,
        median_minus_brti_usd: med.zip(brti).map(|(m, b)| m - b),
        median_minus_brti_bp: med.zip(brti).map(|(m, b)| (m - b) / b * 10_000.),
        mid_range_usd: (!mids.is_empty()).then_some(hi - lo),
        mid_range_bp: med
            .filter(|_| !mids.is_empty())
            .map(|m| (hi - lo) / m * 10_000.),
        max_abs_from_median_pct: max_abs,
        venues: rows,
    }
}

/// Builds the books of all seven from the snapshot (Coinbase, Kraken, Bitstamp)
/// and this module's quotes (the other four).
pub(crate) fn constituents(h: &HubState, snap: &Snapshot, now: i64) -> Constituents {
    let mut books = Vec::with_capacity(7);
    for (venue, label) in [
        ("coinbase", "Coinbase BTC-USD"),
        ("kraken", "Kraken BTC/USD"),
    ] {
        let s = snap.sources.iter().find(|s| s.id == venue);
        books.push(Book {
            venue,
            label,
            state: s.map_or_else(|| "unavailable".into(), |s| s.state.clone()),
            quote: s
                .filter(|s| s.state == "live")
                .and_then(|s| Quote::new(s.bid?, s.ask?, s.source_ms, s.received_ms?)),
        });
    }
    let b = &snap.context.bitstamp;
    books.push(Book {
        venue: "bitstamp",
        label: "Bitstamp BTC/USD",
        state: b.state.clone(),
        quote: b
            .bid
            .zip(b.ask)
            .filter(|_| b.state == "live")
            .and_then(|(bid, ask)| Quote::new(bid, ask, b.source_ms, b.received_ms?)),
    });
    for (feed, label) in [
        ("gemini", "Gemini BTC/USD"),
        ("lmax", "LMAX Digital BTC/USD"),
        ("bullish", "Bullish BTC/USD"),
        ("cryptocom", "Crypto.com BTC/USD"),
    ] {
        let live = h.feed_live(feed, now);
        books.push(Book {
            venue: feed,
            label,
            state: h
                .health
                .get(feed)
                .map_or("unavailable", |s| {
                    if s.state == "live" && !live {
                        "stale"
                    } else {
                        s.state
                    }
                })
                .into(),
            quote: h.quotes.get(feed).copied().filter(|_| live),
        });
    }
    let brti = (snap.benchmark.state == "live")
        .then_some(snap.benchmark.value)
        .flatten();
    compute(books, brti, snap.benchmark.source_ms, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feedhub::tests_support::fixture;

    #[test]
    fn recorded_messages_parse_to_quotes() {
        let now = 1_795_048_955_000;
        let g = parse_gemini(&fixture("gemini_bookticker"), now).unwrap();
        assert_eq!((g.bid, g.ask), (62993.46, 62993.47));
        assert_eq!(g.source_ms, Some(1_795_048_953_759));
        let l = parse_lmax(&fixture("lmax_order_book"), now).unwrap();
        assert_eq!(l.bid, 62973.6);
        assert_eq!(l.source_ms, Some(1_795_048_954_000));
        let b = parse_bullish(&fixture("bullish_level1"), now).unwrap();
        assert_eq!(
            (b.bid, b.ask, b.source_ms),
            (62980.7, 62980.8, Some(1_795_048_954_770))
        );
        let c = parse_cryptocom_ticker(&fixture("cryptocom_ticker_btc_usd"), now).unwrap();
        assert_eq!(
            (c.bid, c.ask, c.source_ms),
            (63012.15, 63012.16, Some(1_795_048_955_486))
        );
        // Other symbols, acks and heartbeats are not quotes.
        assert!(
            parse_bullish(
                &json!({"jsonrpc":"2.0","id":"1","result":{"responseCode":"200"}}),
                now
            )
            .is_none()
        );
        let hb = fixture("cryptocom_heartbeat");
        assert!(parse_cryptocom_ticker(&hb, now).is_none());
        assert_eq!(
            cryptocom_heartbeat(&hb).unwrap(),
            r#"{"id":1795048971447,"method":"public/respond-heartbeat"}"#
        );
    }

    #[test]
    fn median_range_screen_and_staleness_are_raw_numbers() {
        let now = 1_800_000_000_000;
        let q =
            |mid: f64, age: i64| Quote::new(mid - 0.5, mid + 0.5, Some(now - age - 50), now - age);
        let book = |venue: &'static str, quote| Book {
            venue,
            label: venue,
            state: "live".into(),
            quote,
        };
        let c = compute(
            vec![
                book("a", q(100.0, 0)),
                book("b", q(101.0, 100)),
                book("c", q(102.0, 200)),
                book("d", q(110.0, 300)),
                book("e", q(200.0, 11_000)), // older than 10 s: shown, not in the median
                book("f", None),
            ],
            Some(100.5),
            Some(now - 100),
            now,
        );
        assert_eq!(c.median_count, 4);
        assert_eq!(c.median_mid, Some(101.5));
        assert_eq!(c.mid_range_usd, Some(10.0));
        assert!((c.median_minus_brti_bp.unwrap() - 1.0 / 100.5 * 10_000.).abs() < 1e-9);
        let d = &c.venues[3];
        assert!((d.from_median_pct.unwrap() - (110.0 - 101.5) / 101.5 * 100.).abs() < 1e-9);
        assert!((d.mid_minus_brti_bp.unwrap() - 9.5 / 100.5 * 10_000.).abs() < 1e-9);
        assert_eq!(d.receipt_age_ms, Some(300));
        assert_eq!(d.source_age_ms, Some(350));
        let e = &c.venues[4];
        assert!(!e.in_median && e.receipt_age_ms == Some(11_000));
        assert!((e.from_median_pct.unwrap() - (200.0 - 101.5) / 101.5 * 100.).abs() < 1e-9);
        assert!((c.max_abs_from_median_pct.unwrap() - (110.0 - 101.5) / 101.5 * 100.).abs() < 1e-9);
        assert_eq!(c.venues[5].mid, None);
        // Without a live BRTI the venue spreads remain and the BRTI differences are absent.
        let c = compute(vec![book("a", q(100.0, 0))], None, None, now);
        assert_eq!(c.median_mid, Some(100.0));
        assert_eq!(c.venues[0].mid_minus_brti_bp, None);
    }
}
