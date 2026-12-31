# Signal Desk

A desktop dashboard for Kalshi's 15-minute Bitcoin market. It shows how far the settlement index is from the target, how much time is left, and what the exchanges behind the index are doing.

It's part of [Quarter Hour](https://flintglade.com/quarter-hour/), a free set of software and recordings for these markets.

![Signal Desk one second before a close, with the index $222.68 above the target](docs/signal-desk.png)

Signal Desk only reads. It has no order, account or balance code.

## What it shows

- **Index against target.** CF Benchmarks' BRTI at 5 updates a second, its distance from the target in dollars and basis points, and bands for the usual move over the time left.
- **The final minute.** Kalshi settles on the average of the last 60 seconds. The desk builds that average as the seconds arrive and shows what the remaining seconds would have to average for a tie.
- **YES and NO.** Best bid and ask, sizes, the order book, and contracts traded per second by side.
- **The exchanges in the index.** Coinbase, Kraken, Bitstamp, Gemini, LMAX Digital, Bullish and Crypto.com, each compared with BRTI.
- **Around it.** The other 15-minute coins, the hourly Bitcoin ladder, perpetuals and options from Deribit, OKX, Bybit and others, S&P 500, Nasdaq-100, gold, EUR/USD, and the next US economic release.
- **History.** The last 24 hours on disk, 24 previous windows, and a screenshot at every close.

**Desk** is the full view, **Float** a small window and **Strip** a single row. Ctrl+1, Ctrl+2 and Ctrl+3 switch between them.

## Run it

You need Linux, a current stable Rust toolchain, GTK 3 and WebKitGTK 4.1 (`webkit2gtk4.1` on Fedora, `libwebkit2gtk-4.1-0` on Debian and Ubuntu).

```sh
./scripts/build.sh
~/.cache/signal-desk-build/release/signal-desk
```

It starts without an account. Targets, results and every exchange feed work straight away. BRTI, live quotes, the book and Kalshi's trades come over Kalshi's WebSocket, which needs an API key. A key with read permission is enough.

Put the key in `~/.config/signal-desk/`:

- `key-id.json`, containing `{"key_id": "your key ID"}`
- `private-key.pem`, the private key file Kalshi gave you

`SIGNAL_DESK_CREDENTIAL_FILE` and `SIGNAL_DESK_PRIVATE_KEY_FILE` point to other places if you keep them elsewhere.

To add a menu entry and a desktop shortcut:

```sh
./scripts/install.sh --binary ~/.cache/signal-desk-build/release/signal-desk
```

## The Kalshi window beside it

On KDE Plasma with Chromium, `install.sh --companion` also adds a narrow Kalshi window in its own browser profile. It stays above the desk, follows each new 15-minute market, and adds hotkeys and quantity presets to Kalshi's ticket. Orders go through Kalshi's own button; the extension never presses it. The option adds two window rules and a KWin script, and saves your old `kwinrulesrc` first.

## Layout

| Path | What it is |
|---|---|
| `src/` | Feeds, order book, settlement average, history and measurements, as a Rust library |
| `app/` | The window, built with [wisp](https://github.com/draconitic-labs/wisp) and [wisp-webview](https://github.com/draconitic-labs/wisp-webview) |
| `ui/` | The interface: plain JavaScript, uPlot and TradingView Lightweight Charts |
| `data/` | Typical Bitcoin moves by hour, moves around economic releases, and the calendars |
| `browser/` | The extension for the Kalshi window |

```sh
cargo test
cargo test --manifest-path app/Cargo.toml
node ui/tests/unit.cjs
```

## License

MIT. The bundled chart libraries keep their own licenses in `ui/vendor/`.

Signal Desk isn't affiliated with Kalshi.
