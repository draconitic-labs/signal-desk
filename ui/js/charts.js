/* Line charts drawn with uPlot: the main BRTI chart, the YES quote chart and the Strip trend line.
 * Real time axis (seconds), null gaps kept, vertical range set here (see scale.js). */
(function (root) {
  'use strict';
  const F = root.KSD.format, S = root.KSD.scale, D = root.KSD.derive;
  const finite = F.finite;
  const FONT = '"DejaVu Sans", "Noto Sans", sans-serif';

  function colors() {
    const css = getComputedStyle(document.documentElement);
    const v = name => css.getPropertyValue(name).trim();
    return {fg: v('--fg'), fg2: v('--fg-2'), label: v('--label'), muted: v('--muted'), accent: v('--accent'), up: v('--up'), down: v('--down'),
      target: v('--target'), grid: v('--grid'), rule: v('--rule'), ruleStrong: v('--rule-strong'), upFill: v('--up-fill'), downFill: v('--down-fill'),
      targetFill: v('--target-fill'), upBar: v('--up-bar'), downBar: v('--down-bar'), bg: v('--bg'),
      event: v('--event'), band1: v('--band-1'), band2: v('--band-2'), mark: v('--mark'), venue: [1, 2, 3, 4, 5, 6, 7, 8].map(i => v('--venue-' + i))};
  }
  const ratio = () => (root.uPlot && root.uPlot.pxRatio) || root.devicePixelRatio || 1;
  /* Newest finite point at or before x1. A source clock a little ahead of this one still counts as
   * the newest point (SKEW_S), so the tag shows the same point as the hero. */
  const SKEW_S = 2;
  function lastFinite(t, values, x1) {
    for (let i = values.length - 1; i >= 0; i--) if (finite(values[i]) && t[i] <= x1 + SKEW_S) return i;
    return -1;
  }
  function box(ctx, x, y, w, h, fill) { ctx.fillStyle = fill; ctx.fillRect(Math.round(x), Math.round(y), Math.round(w), Math.round(h)); }
  const RELEASE_NAME = {CPI: 'CPI', PPI: 'PPI', EmpSit: 'Jobs report', PCE: 'PCE', GDP: 'GDP', RetailSales: 'Retail sales', Claims: 'Jobless claims',
    FOMCStatement: 'FOMC statement', FOMCPressConf: 'FOMC press conf.'};
  /* Scheduled releases from the calendar section: those in the current window and the next ones, once each. */
  function releases(model) {
    const c = model && model.calendar;
    if (!c) return [];
    const seen = new Set(), out = [];
    for (const r of [...(c.window_releases || []), ...(c.next_releases || [])]) {
      if (!r || !finite(r.time_ms)) continue;
      const k = r.time_ms + ':' + r.name;
      if (!seen.has(k)) { seen.add(k); out.push(r); }
    }
    return out;
  }
  const releaseName = r => RELEASE_NAME[r.type] || r.name || 'Release';
  const releaseLabel = r => releaseName(r) + ' ' + F.clock(r.time_ms, false);
  /* Axis tick labels near a value tag drawn on the axis ([top, bottom] in CSS pixels) are left blank
   * Stacked or clamped tags sit away from their value, so the boxes are used. */
  function clearUnderBoxes(u, splits, labels, boxes) {
    if (!boxes.length) return labels;
    return labels.map((l, i) => { const y = u.valToPos(splits[i], 'y'); return boxes.some(([a, b]) => y > a - 7 && y < b + 7) ? '' : l; });
  }
  /* A text label on a filled box. */
  function label(ctx, text, x, y, color, px, align = 'left') {
    const w = ctx.measureText(text).width + 8 * px, h = 16 * px;
    const bx = align === 'right' ? x - w : x;
    box(ctx, bx, y - h / 2, w, h, 'rgba(0,0,0,0.78)');
    ctx.fillStyle = color; ctx.textBaseline = 'middle'; ctx.fillText(text, bx + 4 * px, y);
    return w;
  }
  /* Tops of price tags stacked on the price area [top, bottom]: each as near its price (y) as it can be, none over
   * another, none below `bottom` (the contracts strip and its key start there). ys in screen order, top first. */
  function stackTags(ys, top, bottom, h) {
    const tops = ys.map(y => Math.max(top, Math.min(bottom - h, y - h / 2)));
    for (let i = 1; i < tops.length; i++) tops[i] = Math.max(tops[i], tops[i - 1] + h);
    for (let i = tops.length - 1; i >= 0; i--) tops[i] = Math.min(tops[i], (i === tops.length - 1 ? bottom : tops[i + 1]) - h);
    return tops;
  }
  /* Labels along the bottom of a plot, in rows from the bottom up, highest priority first: a label that would
   * overlap one already placed, or a box in `avoid` ([x0, y0, x1, y1] device pixels), moves up a row, and is
   * left out when every row is taken. items: {x, text, color, priority}. */
  function placeLabels(ctx, items, px, left, right, bottom, rows, avoid) {
    const taken = Array.from({length: rows}, () => []), h = 16 * px, gap = 6 * px;
    for (const it of items.slice().sort((a, b) => a.priority - b.priority)) {
      const w = ctx.measureText(it.text).width + 8 * px;
      let x0 = it.x + 4 * px;
      if (x0 + w > right - 2 * px) x0 = it.x - 4 * px - w;
      x0 = Math.max(left + 2 * px, x0);
      for (let r = 0; r < rows; r++) {
        const y = bottom - r * (h + 2 * px), y0 = y - h / 2, y1 = y + h / 2;
        const hit = taken[r].some(([a, b]) => x0 < b + gap && x0 + w > a - gap) || avoid.some(([a, b, c, d]) => x0 < c && x0 + w > a && y0 < d && y1 > b);
        if (hit) continue;
        taken[r].push([x0, x0 + w]);
        label(ctx, it.text, x0, y, it.color, px);
        break;
      }
    }
  }

  /* ---------------- Main chart ---------------- */
  function createMain(container, env) {
    const C = env.colors;
    let model = null, axis = 'distance', dataKey = '', yRange = null, force = true, step = 1, xr = [0, 1], tag = null, nowS = 0, bandShown = null, axisBoxes = [];
    let view = {t: [], y: [], m: []};

    function yValues(u, splits) {
      const labels = splits.map(v => axis === 'distance' ? (Math.abs(v) < step * 1e-6 ? '0' : F.signed(v, F.tickDecimals(step))) : F.tick(v, step));
      return clearUnderBoxes(u, splits, labels, axisBoxes);
    }
    function ySplits(u) {
      const [min, max] = [u.scales.y.min, u.scales.y.max];
      return S.ticks(min, max, step);
    }
    function strikeY() {
      const m = model && model.market;
      if (!m || m.strikeState === 'missing') return null;
      return axis === 'distance' ? 0 : m.strike;
    }
    /* ±1 and ±2 sd of the move over the time left, around the target, out to the close (Window view only). */
    function band() {
      const st = env.state(), m = model && model.market, t = model && model.typical;
      if (st.view !== 'window' || st.band === 'off' || !m || !model.current || m.strikeState === 'missing' || !t) return null;
      const bp = st.band === 'realized' ? t.rv15Bp : st.band === 'implied' ? t.impliedBp : t.sdBp;
      if (!finite(bp) || bp <= 0 || !finite(m.closeMs) || !finite(m.openMs)) return null;
      return {bp, strike: m.strike, openMs: m.openMs, closeMs: m.closeMs, centre: axis === 'distance' ? 0 : m.strike, basis: st.band};
    }
    const half = (b, k, tMs) => D.bandHalfWidth(k, b.bp, b.strike, b.closeMs, tMs);
    function drawBand(u, b) {
      const ctx = u.ctx, {left, top, width, height} = u.bbox, px = ratio();
      const x0 = Math.max(u.scales.x.min, b.openMs / 1000), x1 = Math.min(u.scales.x.max, b.closeMs / 1000);
      if (x1 <= x0) return;
      const steps = 90, pts = [];
      for (let i = 0; i <= steps; i++) { const t = x0 + (x1 - x0) * i / steps; pts.push([u.valToPos(t, 'x', true), t]); }
      for (const [k, fill] of [[2, C.band2], [1, C.band1]]) {
        ctx.beginPath();
        pts.forEach(([x, t], i) => { const y = u.valToPos(b.centre + half(b, k, t * 1000), 'y', true); if (i) ctx.lineTo(x, y); else ctx.moveTo(x, y); });
        for (let i = pts.length - 1; i >= 0; i--) ctx.lineTo(pts[i][0], u.valToPos(b.centre - half(b, k, pts[i][1] * 1000), 'y', true));
        ctx.closePath(); ctx.fillStyle = fill; ctx.fill();
      }
      ctx.strokeStyle = C.fg2; ctx.lineWidth = px; ctx.setLineDash([2 * px, 3 * px]);
      for (const k of [2, 1, -1, -2]) {
        ctx.beginPath();
        pts.forEach(([x, t], i) => { const y = u.valToPos(b.centre + Math.sign(k) * half(b, Math.abs(k), t * 1000), 'y', true); if (i) ctx.lineTo(x, y); else ctx.moveTo(x, y); });
        ctx.stroke();
      }
      ctx.setLineDash([]);
      // Labels where the band starts, kept inside the plot.
      ctx.font = (11 * px) + 'px ' + FONT; ctx.fillStyle = C.fg2; ctx.textBaseline = 'middle';
      const xl = pts[0][0] + 4 * px;
      for (const k of [2, 1, -1, -2]) {
        const y = u.valToPos(b.centre + Math.sign(k) * half(b, Math.abs(k), x0 * 1000), 'y', true) + (k > 0 ? 8 : -8) * px;
        if (y > top + 8 * px && y < top + height - 8 * px) ctx.fillText((k > 0 ? '+' : '−') + Math.abs(k) + ' sd', xl, y);
      }
    }
    /* Vertical time markers: each listed window's open and halfway (with that window's halfway tick and target),
     * scheduled releases. `age` 0 is the newest window. Labels are drawn in overlay(). */
    function markers() {
      const out = [], ws = (model && model.windows) || [];
      ws.forEach((w, i) => {
        if (!w.listed) return;
        const age = ws.length - 1 - i;
        out.push({t: w.open / 1000, kind: 'open', label: 'Open ' + F.clock(w.open, false), age});
        out.push({t: (w.open + 450000) / 1000, kind: 'half', label: 'Halfway', hw: w.halfway, strike: w.strike, age});
      });
      for (const r of releases(model)) out.push({t: r.time_ms / 1000, kind: 'release', label: releaseLabel(r), age: 0});
      return out;
    }
    /* The y of a window's target: 0 in From-target mode, its strike in Price mode; null without a target. */
    const targetY = w => (finite(w.strike) ? (axis === 'distance' ? 0 : w.strike) : null);
    function background(u) {
      const ctx = u.ctx, {left, top, width, height} = u.bbox, px = ratio();
      ctx.save();
      ctx.textAlign = 'left';
      ctx.beginPath(); ctx.rect(left, top, width, height); ctx.clip();
      // Shading above and below each window's own target.
      for (const w of (model && model.windows) || []) {
        const ty = targetY(w);
        if (ty === null) continue;
        const xa = Math.max(left, u.valToPos(w.open / 1000, 'x', true)), xb = Math.min(left + width, u.valToPos(w.close / 1000, 'x', true));
        if (xb <= xa) continue;
        const yy = Math.max(top, Math.min(top + height, u.valToPos(ty, 'y', true)));
        box(ctx, xa, top, xb - xa, yy - top, C.upFill);
        box(ctx, xa, yy, xb - xa, top + height - yy, C.downFill);
      }
      const b = band();
      bandShown = b ? {basis: b.basis, bp: b.bp, centre: b.centre, halfNow: half(b, 1, nowS * 1000), half2Now: half(b, 2, nowS * 1000)} : null;
      if (b) drawBand(u, b);
      for (const mk of markers()) {
        if (mk.kind === 'release') continue;
        const x = Math.round(u.valToPos(mk.t, 'x', true)) + 0.5;
        if (x <= left + 1 || x >= left + width - 1) continue;
        ctx.strokeStyle = mk.kind === 'release' ? C.event : C.mark; ctx.lineWidth = (mk.kind === 'release' ? 1.5 : 1) * px;
        ctx.setLineDash(mk.kind === 'half' ? [4 * px, 4 * px] : mk.kind === 'open' ? [1 * px, 3 * px] : []);
        ctx.beginPath(); ctx.moveTo(x, top); ctx.lineTo(x, top + height); ctx.stroke();
      }
      ctx.setLineDash([]);
      // Each listed window's final minute; the current one is named, with its settlement samples so far.
      const ws = (model && model.windows) || [];
      ws.forEach((w, i) => {
        if (!w.listed) return;
        const x0 = u.valToPos(w.close / 1000 - 60, 'x', true), x1 = u.valToPos(w.close / 1000, 'x', true);
        if (!(x1 > left && x0 < left + width)) return;
        box(ctx, Math.max(left, x0), top, Math.min(left + width, x1) - Math.max(left, x0), height, C.targetFill);
        if (i !== ws.length - 1 || x0 <= left) return;
        const fm = model.current && model.brti.settlement;
        const t = 'Final minute' + (fm && fm.end_ms_exclusive === w.close && fm.count > 0 ? ' · ' + fm.count + '/60' : '');
        ctx.fillStyle = C.label; ctx.font = (11 * px) + 'px ' + FONT; ctx.textBaseline = 'top';
        ctx.fillText(t, Math.min(x0 + 4 * px, left + width - ctx.measureText(t).width - 4 * px), top + 4 * px);
      });
      ctx.strokeStyle = C.ruleStrong; ctx.lineWidth = px; ctx.fillStyle = C.label; ctx.font = (11 * px) + 'px ' + FONT; ctx.textBaseline = 'top';
      for (const b of D.boundaries(u.scales.x.min, u.scales.x.max)) {
        const x = Math.round(u.valToPos(b, 'x', true)) + 0.5;
        if (x <= left + 1 || x >= left + width - 1) continue;
        ctx.beginPath(); ctx.moveTo(x, top); ctx.lineTo(x, top + height); ctx.stroke();
        const label = F.clock(b * 1000, false), w = ctx.measureText(label).width;
        ctx.fillText(label, x + 4 * px + w > left + width ? x - 4 * px - w : x + 4 * px, top + 18 * px);
      }
      ctx.restore();
    }
    function overlay(u) {
      const ctx = u.ctx, {left, top, width, height} = u.bbox, px = ratio(), m = model && model.market;
      const right = left + width, ws = (model && model.windows) || [];
      ctx.save();
      ctx.textAlign = 'left';
      ctx.setLineDash([]);
      const boxes = [], avoid = [];
      ctx.save();
      ctx.beginPath(); ctx.rect(left, top, width, height); ctx.clip();
      ctx.font = (11 * px) + 'px ' + FONT;
      // Release lines above the gridlines (drawn after drawClear), translucent over the data.
      ctx.setLineDash([]);
      for (const r of releases(model)) {
        const x = Math.round(u.valToPos(r.time_ms / 1000, 'x', true)) + 0.5;
        if (x <= left || x >= right) continue;
        ctx.globalAlpha = 0.9; ctx.strokeStyle = C.event; ctx.lineWidth = 1.5 * px;
        ctx.beginPath(); ctx.moveTo(x, top); ctx.lineTo(x, top + height); ctx.stroke();
        ctx.globalAlpha = 1;
      }
      // Each window's target as a dashed segment over that window; in Price mode the segments step at each close.
      ctx.strokeStyle = C.target; ctx.lineWidth = 1.5 * px; ctx.setLineDash([8 * px, 5 * px]);
      let prevEnd = null;
      for (const w of ws) {
        const ty = targetY(w);
        if (ty === null) { prevEnd = null; continue; }
        const xa = Math.max(left, u.valToPos(w.open / 1000, 'x', true)), xb = Math.min(right, u.valToPos(w.close / 1000, 'x', true));
        const y = Math.round(u.valToPos(ty, 'y', true)) + 0.5;
        if (xb > xa) {
          ctx.beginPath();
          if (prevEnd && Math.abs(prevEnd[0] - xa) < 1 && prevEnd[1] !== y) ctx.moveTo(xa, prevEnd[1]), ctx.lineTo(xa, y);
          else ctx.moveTo(xa, y);
          ctx.lineTo(xb, y); ctx.stroke();
        }
        prevEnd = xb > xa ? [xb, y] : null;
      }
      ctx.setLineDash([]);
      // The current target's label, beside its line at the right inside the current window. While that window is
      // narrower than the label (the first seconds after a close in 2m, minutes in 30m), the label goes to the top-left
      // corner instead of over the previous window and its own target label.
      const sy = strikeY();
      const hits = (r, list) => list.some(([a, b, c, d]) => r[0] < c + 10 * px && r[2] > a - 10 * px && r[1] < d && r[3] > b);
      if (sy !== null) {
        const y = Math.round(u.valToPos(sy, 'y', true)) + 0.5;
        if (y >= top && y <= top + height) {
          const t = 'Target ' + F.usd(m.strike) + (m.strikeState === 'computed' ? ' · computed' : '');
          ctx.font = (12 * px) + 'px ' + FONT; ctx.textBaseline = 'middle';
          const ly = y + (y - top < 24 * px ? 12 : -12) * px, tw = ctx.measureText(t).width + 8 * px;
          const x0 = finite(m.openMs) ? Math.max(left, u.valToPos(m.openMs / 1000, 'x', true)) : left;
          if (right - 8 * px - tw >= x0 + 4 * px) {
            label(ctx, t, right - 8 * px, ly, C.target, px, 'right');
            avoid.push([right - 8 * px - tw, ly - 9 * px, right - 8 * px, ly + 9 * px]);
          } else {
            const w = label(ctx, t, left + 6 * px, top + 14 * px, C.target, px);
            avoid.push([left + 6 * px, top + 6 * px, left + 6 * px + w, top + 22 * px]);
          }
        }
      }
      // Earlier windows: their target named at the end of their segment, and their settlement (the next target)
      // as a line across their final minute, named beside it; labels that would cover another are left out.
      ctx.font = (11 * px) + 'px ' + FONT; ctx.textBaseline = 'middle';
      for (let i = ws.length - 2; i >= 0; i--) {
        const w = ws[i];
        if (targetY(w) === null) continue;
        const xa = Math.max(left, u.valToPos(w.open / 1000, 'x', true)), xb = Math.min(right, u.valToPos(w.close / 1000, 'x', true));
        if (xb <= xa) continue;
        // The settlement in the target colour (it is the next window's target), solid where the targets are dashed,
        // so it does not merge with the dashed 60 s mean that ends on it; its label sits on a dark box.
        if (finite(w.settled)) {
          const yv = axis === 'distance' ? w.settled - w.strike : w.settled, sy2 = Math.round(u.valToPos(yv, 'y', true)) + 0.5;
          const f0 = Math.max(left, u.valToPos(w.close / 1000 - 60, 'x', true));
          if (xb > f0 && sy2 >= top && sy2 <= top + height) {
            ctx.strokeStyle = C.target; ctx.lineWidth = 2.5 * px; ctx.setLineDash([]);
            ctx.beginPath(); ctx.moveTo(f0, sy2); ctx.lineTo(xb, sy2); ctx.stroke();
            const t = 'Settled ' + (axis === 'distance' ? F.signedUsd(yv) : F.usd(yv)), tw = ctx.measureText(t).width + 8 * px;
            const r = [f0 - 4 * px - tw, sy2 - 8 * px, f0 - 4 * px, sy2 + 8 * px];
            if (r[0] > xa && !hits(r, avoid)) { label(ctx, t, r[0], sy2, C.target, px); avoid.push(r); }
          }
        }
        const y = u.valToPos(targetY(w), 'y', true);
        if (y < top + 10 * px || y > top + height - 10 * px) continue;
        // Above the line, else below it (the current target's label may take the place above), full then short.
        const tries = [];
        for (const dy of y - top < 24 * px ? [12] : [-12, 12]) for (const t of ['Target ' + F.usd(w.strike), F.usd(w.strike, 0)]) tries.push([t, y + dy * px]);
        for (const [t, ly] of tries) {
          const tw = ctx.measureText(t).width + 8 * px, r = [xb - 6 * px - tw, ly - 8 * px, xb - 6 * px, ly + 8 * px];
          if (r[0] < xa + 4 * px || hits(r, avoid)) continue;
          label(ctx, t, xb - 6 * px, ly, C.target, px, 'right');
          avoid.push(r);
          break;
        }
      }
      // Halfway ticks as dots at their window's distance; labels along the bottom without overlaps.
      ctx.font = (11 * px) + 'px ' + FONT;
      const items = [];
      for (const mk of markers()) {
        const x = u.valToPos(mk.t, 'x', true);
        if (x < left - 1 || x > right + 1) continue;
        let text = mk.label;
        if (mk.kind === 'half') {
          const hw = mk.hw;
          if (hw && finite(hw.brti)) {
            const own = finite(mk.strike) ? hw.brti - mk.strike : null;
            text = 'Halfway ' + F.usd(hw.brti) + (own !== null ? ' · ' + F.signedUsd(own) : '');
            const yv = axis === 'distance' ? own : hw.brti;
            if (finite(yv)) {
              const y = u.valToPos(yv, 'y', true);
              if (y >= top && y <= top + height) {
                ctx.fillStyle = C.fg2; ctx.strokeStyle = C.bg; ctx.lineWidth = 2 * px;
                ctx.beginPath(); ctx.rect(x - 4 * px, y - 4 * px, 8 * px, 8 * px); ctx.fill(); ctx.stroke();
              }
            }
          }
        }
        items.push({x, text, color: mk.kind === 'release' ? C.event : C.fg2, priority: mk.age * 3 + (mk.kind === 'half' ? 0 : mk.kind === 'release' ? 1 : 2)});
      }
      // A release after the visible range but within 15 minutes of it: a tag at the right edge.
      for (const r of releases(model)) {
        const t = r.time_ms / 1000;
        if (t <= u.scales.x.max || t > u.scales.x.max + 900) continue;
        const after = m && finite(m.closeMs) && Math.abs(u.scales.x.max * 1000 - m.closeMs) < 1000 ? ' · ' + F.countdown(r.time_ms - m.closeMs) + ' after close' : '';
        const text = releaseLabel(r) + after + ' ▶';
        items.push({x: right - 8 * px - ctx.measureText(text).width, text, color: C.event, priority: 1});
      }
      placeLabels(ctx, items, px, left, right, top + height - 12 * px, 3, avoid);
      // Final minute: the running mean of the one-second ticks so far, as a line across the final-minute zone;
      // its value is the accent tag on the axis.
      const fm = model && model.current && model.brti.settlement, strikeNow = m && m.strikeState !== 'missing' ? m.strike : null;
      let fmTag = null;
      if (fm && m && finite(fm.mean) && fm.count > 0 && fm.end_ms_exclusive === m.closeMs && strikeNow !== null) {
        const yv = axis === 'distance' ? fm.mean - strikeNow : fm.mean, y = Math.round(u.valToPos(yv, 'y', true)) + 0.5;
        const x0 = u.valToPos(fm.start_ms / 1000, 'x', true), x1 = u.valToPos(fm.end_ms_exclusive / 1000, 'x', true);
        if (y >= top && y <= top + height && x1 > left) {
          ctx.strokeStyle = C.accent; ctx.lineWidth = 2.5 * px;
          ctx.beginPath(); ctx.moveTo(Math.max(left, x0), y); ctx.lineTo(Math.min(right, x1), y); ctx.stroke();
          fmTag = {y, text: 'Mean ' + (axis === 'distance' ? F.signedUsd(yv) : F.usd(yv))};
        }
      }
      ctx.restore();
      ctx.font = 'bold ' + (12 * px) + 'px ' + FONT; ctx.textBaseline = 'middle';
      const li = lastFinite(view.t, view.y, u.scales.x.max);
      const last = li >= 0 ? view.y[li] : null;
      // Axis tags stacked so none covers another: target, final-minute mean, then BRTI when it sits on the axis.
      const axisTag = (y, text, fill, color, minY) => {
        const w = ctx.measureText(text).width + 10 * px, h = 18 * px;
        let by = Math.max(top, Math.min(top + height - h, y - h / 2));
        for (const [a, b] of boxes) if (by < b * px && by + h > a * px) by = b * px;
        if (minY !== undefined) by = Math.max(by, minY);
        box(ctx, right + 2 * px, by, w, h, fill);
        boxes.push([by / px, (by + h) / px]);
        ctx.fillStyle = color; ctx.fillText(text, right + 7 * px, by + h / 2);
      };
      if (sy !== null) {
        const y = Math.round(u.valToPos(sy, 'y', true)) + 0.5;
        if (y >= top && y <= top + height) axisTag(y, axis === 'distance' ? '0' : F.num(m.strike, 0), C.target, C.bg);
        else if (finite(last)) {
          const label = 'Target ' + F.usd(m.strike) + (m.strikeState === 'computed' ? ' · computed' : '');
          const above = y < top, edge = above ? top + 12 * px : top + height - 12 * px;
          const text = (above ? '▲ ' : '▼ ') + label + ' · ' + F.usd(Math.abs(sy - last)) + (above ? ' above' : ' below');
          ctx.font = 'bold ' + (12 * px) + 'px ' + FONT;
          const w = ctx.measureText(text).width + 12 * px;
          box(ctx, left + 6 * px, edge - 10 * px, w, 20 * px, C.bg);
          ctx.strokeStyle = C.target; ctx.lineWidth = px; ctx.strokeRect(left + 6 * px + 0.5, edge - 10 * px + 0.5, w, 20 * px);
          ctx.fillStyle = C.target; ctx.fillText(text, left + 12 * px, edge);
        }
      } else if (model) {
        // No current market (the weekly pause, an outage): the exchange state; a current market without a target yet: pending.
        ctx.fillStyle = C.target; ctx.font = 'bold ' + (12 * px) + 'px ' + FONT; ctx.textBaseline = 'top';
        ctx.fillText(D.exchangeText(model, ms => F.clock(ms, false)) || 'Target pending', left + 8 * px, top + 6 * px);
        ctx.textBaseline = 'middle';
      }
      if (fmTag) { ctx.font = 'bold ' + (11 * px) + 'px ' + FONT; axisTag(fmTag.y, fmTag.text, C.accent, C.bg); ctx.font = 'bold ' + (12 * px) + 'px ' + FONT; }
      tag = li >= 0 && env.live() ? {t: view.t[li], value: last} : null;
      if (li >= 0 && env.live()) {
        const x = Math.min(right, u.valToPos(view.t[li], 'x', true)), y = u.valToPos(last, 'y', true);
        if (y >= top - 1 && y <= top + height + 1) {
          ctx.fillStyle = C.fg; ctx.strokeStyle = C.bg; ctx.lineWidth = 2 * px;
          ctx.beginPath(); ctx.arc(x, y, 4 * px, 0, Math.PI * 2); ctx.fill(); ctx.stroke();
          const text = axis === 'distance' ? F.signedUsd(last) : F.usd(last);
          ctx.font = 'bold ' + (13 * px) + 'px ' + FONT;
          const w = ctx.measureText(text).width + 12 * px, h = 22 * px;
          const fill = axis === 'distance' ? (last > 0 ? C.up : last < 0 ? C.down : C.fg) : C.fg;
          let bx = x + 10 * px;
          if (bx + w > right) bx = right + 2 * px;
          let by = Math.max(top, Math.min(top + height - h, y - h / 2));
          if (bx >= right) for (const [a, b] of boxes) if (by < b * px && by + h > a * px) by = (y < a * px ? a * px - h : b * px);
          by = Math.max(top, Math.min(top + height - h, by));
          box(ctx, bx, by, w, h, fill);
          if (bx >= right) boxes.push([by / px, (by + h) / px]);
          ctx.fillStyle = C.bg; ctx.textBaseline = 'middle'; ctx.fillText(text, bx + 6 * px, by + h / 2);
        }
      }
      ctx.restore();
      axisBoxes = boxes;
    }
    const plot = new root.uPlot({
      width: Math.max(10, container.clientWidth), height: Math.max(10, container.clientHeight),
      padding: [12, 8, 0, 30],
      legend: {show: false},
      select: {show: false},
      cursor: {drag: {x: false, y: false}, points: {size: 7, fill: C.fg}, sync: {key: 'ksd-time', setSeries: false}},
      scales: {x: {time: true, auto: false}, y: {auto: false, range: (u, min, max) => [min, max]}},
      axes: [
        {stroke: C.label, font: '12px ' + FONT, grid: {stroke: C.grid, width: 1}, ticks: {show: false}, size: 26, gap: 4, space: 80,
          values: (u, vals) => vals.map(v => F.clock(v * 1000, u.scales.x.max - u.scales.x.min <= 300))},
        {side: 1, stroke: C.label, font: '12px ' + FONT, grid: {stroke: C.grid, width: 1}, ticks: {show: false}, size: 86, gap: 8,
          splits: ySplits, values: yValues}
      ],
      // Two BRTI and two mean series, for the windows of even and odd index: in From-target mode neighbouring windows
      // never share a line, so each window's line ends at its close. In Price mode the first of each pair holds
      // the whole line and the second is hidden.
      series: [{},
        {label: 'BRTI', stroke: C.fg, width: 2.2, spanGaps: false, points: {show: false}},
        {label: 'BRTI', stroke: C.fg, width: 2.2, spanGaps: false, points: {show: false}},
        {label: '60s mean', stroke: C.accent, width: 1.6, dash: [6, 4], spanGaps: false, points: {show: false}},
        {label: '60s mean', stroke: C.accent, width: 1.6, dash: [6, 4], spanGaps: false, points: {show: false}}],
      hooks: {drawClear: [background], draw: [overlay], setCursor: [u => env.onHover(u.cursor.idx)]}
    }, [[], [], [], [], []], container);

    function computeY() {
      const st = env.state();
      let ext = S.extent(view.t, [view.y, st.showMean ? view.m : null], xr[0], xr[1]);
      // With the band on, the range also holds the target ± 1 sd at this moment.
      const b = band(), w = b ? half(b, 1, nowS * 1000) : null;
      if (finite(w) && w > 0) ext = ext ? {min: Math.min(ext.min, b.centre - w), max: Math.max(ext.max, b.centre + w), count: ext.count} : {min: b.centre - w, max: b.centre + w, count: 0};
      const li = lastFinite(view.t, view.y, xr[1]);
      const sy = strikeY();
      const divisions = Math.max(2, Math.floor(plot.bbox.height / ratio() / 44));
      const next = S.range({mode: st.scale, ext, centre: sy, last: li >= 0 ? view.y[li] : null, step: st.gridStep, divisions, previous: st.scale === 'grid' ? yRange : null});
      if (!next) { if (!yRange) yRange = [-1, 1]; return; }
      yRange = force || st.scale === 'grid' ? next : S.ease(yRange, next, 0.3);
      force = false;
      const span = yRange[1] - yRange[0];
      step = st.scale === 'grid' ? st.gridStep : S.niceStep(span, Math.max(2, plot.bbox.height / ratio() / 46));
      return ext;
    }
    function xRange(nowSec) {
      const st = env.state(), m = model && model.market;
      if (st.view === 'window') {
        if (m && finite(m.openMs) && finite(m.closeMs) && nowSec * 1000 < m.closeMs + 60000) return [m.openMs / 1000, m.closeMs / 1000];
        const open = Math.floor(nowSec / 900) * 900;
        return [open, open + 900];
      }
      // Scrolling views move in whole pixels: the range only changes when the right edge has moved by one pixel of
      // time, so a 30m view repaints about once a second between polls instead of every frame.
      // The right edge is rounded up, so the newest point is always inside the range and the tag shows it.
      const span = st.view === '30m' ? 1800 : 120, per = span / Math.max(1, plot.bbox.width / ratio());
      const end = Math.ceil(nowSec / per) * per;
      return [end - span, end];
    }
    let lastExt = null, applied = null;
    /* Scales are set only when they change: a fixed Window view with a settled range costs no redraw per frame
     * (new data still redraws through setData). */
    function frame(nowSec) {
      if (!model) return;
      nowS = nowSec;
      xr = xRange(nowSec);
      lastExt = computeY();
      const want = [xr[0], xr[1], yRange[0], yRange[1]];
      if (applied && want.every((v, i) => Math.abs(v - applied[i]) <= 1e-9 * Math.max(1, Math.abs(v)))) return;
      applied = want;
      plot.batch(() => {
        plot.setScale('x', {min: xr[0], max: xr[1]});
        plot.setScale('y', {min: yRange[0], max: yRange[1]});
      });
    }
    return {
      plot,
      update(next, nowSec) {
        model = next;
        const st = env.state();
        const effective = st.axis === 'distance' && next.market && next.market.strikeState !== 'missing' ? 'distance' : 'price';
        const s = next.series.brti;
        const key = s.key + '|' + effective;
        if (effective !== axis) force = true;
        axis = effective;
        if (key !== dataKey) {
          dataKey = key;
          const d = effective === 'distance';
          view = {t: s.t, y: d ? s.dist : s.price, m: d ? s.meanDist : s.mean};
          plot.setData(d ? [s.t, s.distA, s.distB, s.meanA, s.meanB] : [s.t, s.price, s.price, s.mean, s.mean], false);
        }
        // Every poll repaints (setData alone does not, and the overlays follow the model); frames in between
        // repaint only when the scales move.
        applied = null;
        const shown = [true, effective === 'distance', st.showMean, st.showMean && effective === 'distance'];
        shown.forEach((on, i) => { if (plot.series[i + 1].show !== on) plot.setSeries(i + 1, {show: on}); });
        frame(nowSec);
      },
      frame,
      reset() { force = true; applied = null; },
      resize() {
        if (container.clientWidth > 0 && container.clientHeight > 0) {
          plot.setSize({width: container.clientWidth, height: container.clientHeight});
          plot.setCursor({left: -10, top: -10});
          force = true; applied = null;
        }
      },
      axis: () => axis,
      xRange: () => xr.slice(),
      visible() {
        const out = [];
        const i0 = S.lowerBound(view.t, xr[0]);
        for (let i = i0; i < view.t.length && view.t[i] <= xr[1]; i++) out.push([view.t[i], view.y[i], view.m[i]]);
        return out;
      },
      diagnostics() {
        return {axis, tag, band: bandShown, xMin: plot.scales.x.min, xMax: plot.scales.x.max, yMin: plot.scales.y.min, yMax: plot.scales.y.max, step, extent: lastExt,
          ticks: S.ticks(plot.scales.y.min, plot.scales.y.max, step).length, width: plot.width, height: plot.height};
      },
      hoverValues(idx) { return idx == null ? null : {t: view.t[idx], y: view.y[idx], m: view.m[idx]}; }
    };
  }

  /* ---------------- YES chart ---------------- */
  const YES_RULE = {fraction: 0.15, minPad: 0.5};
  /* Bottom share of the plot holding the contracts strip; the quote lines use the rest. */
  const STRIP = 0.26;
  /* Bucket widths (s) for the contracts strip: the smallest giving each bar at least BAR_PX pixels. */
  const BUCKETS = [1, 2, 5, 10, 15, 30, 60, 120, 300];
  const BAR_PX = 3;
  function bucketWidth(spanS, widthPx) {
    const perS = widthPx / Math.max(1e-9, spanS);
    return BUCKETS.find(w => w * perS >= BAR_PX) || BUCKETS[BUCKETS.length - 1];
  }
  function createYes(container, env) {
    const C = env.colors;
    let model = null, dataKey = '', yRange = null, dataRange = null, step = 1, xr = [0, 1], applied = null, axisBoxes = [], stripShown = null;
    let q = {t: [], bid: [], ask: [], mid: []};

    /* Under the quote lines: 15-minute closes, the current window's open and halfway, and the contracts strip:
     * Kalshi contracts per bucket (every market), YES takers up and NO takers down from its middle line. */
    function under(u) {
      const ctx = u.ctx, {left, top, width, height} = u.bbox, px = ratio(), right = left + width;
      ctx.save();
      ctx.textAlign = 'left';
      ctx.beginPath(); ctx.rect(left, top, width, height); ctx.clip();
      const m = model && model.market;
      const marks = [];
      if (m && finite(m.openMs)) marks.push([m.openMs / 1000, C.mark, [1 * px, 3 * px]], [(m.openMs + 450000) / 1000, C.mark, [4 * px, 4 * px]]);
      for (const [t, color, dash] of marks) {
        const x = Math.round(u.valToPos(t, 'x', true)) + 0.5;
        if (x <= left || x >= right) continue;
        ctx.strokeStyle = color; ctx.lineWidth = px; ctx.setLineDash(dash);
        ctx.beginPath(); ctx.moveTo(x, top); ctx.lineTo(x, top + height); ctx.stroke();
      }
      ctx.setLineDash([]);
      ctx.strokeStyle = C.ruleStrong; ctx.lineWidth = px; ctx.fillStyle = C.label; ctx.font = (11 * px) + 'px ' + FONT; ctx.textBaseline = 'top';
      for (const b of D.boundaries(u.scales.x.min, u.scales.x.max)) {
        const x = Math.round(u.valToPos(b, 'x', true)) + 0.5;
        if (x <= left + 1 || x >= right - 1) continue;
        ctx.beginPath(); ctx.moveTo(x, top); ctx.lineTo(x, top + height); ctx.stroke();
        const lab = F.clock(b * 1000, false), w = ctx.measureText(lab).width;
        ctx.fillText(lab, x + 4 * px + w > right ? x - 4 * px - w : x + 4 * px, top + 2 * px);
      }
      // Contracts strip.
      const sTop = top + height * (1 - STRIP), sH = height * STRIP, mid = Math.round(sTop + sH / 2) + 0.5, half = sH / 2 - 2 * px;
      ctx.fillStyle = C.bg; ctx.fillRect(left, sTop, width, sH);
      ctx.strokeStyle = C.ruleStrong; ctx.lineWidth = px;
      ctx.beginPath(); ctx.moveTo(left, Math.round(sTop) + 0.5); ctx.lineTo(right, Math.round(sTop) + 0.5); ctx.stroke();
      ctx.strokeStyle = C.grid; ctx.beginPath(); ctx.moveTo(left, mid); ctx.lineTo(right, mid); ctx.stroke();
      stripShown = null;
      if (model && model.tradeBuckets) {
        const x0 = u.scales.x.min, x1 = u.scales.x.max, w = bucketWidth(x1 - x0, width / px);
        const b = model.tradeBuckets(x0, x1, w);
        let max = 0;
        for (let i = 0; i < b.n; i++) { if (b.yes[i] > max) max = b.yes[i]; if (b.no[i] > max) max = b.no[i]; }
        const bw = Math.max(1, (u.valToPos(b.start + w, 'x', true) - u.valToPos(b.start, 'x', true)) - px);
        // Bar height ∝ √contracts, so one burst does not flatten every other bucket.
        const hOf = v => Math.max(px, Math.sqrt(v / max) * half);
        if (max > 0) for (let i = 0; i < b.n; i++) {
          const xa = u.valToPos(b.start + i * w, 'x', true);
          if (xa + bw < left || xa > right) continue;
          if (b.yes[i] > 0) { const h = hOf(b.yes[i]); ctx.fillStyle = C.up; ctx.fillRect(xa, mid - 0.5 - h, bw, h); }
          if (b.no[i] > 0) { const h = hOf(b.no[i]); ctx.fillStyle = C.down; ctx.fillRect(xa, mid + 0.5, bw, h); }
        }
        stripShown = {bucketS: w, max, buckets: b.n, per: w >= 60 ? w / 60 + ' min' : w + ' s'};
      }
      ctx.restore();
    }
    function overlay(u) {
      const ctx = u.ctx, {left, top, width, height} = u.bbox, px = ratio(), right = left + width;
      const lineBottom = top + height * (1 - STRIP);
      ctx.save();
      ctx.font = 'bold ' + (12 * px) + 'px ' + FONT; ctx.textBaseline = 'middle';
      const tags = [], boxes = [];
      const lastOf = arr => { for (let i = arr.length - 1; i >= 0; i--) if (finite(arr[i])) return arr[i]; return null; };
      if (env.live() && model && model.current) {
        const bid = model.quotes.yesBid, ask = model.quotes.yesAsk;
        if (finite(ask)) tags.push([ask, C.down]);
        if (finite(bid)) tags.push([bid, C.up]);
      } else {
        const a = lastOf(q.ask), b = lastOf(q.bid);
        if (finite(a)) tags.push([a, C.down]);
        if (finite(b)) tags.push([b, C.up]);
      }
      const shown = tags.map(([v, fill]) => [v, fill, u.valToPos(v, 'y', true)]).filter(([, , y]) => y >= top - 1 && y <= lineBottom + 1);
      const h = 18 * px, tops = stackTags(shown.map(t => t[2]), top, lineBottom, h);
      shown.forEach(([v, fill], i) => {
        const by = tops[i], text = F.cents(v), w = ctx.measureText(text).width + 10 * px;
        box(ctx, right + 2 * px, by, w, h, fill);
        ctx.fillStyle = C.bg; ctx.fillText(text, right + 7 * px, by + h / 2);
        boxes.push([by / px, (by + h) / px]);
      });
      // The contracts strip's key in the axis gutter beside it (no tick labels there), so it covers no bars;
      // as many lines as the strip's height holds.
      if (stripShown) {
        const sTop = top + height * (1 - STRIP), sH = height * STRIP, lh = 11 * px;
        const per = 'per ' + stripShown.per, max = 'max ' + F.contracts(stripShown.max);
        const n = Math.floor((sH - 2 * px) / lh);
        const lines = n >= 4 ? ['Contracts', per, '√ scale', max] : n === 3 ? ['Contracts', per + ' · √', max]
          : n === 2 ? ['Contracts / ' + stripShown.per, '√ · ' + max] : [max];
        ctx.font = (10 * px) + 'px ' + FONT; ctx.textBaseline = 'top'; ctx.textAlign = 'left'; ctx.fillStyle = C.label;
        lines.forEach((t, i) => ctx.fillText(t, right + 6 * px, sTop + 2 * px + i * lh));
        stripShown.key = lines;
        ctx.textBaseline = 'middle';
      }
      // Release lines above the gridlines.
      ctx.setLineDash([]);
      ctx.beginPath(); ctx.rect(left, top, width, height); ctx.clip();
      for (const r of releases(model)) {
        const x = Math.round(u.valToPos(r.time_ms / 1000, 'x', true)) + 0.5;
        if (x <= left || x >= right) continue;
        ctx.globalAlpha = 0.9; ctx.strokeStyle = C.event; ctx.lineWidth = 1.5 * px;
        ctx.beginPath(); ctx.moveTo(x, top); ctx.lineTo(x, top + height); ctx.stroke();
        ctx.globalAlpha = 1;
      }
      ctx.restore();
      axisBoxes = boxes;
    }
    const plot = new root.uPlot({
      width: Math.max(10, container.clientWidth), height: Math.max(10, container.clientHeight),
      padding: [12, 8, 0, 30],
      legend: {show: false},
      select: {show: false},
      cursor: {drag: {x: false, y: false}, points: {size: 6}, sync: {key: 'ksd-time', setSeries: false}},
      scales: {x: {time: true, auto: false}, y: {auto: false, range: (u, min, max) => [min, max]}},
      axes: [
        {stroke: C.label, font: '12px ' + FONT, grid: {stroke: C.grid, width: 1}, ticks: {show: false}, size: 24, gap: 4, space: 80,
          values: (u, vals) => vals.map(v => F.clock(v * 1000, u.scales.x.max - u.scales.x.min <= 300))},
        // Ticks only over the quote lines, not over the contracts strip.
        {side: 1, stroke: C.label, font: '12px ' + FONT, grid: {stroke: C.grid, width: 1}, ticks: {show: false}, size: 86, gap: 8,
          splits: u => S.ticks(dataRange ? dataRange[0] : u.scales.y.min, u.scales.y.max, step), values: (u, vals) => clearUnderBoxes(u, vals, vals.map(v => F.tick(v, step)), axisBoxes)}
      ],
      // Bid, ask and mid twice, for contracts of even and odd order, so a contract's path ends at its close.
      series: [{},
        {label: 'Bid', stroke: C.up, width: 2, spanGaps: false, points: {show: false}, paths: root.uPlot.paths.stepped({align: 1})},
        {label: 'Bid', stroke: C.up, width: 2, spanGaps: false, points: {show: false}, paths: root.uPlot.paths.stepped({align: 1})},
        {label: 'Ask', stroke: C.down, width: 2, dash: [7, 4], spanGaps: false, points: {show: false}, paths: root.uPlot.paths.stepped({align: 1})},
        {label: 'Ask', stroke: C.down, width: 2, dash: [7, 4], spanGaps: false, points: {show: false}, paths: root.uPlot.paths.stepped({align: 1})},
        {label: 'Mid', stroke: C.fg2, width: 1.4, dash: [2, 3], spanGaps: false, points: {show: false}},
        {label: 'Mid', stroke: C.fg2, width: 1.4, dash: [2, 3], spanGaps: false, points: {show: false}}],
      hooks: {drawClear: [under], draw: [overlay], setCursor: [u => env.onHover(u.cursor.idx)]}
    }, [[], [], [], [], [], [], []], container);

    /* The quote range (every market in view, and the live bid and ask) with padding, kept to 0–100 ¢; the scale
     * extends below it by the strip's share so the lines stay above the strip. */
    function computeY() {
      let all = S.extent(q.t, [q.bid, q.ask], xr[0], xr[1]);
      // The live bid and ask stay in range, so their tags show before the quote series has a point.
      if (env.live() && model && model.current) for (const v of [model.quotes.yesBid, model.quotes.yesAsk]) {
        if (finite(v)) all = all ? {min: Math.min(all.min, v), max: Math.max(all.max, v)} : {min: v, max: v};
      }
      let next = S.fit(all, YES_RULE);
      if (!next) next = dataRange || [0, 100];
      if (next[1] - next[0] < 2) { const c = (next[0] + next[1]) / 2; next = [c - 1, c + 1]; }
      if (next[0] < 0) next = [0, Math.min(100, next[1] - next[0])];
      if (next[1] > 100) next = [Math.max(0, 100 - (next[1] - next[0])), 100];
      dataRange = dataRange ? S.ease(dataRange, next, 0.3) : next;
      const span = dataRange[1] - dataRange[0];
      yRange = [dataRange[0] - span * STRIP / (1 - STRIP), dataRange[1]];
      step = Math.max(0.5, S.niceStep(span, Math.max(2, plot.bbox.height * (1 - STRIP) / ratio() / 30)));
    }
    return {
      plot,
      update(next, x) {
        model = next;
        const key = next.series.quotes.key;
        if (key !== dataKey) {
          dataKey = key;
          q = next.series.quotes;
          plot.setData([q.t, q.bidA, q.bidB, q.askA, q.askB, q.midA, q.midB], false);
        }
        applied = null;
        this.frame(x);
      },
      frame(x) {
        xr = x;
        computeY();
        const want = [xr[0], xr[1], yRange[0], yRange[1]];
        if (applied && want.every((v, i) => Math.abs(v - applied[i]) <= 1e-9 * Math.max(1, Math.abs(v)))) return;
        applied = want;
        plot.batch(() => { plot.setScale('x', {min: xr[0], max: xr[1]}); plot.setScale('y', {min: yRange[0], max: yRange[1]}); });
      },
      reset() { yRange = null; dataRange = null; applied = null; },
      resize() {
        if (container.clientWidth > 0 && container.clientHeight > 0) {
          plot.setSize({width: container.clientWidth, height: container.clientHeight});
          plot.setCursor({left: -10, top: -10});
          applied = null;
        }
      },
      hasData: () => S.extent(q.t, [q.bid, q.ask], xr[0], xr[1]) !== null,
      hoverValues(idx) { return idx == null ? null : {t: q.t[idx], bid: q.bid[idx], ask: q.ask[idx], mid: q.mid[idx]}; },
      diagnostics: () => ({yMin: plot.scales.y.min, yMax: plot.scales.y.max, quoteMin: dataRange ? dataRange[0] : null, quoteMax: dataRange ? dataRange[1] : null, step,
        quotes: q.t.length, strip: stripShown})
    };
  }

  /* ---------------- Strip trend line ---------------- */
  function drawSparkline(canvas, model, C, live) {
    const px = root.devicePixelRatio || 1, w = canvas.clientWidth, h = canvas.clientHeight;
    if (!w || !h) return;
    if (canvas.width !== Math.round(w * px) || canvas.height !== Math.round(h * px)) { canvas.width = Math.round(w * px); canvas.height = Math.round(h * px); }
    const ctx = canvas.getContext('2d');
    ctx.setTransform(px, 0, 0, px, 0, 0);
    ctx.clearRect(0, 0, w, h);
    const m = model && model.market, s = model && model.series.brti;
    if (!s || !s.t.length) return;
    const distance = m && m.strikeState !== 'missing';
    const ys = distance ? s.dist : s.price;
    const nowSec = model.nowMs / 1000;
    const x0 = m && finite(m.openMs) ? m.openMs / 1000 : nowSec - 900, x1 = m && finite(m.closeMs) ? m.closeMs / 1000 : nowSec;
    const ext = S.extent(s.t, [ys], x0, x1);
    if (!ext) return;
    let lo = Math.min(ext.min, distance ? 0 : ext.min), hi = Math.max(ext.max, distance ? 0 : ext.max);
    // At least a quarter of the window's 1 sd move ($10 without it) top to bottom, so the first seconds after a
    // close do not stretch a few dollars over the whole height.
    const t = model.typical || {}, sdUsd = finite(t.sdBp) && finite(t.usdPerBp) ? t.sdBp * t.usdPerBp : null;
    const minSpan = finite(sdUsd) ? sdUsd * 0.25 : 10;
    if (hi - lo < minSpan) { const c = (hi + lo) / 2; lo = c - minSpan / 2; hi = c + minSpan / 2; }
    const pad = Math.max((hi - lo) * 0.12, 0.5), ymin = lo - pad, ymax = hi + pad;
    const X = t => (t - x0) / (x1 - x0) * (w - 4) + 2, Y = v => h - 14 - (v - ymin) / (ymax - ymin) * (h - 18);
    ctx.font = '11px ' + FONT; ctx.fillStyle = C.label; ctx.textBaseline = 'bottom';
    ctx.fillText(distance ? 'BRTI − target, this window' : 'BRTI, this window', 2, h);
    if (distance) {
      ctx.strokeStyle = C.target; ctx.lineWidth = 1.2; ctx.setLineDash([5, 4]);
      ctx.beginPath(); ctx.moveTo(0, Y(0)); ctx.lineTo(w, Y(0)); ctx.stroke(); ctx.setLineDash([]);
    }
    ctx.strokeStyle = C.fg; ctx.lineWidth = 1.6; ctx.beginPath();
    let pen = false, li = -1;
    for (let i = S.lowerBound(s.t, x0); i < s.t.length && s.t[i] <= x1; i++) {
      if (!finite(ys[i])) { pen = false; continue; }
      const x = X(s.t[i]), y = Y(ys[i]);
      if (pen) ctx.lineTo(x, y); else ctx.moveTo(x, y);
      pen = true; li = i;
    }
    ctx.stroke();
    if (li >= 0 && live) {
      const v = ys[li];
      ctx.fillStyle = distance ? (v > 0 ? C.up : v < 0 ? C.down : C.fg) : C.fg;
      ctx.beginPath(); ctx.arc(X(s.t[li]), Y(v), 3.5, 0, Math.PI * 2); ctx.fill();
      return {t: s.t[li], value: v, axis: distance ? 'distance' : 'price'};
    }
    return null;
  }

  /* A small line over [x0, x1] (seconds) on a fixed vertical range, with a zero rule. Used for the per-venue rows. */
  function drawSpark(canvas, t, ys, x0, x1, lo, hi, color, C, dash) {
    const px = root.devicePixelRatio || 1, w = canvas.clientWidth, h = canvas.clientHeight;
    if (!w || !h) return;
    if (canvas.width !== Math.round(w * px) || canvas.height !== Math.round(h * px)) { canvas.width = Math.round(w * px); canvas.height = Math.round(h * px); }
    const ctx = canvas.getContext('2d');
    ctx.setTransform(px, 0, 0, px, 0, 0);
    ctx.clearRect(0, 0, w, h);
    if (!(hi > lo) || !(x1 > x0)) return;
    const X = x => (x - x0) / (x1 - x0) * (w - 2) + 1, Y = v => h - 1 - (Math.max(lo, Math.min(hi, v)) - lo) / (hi - lo) * (h - 2);
    ctx.strokeStyle = C.ruleStrong; ctx.lineWidth = 1;
    const z = Math.round(Y(0)) + 0.5;
    ctx.beginPath(); ctx.moveTo(0, z); ctx.lineTo(w, z); ctx.stroke();
    ctx.strokeStyle = color; ctx.lineWidth = 1.5; ctx.setLineDash(dash ? [3, 2] : []);
    ctx.beginPath();
    let pen = false;
    for (let i = S.lowerBound(t, x0); i < t.length && t[i] <= x1; i++) {
      if (!finite(ys[i])) { pen = false; continue; }
      if (pen) ctx.lineTo(X(t[i]), Y(ys[i])); else ctx.moveTo(X(t[i]), Y(ys[i]));
      pen = true;
    }
    ctx.stroke();
    ctx.setLineDash([]);
  }

  root.KSD.charts = {colors, createMain, createYes, drawSparkline, drawSpark, releases, releaseName, releaseLabel, stackTags, YES_RULE};
})(window);
