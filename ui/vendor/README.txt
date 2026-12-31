uPlot 1.6.32
Source: https://registry.npmjs.org/uplot/-/uplot-1.6.32.tgz
Integrity: sha512-KIMVnG68zvu5XXUbC4LQEPnhwOxBuLyW1AHtpm6IKTXImkbLgkMy+jabjLgSLMasNuGGzQm/ep3tOkyTxpiQIw==
Locally bundled; MIT license retained in LICENSE.

Local compatibility patch: uPlot 1.6.32 default number formatter uses explicit en-US, matching this UI. WebKitGTK exposes navigator.language="C" under LANG=C.UTF-8; Intl.NumberFormat("C") throws before uPlot initializes. Only new Intl.NumberFormat(_?k.language:"en-US") was changed to new Intl.NumberFormat("en-US"). Upstream archive integrity above remains the original archive receipt.
Patched JS SHA-256: e76c962811dda7bf22d5ef833d79c043bc9ae211a495011a04e201ef457f2c7e

TradingView Lightweight Charts 5.2.1 (lightweight-charts/)
Source: https://registry.npmjs.org/lightweight-charts/-/lightweight-charts-5.2.1.tgz (published 2026-08-12)
Integrity: sha512-IVwoK1RLFiLPubaKIjNbtjWLnpPMqiABSrTay6whmNa8L1+19292VtHJ+BWyPUuLCwF0tcQlhEWd1CLB2a1nsQ==
File: dist/lightweight-charts.standalone.production.js, unmodified.
SHA-256: e21cc5caa0226ef30bd8549c50b9ef926615f2a4ee6b4e486353477a55f598cf
LICENSE: Apache License 2.0 from the package. NOTICE: from https://raw.githubusercontent.com/tradingview/lightweight-charts/v5.2.1/NOTICE
Attribution notice and link to https://www.tradingview.com/ are shown in the About panel; the chart's own attributionLogo is off.
The build contains no eval or Function constructor and makes no network requests; the locale is set to en-US because WebKitGTK reports "C".
