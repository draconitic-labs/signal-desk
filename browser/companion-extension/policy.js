/* Shared host lists and pure helpers. Loaded as a classic script by the
   service worker (importScripts), before content.js, and by the offline tests. */
'use strict';
(function (root) {
  // Every list entry also matches its subdomains (declarativeNetRequest semantics).
  const KALSHI = ['kalshi.com'];
  // Kalshi's rules, terms and FAQ PDFs, linked from its pages with target=_blank (observed).
  const KALSHI_DOCS = ['kalshi-public-docs.s3.amazonaws.com'];

  // Top-level pages Kalshi's own sign-in sends the window to. Observed 2026-11-18:
  // "Continue with Google" and "Continue with Apple" redirect the whole page to
  // accounts.google.com and appleid.apple.com; Google's page loads
  // accounts.youtube.com, through which its sign-in cookie step can redirect.
  const SIGN_IN = ['accounts.google.com', 'accounts.youtube.com', 'appleid.apple.com'];

  // Identity, fraud, geolocation and payment providers that Kalshi's own
  // Content-Security-Policy declares in script-src/frame-src. Their pages can
  // open as the top-level page or a popup during verification and deposits.
  const PAYMENT_IDENTITY = [
    'sardine.ai', 'socure.com', 'geocomply.com', 'riskified.com',
    'plaid.com', 'stripe.com', 'stripe.network', 'checkout.com', 'pay.google.com',
    'paypal.com', 'paypalobjects.com', 'braintreegateway.com', 'applepay.cdn-apple.com',
    'zerohash.com', 'meshconnect.com', 'meshpay.com', 'aero.inc',
  ];

  const TOP_LEVEL = [...KALSHI, ...KALSHI_DOCS, ...SIGN_IN, ...PAYMENT_IDENTITY];

  const SERIES_PATH = '/markets/kxbtc15m/btc-15-min';
  const SERIES_URL = 'https://kalshi.com' + SERIES_PATH;
  const OPEN_MARKETS_API = 'https://api.elections.kalshi.com/trade-api/v2/markets?series_ticker=KXBTC15M&status=open';
  const WINDOW_MS = 15 * 60 * 1000;
  // Toolbar width presets. 240 px is the narrowest width without horizontal
  // overflow on Kalshi's page (measured 2026-11-18); KWin's rule allows 240x300.
  const WIDTHS = [240, 320, 400, 520];

  function hostMatches(host, list) {
    host = String(host || '').toLowerCase().replace(/\.$/, '');
    return list.some(entry => host === entry || host.endsWith('.' + entry));
  }

  function parse(url) {
    try { return new URL(url); } catch (_) { return null; }
  }

  function isKalshi(url) {
    const u = parse(url);
    return !!u && u.protocol === 'https:' && hostMatches(u.hostname, KALSHI);
  }

  // What a top-level navigation to `url` is allowed to do in this profile.
  function classifyTop(url, sessionHosts) {
    const u = parse(url);
    if (!u) return 'blocked';
    if (u.protocol === 'chrome-extension:') return 'extension';
    if (u.href === 'about:blank') return 'blank';
    if (u.protocol === 'chrome:' && /^(newtab|new-tab-page)$/.test(u.hostname)) return 'newtab';
    if (u.protocol === 'chrome:' || u.protocol === 'devtools:') return 'internal';
    if (u.protocol !== 'https:' && u.protocol !== 'http:') return 'blocked';
    if (hostMatches(u.hostname, TOP_LEVEL)) return 'allowed';
    if (sessionHosts && hostMatches(u.hostname, sessionHosts)) return 'allowed';
    return 'blocked';
  }

  // The one dynamic declarativeNetRequest rule: top-level pages outside
  // TOP_LEVEL are blocked. Requests Kalshi's pages make are not filtered.
  function buildRules() {
    return [
      {id: 1, priority: 1, action: {type: 'block'},
        condition: {resourceTypes: ['main_frame'], excludedRequestDomains: TOP_LEVEL}},
    ];
  }

  // Session-only exception chosen on the blocked page ("Allow until restart").
  function sessionAllowRule(id, host) {
    return {id, priority: 2, action: {type: 'allow'},
      condition: {resourceTypes: ['main_frame'], requestDomains: [host]}};
  }

  // Ticker of the BTC 15m event shown at `url`, e.g. KXBTC15M-26NOV181800.
  function pageEventTicker(url) {
    const u = parse(url);
    if (!u || !hostMatches(u.hostname, KALSHI)) return null;
    const m = u.pathname.match(/^\/markets\/kxbtc15m\/[a-z0-9-]+\/(kxbtc15m-[a-z0-9]+)\/?$/i);
    return m ? m[1].toUpperCase() : null;
  }

  function isBtc15mPage(url) {
    const u = parse(url);
    return !!u && hostMatches(u.hostname, KALSHI) && /^\/markets\/kxbtc15m(\/|$)/i.test(u.pathname);
  }

  function marketUrl(eventTicker, currentUrl) {
    const u = parse(currentUrl);
    const slug = (u && u.pathname.match(/^\/markets\/kxbtc15m\/([a-z0-9-]+)/i)?.[1]) || 'btc-15-min';
    return 'https://kalshi.com/markets/kxbtc15m/' + slug.toLowerCase() + '/' + String(eventTicker).toLowerCase();
  }

  // From the public API response: the open BTC 15m event whose window contains `now`.
  function currentMarket(response, now) {
    const markets = (response && Array.isArray(response.markets)) ? response.markets : [];
    const live = markets.filter(m => m && typeof m.event_ticker === 'string' &&
      Date.parse(m.open_time) <= now && now < Date.parse(m.close_time));
    live.sort((a, b) => Date.parse(a.close_time) - Date.parse(b.close_time));
    const m = live[0];
    return m ? {eventTicker: m.event_ticker, ticker: m.ticker, openTime: m.open_time, closeTime: m.close_time} : null;
  }

  // Milliseconds until the next quarter-hour close after `now`.
  function msToNextClose(now) {
    return WINDOW_MS - (now % WINDOW_MS);
  }

  // Kalshi's price strip as text lines: "TO BEAT / $63,003.38 / 7:15pm ET / NOW /
  // $62,664.62 / -$338.76 (-0.538%)", with FINAL in place of NOW once the market
  // has closed. Until Kalshi publishes the new target (30-60 s after each close,
  // observed 2026-11-19) it shows "--" under TO BEAT, so only a dollar value
  // between TO BEAT and NOW is the target.
  const MONEY = /^[+\-−]?\$[\d,]+(\.\d+)?$/;
  function quoteFromLines(lines) {
    const t = lines.findIndex(x => /^to beat$/i.test(x));
    const n = lines.findIndex(x => /^(now|final)$/i.test(x));
    const end = n > t ? n : lines.length;
    const target = t >= 0 ? lines.slice(t + 1, end).find(x => MONEY.test(x)) || null : null;
    const nowIndex = n >= 0 ? lines.findIndex((x, i) => i > n && MONEY.test(x)) : -1;
    return {
      target,
      priced: nowIndex >= 0,
      nowLabel: n >= 0 && /final/i.test(lines[n]) ? 'Final' : 'Now',
      // Without a price after NOW/FINAL, Kalshi's own word there ("Pending", "--"), never a label.
      now: nowIndex >= 0 ? lines[nowIndex] : (n >= 0 && lines[n + 1] && !/^(to beat|now|final)$/i.test(lines[n + 1]) && lines[n + 1]) || null,
      change: nowIndex >= 0 && /^[+\-−]\$/.test(lines[nowIndex + 1] || '') ? lines[nowIndex + 1] : '',
    };
  }

  root.KalshiPolicy = {
    KALSHI, KALSHI_DOCS, SIGN_IN, PAYMENT_IDENTITY, TOP_LEVEL,
    SERIES_URL, OPEN_MARKETS_API, WINDOW_MS, WIDTHS,
    hostMatches, isKalshi, classifyTop, buildRules, sessionAllowRule,
    pageEventTicker, isBtc15mPage, marketUrl, currentMarket, msToNextClose, quoteFromLines,
  };
})(typeof globalThis !== 'undefined' ? globalThis : this);
