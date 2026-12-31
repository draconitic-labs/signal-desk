/* Presentation helpers over already-received data. Pure functions; loaded by the page and by node tests. */
(function (root) {
  'use strict';
  const finite = v => typeof v === 'number' && Number.isFinite(v);

  /* Trades grouped per second and taker side, newest first.
   * Dollar amount = contracts x the taker side's price (what the taker paid). */
  function groupTrades(trades, limit = 40) {
    const groups = new Map();
    for (const t of trades || []) {
      if (!finite(t.ts_ms) || !finite(t.quantity)) continue;
      const second = Math.floor(t.ts_ms / 1000) * 1000;
      const side = t.taker_side === 'yes' || t.taker_side === 'no' ? t.taker_side : 'unknown';
      const key = second + ':' + side;
      let g = groups.get(key);
      if (!g) {
        g = {second, side, count: 0, contracts: 0, notional: 0, low: Infinity, high: -Infinity, block: false};
        groups.set(key, g);
      }
      const price = side === 'no' ? t.no_price_cents : t.yes_price_cents;
      g.count += 1;
      g.contracts += t.quantity;
      if (finite(price)) g.notional += t.quantity * price / 100;
      if (finite(t.yes_price_cents)) { g.low = Math.min(g.low, t.yes_price_cents); g.high = Math.max(g.high, t.yes_price_cents); }
      g.block = g.block || Boolean(t.is_block);
    }
    return [...groups.values()]
      .sort((a, b) => b.second - a.second || (a.side < b.side ? 1 : -1))
      .slice(0, limit)
      .map(g => ({...g, low: finite(g.low) ? g.low : null, high: finite(g.high) ? g.high : null}));
  }

  /* Kraken bars kept per grid by the engine. A range needing more bars than this is not offered. */
  const BAR_CAP = 720;
  function candleChoiceValid(intervalSeconds, spanSeconds) {
    return intervalSeconds > 0 && spanSeconds > 0 && spanSeconds / intervalSeconds <= BAR_CAP;
  }

  function shares(a, b) {
    if (!finite(a) || !finite(b) || a < 0 || b < 0 || a + b <= 0) return null;
    return {a: a / (a + b), b: b / (a + b)};
  }

  /* 15-minute window boundaries (seconds) within [x0, x1]. */
  function boundaries(x0, x1, step = 900) {
    const out = [];
    if (!finite(x0) || !finite(x1) || x1 < x0) return out;
    for (let t = Math.ceil(x0 / step) * step; t <= x1; t += step) out.push(t);
    return out;
  }


  /* Half-width in USD of the ±k sd band at time tMs: k × the sd of the 15-minute move (bp of the strike) × √(time left ÷ 15 min).
   * Zero at and after the close; null without inputs. */
  function bandHalfWidth(k, typicalBp, strike, closeMs, tMs) {
    if (![k, typicalBp, strike, closeMs, tMs].every(finite) || typicalBp <= 0 || strike <= 0) return null;
    const left = Math.max(0, closeMs - tMs) / 1000;
    return k * typicalBp / 10000 * strike * Math.sqrt(Math.min(900, left) / 900);
  }
  /* Mean the remaining ticks of the final minute would need for the 60-tick mean to equal the target. */
  function tieMean(target, mean, count, total = 60) {
    if (![target, mean, count].every(finite) || count < 0 || count >= total) return null;
    return (total * target - mean * count) / (total - count);
  }

  /* While no market is current: "No market listed", with the next open from Kalshi's weekly schedule while a scheduled
   * closure is in progress (calendar.kalshi_pause). null while a market is current. `clock` formats a time. */
  function exchangeText(model, clock) {
    if (!model || model.current) return null;
    const p = model.calendar && model.calendar.kalshi_pause;
    return 'No market listed' + (p && p.active && finite(p.end_ms) ? ' · opens ' + clock(p.end_ms) : '');
  }

  const mss = ms => { const t = Math.floor(ms / 1000); return Math.floor(t / 60) + ':' + String(t % 60).padStart(2, '0'); };
  const mssUp = ms => mss(Math.ceil(ms / 1000) * 1000);
  /* What a Coinbase volume window reports about its coverage, only what was measured: "m:ss of m:ss seen" when the
   * stream missed any of its time (unobserved_ms), "trade ids missed" when a trade-id gap was noticed (gap_count). */
  function windowSeen(w) {
    const parts = [];
    if (finite(w.unobserved_ms) && w.unobserved_ms > 0 && finite(w.observed_ms)) parts.push(mss(w.observed_ms) + ' of ' + mssUp(w.observed_ms + w.unobserved_ms) + ' seen');
    if (finite(w.gap_count) && w.gap_count > 0) parts.push('trade ids missed');
    return parts.join(' · ');
  }

  const api = {windowSeen, mss, groupTrades, BAR_CAP, candleChoiceValid, shares, boundaries, bandHalfWidth, tieMean, exchangeText};
  if (typeof module === 'object' && module.exports) module.exports = api;
  else (root.KSD = root.KSD || {}).derive = api;
})(typeof window !== 'undefined' ? window : globalThis);
