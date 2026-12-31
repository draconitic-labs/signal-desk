/* Trade tapes grouped per second, newest first, scrollable back through the whole window.
 * Only the rows in view exist in the page; the list scrolls over a spacer of full height. */
(function (root) {
  'use strict';
  const F = root.KSD.format;
  const ROW_H = 23;
  const el = (tag, cls, text) => { const n = document.createElement(tag); if (cls) n.className = cls; if (text !== undefined) n.textContent = text; return n; };

  /* spec: {columns: n, cells(g) -> [[text, cls], ...], rowClass(g), empty: text} */
  function createTape(list, spec) {
    const spacer = el('div', 'tape-spacer');
    const empty = el('div', 'empty-row', spec.empty);
    list.replaceChildren(spacer, empty);
    let view = null, count = 0, max = 1, rev = '', windowKey = '', frame = 0;
    const pool = [];
    const rowAt = i => view.rows[view.to - 1 - i];
    function paint() {
      frame = 0;
      spacer.style.height = count * ROW_H + 'px';
      empty.hidden = count > 0;
      const top = list.scrollTop, h = list.clientHeight || 400;
      const start = Math.max(0, Math.floor(top / ROW_H) - 2), end = Math.min(count, Math.ceil((top + h) / ROW_H) + 2);
      const need = Math.max(0, end - start);
      while (pool.length < need) {
        const r = el('div', 'tape-row');
        r.append(el('i', 'bar'));
        for (let k = 0; k < spec.columns; k++) r.append(el('span'));
        spacer.append(r); pool.push(r);
      }
      for (let j = 0; j < pool.length; j++) {
        const r = pool[j];
        if (j >= need) { r.hidden = true; continue; }
        const g = rowAt(start + j);
        // Rows leave the front of the list between polls (a scroll can paint before the next update).
        if (!g) { r.hidden = true; continue; }
        r.hidden = false;
        r.style.transform = 'translateY(' + (start + j) * ROW_H + 'px)';
        const cls = 'tape-row ' + spec.rowClass(g);
        if (r.className !== cls) r.className = cls;
        r.firstChild.style.width = (g.size / max * 100) + '%';
        const cells = spec.cells(g);
        for (let k = 0; k < cells.length; k++) {
          const span = r.children[k + 1], [text, c] = cells[k];
          if (span.textContent !== text) span.textContent = text;
          const sc = c || '';
          if (span.className !== sc) span.className = sc;
        }
      }
    }
    list.addEventListener('scroll', () => { if (!frame) frame = requestAnimationFrame(paint); }, {passive: true});
    return {
      /* v: {rev, rows (ascending), from, to, key (window identity)} */
      update(v) {
        const n = v ? v.to - v.from : 0, key = v ? String(v.key) : '';
        if (v && v.rev === rev && n === count && key === windowKey) return;
        if (key !== windowKey) list.scrollTop = 0;
        // A scrolled-back view stays on the same rows while newer seconds arrive at the top.
        else if (list.scrollTop > 0 && n > count) list.scrollTop += (n - count) * ROW_H;
        view = v; count = n; rev = v ? v.rev : ''; windowKey = key;
        max = 1e-12;
        if (v) for (let i = v.from; i < v.to; i++) if (v.rows[i].size > max) max = v.rows[i].size;
        paint();
      },
      resize() { if (view) paint(); },
      rowCount: () => count,
      rowHeight: ROW_H
    };
  }

  const priceRange = (lo, hi, fmt) => (lo === null || !Number.isFinite(lo) ? '—' : lo === hi ? fmt(lo) : fmt(lo) + '–' + fmt(hi));
  const kalshiSpec = {
    columns: 6, empty: 'Awaiting trades',
    rowClass: g => (g.side === 'yes' ? 'yes' : g.side === 'no' ? 'no' : ''),
    cells: g => [
      [F.clock(g.second)],
      [g.side === 'yes' ? '▲ YES' : g.side === 'no' ? '▼ NO' : '?', 'side ' + (g.side === 'yes' ? 'up' : g.side === 'no' ? 'down' : '')],
      [priceRange(g.low, g.high, v => F.cents(v))],
      [F.contracts(g.size)],
      [F.usdCompact(g.notional)],
      [String(g.count) + (g.block ? ' B' : '')]
    ]
  };
  const spotSpec = {
    columns: 6, empty: 'Awaiting trades',
    // Seconds whose trades came to under $1 (dust prints) are drawn in the muted colour.
    rowClass: g => (g.side === 'buy' ? 'yes' : g.side === 'sell' ? 'no' : '') + (g.notional < 1 ? ' dust' : ''),
    cells: g => [
      [F.clock(g.second)],
      [g.side === 'buy' ? '▲ Buy' : g.side === 'sell' ? '▼ Sell' : '?', 'side ' + (g.side === 'buy' ? 'up' : g.side === 'sell' ? 'down' : '')],
      [g.size > 0 ? F.num(g.notional / g.size, 2) : '—'],
      [F.num(g.size, g.size >= 1 ? 3 : g.size >= 0.001 ? 5 : 8)],
      [F.usdCompact(g.notional)],
      [String(g.count)]
    ]
  };

  root.KSD.tape = {createTape, kalshiSpec, spotSpec, ROW_H};
})(window);
