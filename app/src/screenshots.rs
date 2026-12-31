//! A screenshot of the dashboard window 1 s before each quarter-hour close, for
//! later evaluation of the window that is closing. It is WebKit's own render
//! of the page, so another window on top does not appear in it. Files:
//! `<app data>/screenshots/<event ticker>.png` for the market closing then, or
//! `<UTC time>Z.png` when none is listed. Kept until you delete them:
//! this app never removes one. A minimized window is
//! not captured: its page stops drawing, so the image would be stale.

use signal_desk_core::{now_ms, Engine};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const WINDOW_MS: i64 = 900_000;
/// Captured this long before the close: the chart then holds the whole window but its last second.
const LEAD_MS: i64 = 1_000;
/// A capture whose timer fires later than this (suspend, clock change) is skipped.
const LATE_MS: i64 = 5_000;

/// UTC ms of the next capture after `now`: 1 s before the next quarter-hour close.
pub fn next_capture_ms(now: i64) -> i64 {
    (now + LEAD_MS).div_euclid(WINDOW_MS) * WINDOW_MS + WINDOW_MS - LEAD_MS
}

/// File name for the capture before `close_ms`: the listed market's event
/// ticker when it closes then, else the close time in UTC.
pub fn file_name(close_ms: i64, market: Option<(&str, i64)>) -> String {
    if let Some((event, market_close)) = market {
        if market_close == close_ms
            && !event.is_empty()
            && event.len() <= 80
            && event
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
        {
            return format!("{event}.png");
        }
    }
    chrono::DateTime::from_timestamp_millis(close_ms)
        .map(|t| format!("{}Z.png", t.format("%Y%m%dT%H%M")))
        .unwrap_or_else(|| format!("{close_ms}.png"))
}

/// Writes a capture beside its final name, then renames it, so a file under a
/// capture's name is always whole.
pub fn write_png(png: &[u8], path: &Path) -> Result<(), String> {
    let part = path.with_extension("png.part");
    fs::write(&part, png).map_err(|e| e.to_string())?;
    fs::rename(&part, path).map_err(|e| e.to_string())
}

/// Runs for the life of the app: at each capture time, `capture` gets the
/// file's path; the window takes the picture (`Webview::snapshot`).
pub fn start(
    runtime: &tokio::runtime::Handle,
    engine: Engine,
    dir: PathBuf,
    capture: impl Fn(PathBuf) + Send + 'static,
) {
    runtime.spawn(async move {
        loop {
            let now = now_ms();
            let at = next_capture_ms(now);
            tokio::time::sleep(Duration::from_millis((at - now).max(0) as u64)).await;
            let late = now_ms() - at;
            if !(0..=LATE_MS).contains(&late) {
                continue;
            }
            let close = at + LEAD_MS;
            let market = engine.snapshot().market;
            let name = file_name(
                close,
                market
                    .as_ref()
                    .map(|m| (m.event_ticker.as_str(), m.close_ms)),
            );
            match fs::create_dir_all(&dir) {
                Ok(()) => capture(dir.join(&name)),
                Err(error) => eprintln!("screenshot {name} skipped: {error}"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLOSE: i64 = 1_795_136_400_000; // 2026-11-20T01:00:00Z, 20:00 ET

    #[test]
    fn capture_is_one_second_before_each_quarter_hour_close() {
        assert_eq!(next_capture_ms(CLOSE - 900_000), CLOSE - 1_000);
        assert_eq!(next_capture_ms(CLOSE - 1_001), CLOSE - 1_000);
        assert_eq!(next_capture_ms(CLOSE - 1_000), CLOSE + 899_000);
        assert_eq!(next_capture_ms(CLOSE), CLOSE + 899_000);
    }

    #[test]
    fn named_by_the_closing_market_else_by_utc_time() {
        let event = "KXBTC15M-26NOV192000";
        assert_eq!(
            file_name(CLOSE, Some((event, CLOSE))),
            "KXBTC15M-26NOV192000.png"
        );
        // The listed market closes at another time (pause, stale listing), or none is listed.
        assert_eq!(
            file_name(CLOSE, Some((event, CLOSE + 900_000))),
            "20261120T0100Z.png"
        );
        assert_eq!(file_name(CLOSE, None), "20261120T0100Z.png");
        assert_eq!(
            file_name(CLOSE, Some(("../x", CLOSE))),
            "20261120T0100Z.png"
        );
    }
}
