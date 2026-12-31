# Kalshi Trading Window

Local Manifest V3 extension loaded by the dedicated Chromium launcher
(`scripts/kalshi-trading.py`) into the `~/.config/kalshi-trading-chromium`
profile only. Permissions: `storage`, `tabs`, `declarativeNetRequest`, and host
access to `kalshi.com` and its subdomains (for the public open-markets API).

| File | Role |
|---|---|
| `policy.js` | Host lists, declarativeNetRequest rules, market URL and timing helpers. Shared by the service worker, the content script, the blocked page and the tests. |
| `worker-<version>.js` | The service worker named in the manifest; loads `background.js`. Its name changes with each version so Chromium registers the new worker (it keeps the old one for a `--load-extension` extension whose worker URL stays the same). |
| `background.js` | Installs the rules; tab and window guards; blocked-navigation log (`chrome.storage.session`, last 20); window controls; open-market lookup. |
| `content.js`, `content.css` | True-black toolbar (clock, target and live price), rollover follow, hotkeys, unit-labelled quantity presets, per-side memory, compact layout with the market row pinned below 700 px. |
| `theme.js` | At document_start, sets Kalshi's `kalshi-color-palette` key to `dark` (keeps the accessible variant) so Kalshi renders its own dark palette; `content.css` takes its page surface to #000. |
| `page-hold.js` | Runs in Kalshi's page (MAIN world). Refuses Kalshi's automatic move to the next event while the toolbar holds the market. |
| `blocked.html`, `blocked.js`, `blocked.css` | Page shown for a blocked top-level address. |

Top-level host list, from network observation of the logged-out market, home
and login pages, the Google and Apple sign-in pages, and Kalshi's own
`Content-Security-Policy-Report-Only` header (2026-11-18): `kalshi.com`
(+ subdomains), `kalshi-public-docs.s3.amazonaws.com`, `accounts.google.com`,
`accounts.youtube.com`, `appleid.apple.com`, and the identity and payment
providers in `PAYMENT_IDENTITY`. Any other top-level page or new window is
blocked; requests made by Kalshi's pages are not filtered.

The extension fills ticket fields and selects sides; it never presses Kalshi's
order button.
