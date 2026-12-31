/* Number and time formatting. Pure functions; loaded by the page and by node tests. */
(function (root) {
  'use strict';
  const finite = v => typeof v === 'number' && Number.isFinite(v);
  const DASH = '—';
  const MINUS = '−';

  function grouped(value, digits) {
    const fixed = Math.abs(value).toFixed(digits);
    const [whole, fraction] = fixed.split('.');
    const withCommas = whole.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
    return fraction ? withCommas + '.' + fraction : withCommas;
  }
  function num(value, digits = 2) {
    if (!finite(value)) return DASH;
    const text = grouped(value, digits);
    return (value < 0 && Number(text.replace(/,/g, '')) !== 0 ? MINUS : '') + text;
  }
  function signed(value, digits = 2) {
    if (!finite(value)) return DASH;
    const text = grouped(value, digits);
    const zero = Number(text.replace(/,/g, '')) === 0;
    return (zero ? '' : value > 0 ? '+' : MINUS) + text;
  }
  function usd(value, digits = 2) {
    if (!finite(value)) return DASH;
    return (value < 0 ? MINUS : '') + '$' + grouped(value, digits);
  }
  function signedUsd(value, digits = 2) {
    if (!finite(value)) return DASH;
    const text = grouped(value, digits);
    const zero = Number(text.replace(/,/g, '')) === 0;
    return (zero ? '' : value > 0 ? '+' : MINUS) + '$' + text;
  }
  /* Dollar amounts by magnitude: $412, $9,870, $12.3K, $715M, $1.24B. */
  function usdCompact(value) {
    if (!finite(value)) return DASH;
    const a = Math.abs(value), sign = value < 0 ? MINUS : '';
    const unit = (n, s) => {
      const scaled = a / n;
      const digits = scaled >= 100 ? 0 : scaled >= 10 ? 1 : 2;
      return sign + '$' + scaled.toFixed(digits) + s;
    };
    if (a >= 1e9) return unit(1e9, 'B');
    if (a >= 1e6) return unit(1e6, 'M');
    if (a >= 1e5) return unit(1e3, 'K');
    if (a >= 100) return sign + '$' + grouped(a, 0);
    return sign + '$' + grouped(a, 2);
  }
  /* Contract counts: 12.3K from 10,000 up and 1.24M from a million, whole numbers from 100, and below 100 up to
   * two decimals with trailing zeros dropped (81, 5, 0.24, 10.5). */
  function contracts(value) {
    if (!finite(value)) return DASH;
    const a = Math.abs(value);
    if (a >= 1e6) return num(value / 1e6, 2) + 'M';
    if (a >= 1e4) return num(value / 1e3, 1) + 'K';
    if (a >= 100) return num(value, 0);
    return num(value, 2).replace(/\.?0+$/, '');
  }
  function cents(value, digits) {
    if (!finite(value)) return DASH;
    return num(value, digits ?? tickDecimals(Math.abs(value) || 1));
  }
  function bp(value, digits = 1) { return finite(value) ? signed(value, digits) + ' bp' : DASH; }
  /* Funding: Rust reports percent per 8h. 1% = 100 bp. */
  function fundingBp(pct) { return finite(pct) ? signed(pct * 100, 2) + ' bp' : DASH; }
  function pct(value, digits = 1) { return finite(value) ? signed(value, digits) + '%' : DASH; }
  function ratioPct(value, digits = 0) { return finite(value) ? signed(value * 100, digits) + '%' : DASH; }
  /* Axis tick label: whole dollars when the tick step is a whole number of dollars. */
  function tickDecimals(step) {
    if (!finite(step) || step <= 0) return 2;
    for (let d = 0; d < 4; d++) {
      const scaled = step * 10 ** d;
      if (Math.abs(scaled - Math.round(scaled)) < 1e-6 * Math.max(1, scaled)) return d;
    }
    return 4;
  }
  function tick(value, step) { return num(value, tickDecimals(step)); }
  const pad2 = n => String(n).padStart(2, '0');
  function clock(ms, seconds = true) {
    if (!finite(ms)) return DASH;
    const d = new Date(ms);
    return pad2(d.getHours()) + ':' + pad2(d.getMinutes()) + (seconds ? ':' + pad2(d.getSeconds()) : '');
  }
  function countdown(ms) {
    if (!finite(ms)) return DASH;
    const total = Math.max(0, Math.floor(ms / 1000));
    return pad2(Math.floor(total / 60)) + ':' + pad2(total % 60);
  }
  function age(now, ms) {
    if (!finite(now) || !finite(ms)) return DASH;
    const s = (now - ms) / 1000;
    if (s < 0) return 'ahead ' + num(-s, 1) + 's';
    if (s < 60) return num(s, 1) + 's';
    if (s < 3600) return num(s / 60, 1) + 'm';
    return num(s / 3600, 1) + 'h';
  }
  function iso(ms) { return finite(ms) ? new Date(ms).toISOString() : DASH; }

  const api = {finite, DASH, MINUS, num, signed, usd, signedUsd, usdCompact, contracts, cents, bp, fundingBp, pct, ratioPct, tickDecimals, tick, clock, countdown, age, iso};
  if (typeof module === 'object' && module.exports) module.exports = api;
  else (root.KSD = root.KSD || {}).format = api;
})(typeof window !== 'undefined' ? window : globalThis);
