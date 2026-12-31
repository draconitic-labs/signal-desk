/* Vertical range rules shared by the main chart, the YES chart and the candles.
 * Pure functions; loaded by the page and by node tests.
 *
 * Fit:     visible extent plus padding, padding = max(span * fraction, minPad).
 * Grid:    a fixed number of dollars per gridline; the range is a whole number of grid steps.
 * Target:  centred on the target, wide enough for the visible extent plus padding.
 */
(function (root) {
  'use strict';
  const finite = v => typeof v === 'number' && Number.isFinite(v);
  const FIT = {fraction: 0.1, minPad: 0.5};

  /* First index with ts[i] >= x (ts ascending). */
  function lowerBound(ts, x) {
    let lo = 0, hi = ts.length;
    while (lo < hi) { const mid = (lo + hi) >> 1; if (ts[mid] < x) lo = mid + 1; else hi = mid; }
    return lo;
  }
  /* Extent of every finite value of the given series whose time lies in [x0, x1]. */
  function extent(ts, series, x0, x1) {
    let min = Infinity, max = -Infinity, count = 0;
    const start = lowerBound(ts, x0);
    for (let i = start; i < ts.length && ts[i] <= x1; i++) {
      for (const values of series) {
        if (!values) continue;
        const v = values[i];
        if (finite(v)) { if (v < min) min = v; if (v > max) max = v; count++; }
      }
    }
    return count ? {min, max, count} : null;
  }
  function padding(min, max, rule = FIT) {
    return Math.max((max - min) * rule.fraction, rule.minPad);
  }
  function fit(ext, rule = FIT) {
    if (!ext) return null;
    const pad = padding(ext.min, ext.max, rule);
    return [ext.min - pad, ext.max + pad];
  }
  function centred(ext, centre, rule = FIT) {
    if (!finite(centre)) return fit(ext, rule);
    let half = ext ? Math.max(centre - ext.min, ext.max - centre, 0) : 0;
    half += Math.max(half * 2 * rule.fraction, rule.minPad);
    return [centre - half, centre + half];
  }
  /* Fixed dollars per gridline. Keeps the previous range while the latest value stays inside
   * its middle 80 %, otherwise re-centres on the latest value, snapped to the grid. */
  function grid(last, step, divisions, previous) {
    if (!finite(last) || !(step > 0) || !(divisions >= 1)) return previous || null;
    const span = step * divisions;
    if (previous && Math.abs(previous[1] - previous[0] - span) < step * 1e-6) {
      const inner = span * 0.1;
      if (last >= previous[0] + inner && last <= previous[1] - inner) return previous;
    }
    const lo = Math.round((last - span / 2) / step) * step;
    return [lo, lo + span];
  }
  /* Expands at once so no value leaves the plot; shrinks gradually so the line does not jump. */
  function ease(current, target, k = 0.3) {
    if (!target) return current;
    if (!current) return target.slice();
    const step = (from, to, grows) => grows ? to : from + (to - from) * k;
    let lo = step(current[0], target[0], target[0] < current[0]);
    let hi = step(current[1], target[1], target[1] > current[1]);
    const eps = (target[1] - target[0]) * 0.002;
    if (Math.abs(lo - target[0]) <= eps) lo = target[0];
    if (Math.abs(hi - target[1]) <= eps) hi = target[1];
    return [lo, hi];
  }
  function niceStep(span, count) {
    if (!(span > 0) || !(count > 0)) return 1;
    const raw = span / count, power = 10 ** Math.floor(Math.log10(raw));
    return [1, 2, 2.5, 5, 10].map(n => n * power).find(n => n >= raw * (1 - 1e-9));
  }
  function ticks(min, max, step) {
    if (!finite(min) || !finite(max) || !(step > 0) || max <= min) return [];
    const out = [];
    for (let i = Math.ceil(min / step - 1e-9); i * step <= max + step * 1e-9; i++) out.push(Number((i * step).toPrecision(12)));
    return out;
  }
  /* Pick the range for a mode. state: {mode, ext, centre, last, step, divisions, previous}. */
  function range(state, rule = FIT) {
    if (state.mode === 'grid') return grid(state.last, state.step, state.divisions, state.previous);
    if (state.mode === 'target') return centred(state.ext, state.centre, rule);
    return fit(state.ext, rule);
  }

  const api = {FIT, lowerBound, extent, padding, fit, centred, grid, ease, niceStep, ticks, range};
  if (typeof module === 'object' && module.exports) module.exports = api;
  else (root.KSD = root.KSD || {}).scale = api;
})(typeof window !== 'undefined' ? window : globalThis);
