/* Layout, controls and rendering. Data arrives only through KSD.adapter. */
(() => {
  'use strict';
  const {format: F, derive: D, adapter: A, charts: CH, candles: CA, tape: TP, scale: S} = window.KSD;
  const finite = F.finite;
  const num = v => (finite(v) ? v : null);
  const $ = id => document.getElementById(id);
  const el = (tag, cls, text) => { const n = document.createElement(tag); if (cls) n.className = cls; if (text !== undefined) n.textContent = text; return n; };
  function text(id, value, cls) {
    const n = typeof id === 'string' ? $(id) : id;
    const v = String(value);
    if (n.textContent !== v) n.textContent = v;
    if (cls !== undefined && n.dataset.cls !== cls) {
      if (n.dataset.cls) for (const c of n.dataset.cls.split(' ')) if (c) n.classList.remove(c);
      for (const c of cls.split(' ')) if (c) n.classList.add(c);
      n.dataset.cls = cls;
    }
  }
  const signClass = v => (finite(v) ? (v > 0 ? 'up' : v < 0 ? 'down' : '') : '');

  /* ---------- preferences (per viewer, optional) ---------- */
  let prefs = {};
  try { prefs = JSON.parse(localStorage.getItem('kalshi-view') || '{}') || {}; } catch (_) { prefs = {}; }
  const state = {
    tab: ['now', 'context', 'flows'].includes(prefs.tab) ? prefs.tab : 'now',
    sub: ['candles', 'horizons', 'venues', 'markets', 'derivatives', 'macro', 'windows'].includes(prefs.sub) ? prefs.sub : 'candles',
    vspan: [300, 900, 1800].includes(Number(prefs.vspan)) ? Number(prefs.vspan) : 900,
    view: ['window', 'recent', '30m'].includes(prefs.view) ? prefs.view : 'recent',
    axis: prefs.axis === 'usd' || prefs.axis === 'price' ? 'price' : 'distance',
    scale: ['fit', 'grid', 'target'].includes(prefs.scale) ? prefs.scale : 'fit',
    gridStep: Number(prefs.gridStep) || 5,
    showMean: prefs.showMean !== false,
    band: ['static', 'realized', 'implied', 'off'].includes(prefs.band) ? prefs.band : 'static',
    bars: [60, 300, 900].includes(Number(prefs.barInterval)) ? Number(prefs.barInterval) : 60,
    span: [3600, 14400, 86400].includes(Number(prefs.contextSpan)) ? Number(prefs.contextSpan) : 3600,
    cscale: ['fit', 'grid', 'target'].includes(prefs.cscale) ? prefs.cscale : 'fit',
    csource: ['brti', 'coinbase', 'kraken'].includes(prefs.csource) ? prefs.csource : 'brti',
    cgridStep: Number(prefs.cgridStep) || 25,
    companionSpace: Boolean(prefs.companionSpace),
    controlsOpen: false
  };
  if (!D.candleChoiceValid(state.bars, state.span)) state.span = 14400;
  function persist() {
    try {
      localStorage.setItem('kalshi-view', JSON.stringify({tab: state.tab, sub: state.sub, view: state.view, axis: state.axis, scale: state.scale, gridStep: state.gridStep,
        showMean: state.showMean, band: state.band, vspan: state.vspan, csource: state.csource, barInterval: state.bars, contextSpan: state.span, cscale: state.cscale, cgridStep: state.cgridStep, companionSpace: state.companionSpace}));
    } catch (_) { /* storage unavailable */ }
  }

  let stripLast = null, feedsShown = false;
  let mode = 'desk', model = null, availability = 'connecting', renderingError = null, lastEndMs = null;
  const colors = CH.colors();
  const live = () => availability === 'live' && model && model.brti.state === 'live';
  const nowSec = () => {
    if (!model) return Date.now() / 1000;
    const since = feed.lastGoodAt === null ? 0 : Math.min(1500, Math.max(0, performance.now() - feed.lastGoodAt));
    return model.nowMs / 1000 + (availability === 'live' ? since / 1000 : 0);
  };

  /* ---------- charts ---------- */
  let main = null, yes = null, candles = null;
  const views = window.KSD.views.create({colors, live, available: () => availability === 'live', state: () => state, model: () => model});
  function mainLegend(idx) {
    const host = $('main-legend'), m = model && model.market;
    const set = (k, v) => { const n = host.querySelector('[data-k="' + k + '"]'); if (n.textContent !== v) n.textContent = v; };
    const hv = main && idx != null ? main.hoverValues(idx) : null;
    const s = model && model.series.brti;
    if (hv && s) {
      set('brti', F.usd(s.price[idx])); set('mean', F.usd(s.mean[idx])); set('time', F.clock(hv.t * 1000));
    } else {
      set('brti', F.usd(live() ? model.brti.value : null));
      set('mean', F.usd(model && model.brti.trailing && model.brti.trailing.value));
      set('time', F.clock(model && model.brti.sourceMs));
    }
    set('target', m && m.strikeState !== 'missing' ? F.usd(m.strike) + (m.strikeState === 'computed' ? ' computed' : '') : model && model.current ? 'pending' : '—');
    host.querySelector('[data-k="mean-wrap"]').hidden = !state.showMean;
  }
  function yesLegend(idx) {
    const host = $('yes-legend');
    const set = (k, v) => { const n = host.querySelector('[data-k="' + k + '"]'); if (n.textContent !== v) n.textContent = v; };
    const hv = yes && idx != null ? yes.hoverValues(idx) : null;
    if (hv) { set('bid', F.cents(hv.bid)); set('ask', F.cents(hv.ask)); set('mid', F.cents(hv.mid)); set('time', F.clock(hv.t * 1000)); return; }
    const q = model && availability === 'live' ? model.quotes : {};
    set('bid', F.cents(q.yesBid)); set('ask', F.cents(q.yesAsk));
    set('mid', F.cents(finite(q.yesBid) && finite(q.yesAsk) ? (q.yesBid + q.yesAsk) / 2 : null));
    set('time', F.clock(q.receivedMs));
  }
  function ensureCharts() {
    if (!window.uPlot) throw new Error('Local chart library unavailable');
    if (!main) main = CH.createMain($('main-chart'), {colors, state: () => state, live, onHover: mainLegend});
    if (!yes) yes = CH.createYes($('yes-chart'), {colors, live, onHover: yesLegend});
  }
  function ensureCandles() {
    if (candles || state.tab !== 'context' || state.sub !== 'candles' || mode === 'strip') return;
    if (!window.LightweightCharts) throw new Error('Local candle library unavailable');
    candles = CA.createCandles($('candle-chart'), {colors, state: () => state, live, source: candleSource, legend: v => text('candle-legend', v)});
  }

  /* The candle source shown: the chosen one when this backend sends it, else Kraken (sent by every version). */
  const CANDLE_TITLE = {brti: 'CF BRTI', coinbase: 'Coinbase BTC-USD', kraken: 'Kraken BTC/USD'};
  function candleSource() {
    const av = model ? model.candleSources : {kraken: true};
    return av && av[state.csource] ? state.csource : 'kraken';
  }
  function syncCandleSource() {
    const av = model ? model.candleSources : {kraken: true}, src = candleSource();
    for (const b of document.querySelectorAll('[data-csource]')) {
      const ok = Boolean(av && av[b.dataset.csource]);
      if (b.disabled === ok) b.disabled = !ok;
      b.title = ok ? '' : 'unavailable';
      b.setAttribute('aria-pressed', String(b.dataset.csource === src));
    }
    text('candle-title', CANDLE_TITLE[src]);
    if (candles && candles.shownSource !== src) { candles.shownSource = src; candles.setSource(state.span); }
  }

  /* ---------- hero ---------- */
  const strikeSymbol = {greater: '>', greater_or_equal: '≥', less: '<', less_or_equal: '≤'};
  /* "No market listed", with the next open during Kalshi's scheduled closure; null while a market is current. */
  const exchangeText = m => D.exchangeText(m, ms => F.clock(ms, false));
  function renderHero(m) {
    const mk = m.market, b = m.brti, q = m.quotes;
    const d = m.current && live() ? b.distance : null;
    text('distance', finite(d) ? F.signedUsd(d) : '—', signClass(d));
    text('distance-bps', finite(d) ? F.bp(b.distanceBps, 1) : m.current && mk.strikeState === 'missing' ? 'target pending' : '—');
    text('distance-side', finite(d) ? (d > 0 ? '▲ above' : d < 0 ? '▼ below' : 'at target') : '', signClass(d));
    const expired = !mk || mk.selection === 'expired' || !m.current;
    text('remaining', mk && finite(mk.remainingMs) ? F.countdown(mk.remainingMs) : '—');
    text('interval', mk ? F.clock(mk.openMs, false) + '–' + F.clock(mk.closeMs, false) + (expired ? ' · closed' : '') : '—');
    $('progress').style.width = (mk && finite(mk.elapsed) ? Math.max(0, Math.min(1, mk.elapsed)) * 100 : 0) + '%';
    text('brti', F.usd(live() ? b.value : null));
    const st = mk ? mk.strikeState : 'missing';
    text('strike', st === 'missing' ? '—' : F.usd(mk.strike));
    text('strike-type', mk && st !== 'missing' ? (strikeSymbol[mk.strikeType] || '') : '');
    text('strike-state', st === 'computed' ? 'computed' : st === 'missing' && m.current ? 'pending' : '');
    for (const [id, key] of [['yes-bid', 'yesBid'], ['yes-ask', 'yesAsk'], ['no-bid', 'noBid'], ['no-ask', 'noAsk']]) {
      text(id, F.cents(q[key]));
      text(id + '-size', finite(q[key + 'Size']) ? F.contracts(q[key + 'Size']) + ' ct' : '—');
    }
    text('spread', F.cents(q.spread));
    // With no market current (the weekly pause, an outage) the exchange state, not a book state.
    text('book-state', exchangeText(m) || (!q.valid ? 'book resyncing' : finite(q.yesBid) && finite(q.yesAsk) ? 'mid ' + F.cents((q.yesBid + q.yesAsk) / 2) : '—'));
    renderTypical(m);
    text('market-title', mk && mk.title ? mk.title : 'BTC · 15 minute');
    text('ticker', mk ? mk.ticker : '—');
    $('kalshi').disabled = !(m.tradable && availability === 'live');
  }

  /* The distance in standard deviations of the move over the time left, from three sds of the 15-minute move
   * (time of day, realized, implied), each printed as the 1 sd move for the time left; in the final minute,
   * the running mean of the one-second ticks against the target in the same place. */
  const times = v => (finite(v) ? F.signed(v, Math.abs(v) >= 10 ? 1 : 2) + '×' : '—');
  function inFinalMinute(m) {
    const mk = m.market, fm = m.brti.settlement;
    return Boolean(m.current && mk && fm && fm.end_ms_exclusive === mk.closeMs && finite(fm.mean) && fm.count > 0 && m.nowMs < mk.closeMs && mk.strikeState !== 'missing');
  }
  function renderTypical(m) {
    const t = m.typical || {}, ok = live() && m.current;
    const host = $('hero-distance'), final = ok && inFinalMinute(m);
    if (host.classList.contains('final') !== final) { host.classList.toggle('final', final); scheduleQa('final-minute'); }
    // Each sd of the 15-minute move scaled to the time left: sd × √(time left ÷ 900 s); distance ÷ that = the multiplier.
    const tf = ok && finite(t.timeFactor) && t.timeFactor > 0 ? t.timeFactor : null;
    const left = bp => (finite(bp) && tf !== null ? F.num(bp * tf, 1) + ' bp' + (finite(t.usdPerBp) ? ' · ' + F.usdCompact(bp * tf * t.usdPerBp) : '') : '—');
    text('typ-static', times(ok ? t.normStatic : null), signClass(ok ? t.normStatic : null));
    text('typ-rv', times(ok ? t.normRv15 : null), signClass(ok ? t.normRv15 : null));
    text('typ-iv', times(ok ? t.normImplied : null), signClass(ok ? t.normImplied : null));
    text('typ-basis', t.sdBlock ? t.sdBlock.replace('-', '–') + ' UTC · ' + (t.sdDayType || '') : '');
    text('typ-left', tf !== null && finite(t.secondsLeft) ? '1 sd in ' + F.countdown(t.secondsLeft * 1000).replace(/^0(?=\d:)/, '') + ' left' : '1 sd in the time left');
    text('typ-static-bp', left(t.sdBp));
    text('typ-rv-bp', left(t.rv15Bp));
    text('typ-iv-bp', left(t.impliedBp));
    if (!final) return;
    const mk = m.market, fm = m.brti.settlement, diff = fm.mean - mk.strike;
    text('fm-diff', F.signedUsd(diff), signClass(diff));
    text('fm-sub', 'mean ' + F.usd(fm.mean) + ' · ' + fm.count + ' / 60 s');
    const tie = D.tieMean(mk.strike, fm.mean, fm.count);
    text('fm-tie', finite(tie) ? 'last ' + (60 - fm.count) + ' s mean for a tie ' + F.usd(tie) : '60 / 60 s');
  }

  /* ---------- Now side column ---------- */
  function tile(label, value, cls, sub) {
    const t = el('div', 'tile');
    t.append(el('span', 'label', label));
    const v = el('strong'); text(v, value, cls || ''); t.append(v);
    if (sub !== undefined) t.append(el('small', '', sub));
    return t;
  }
  function tiles(id, list) {
    const host = $(id);
    list.forEach((spec, i) => {
      let n = host.children[i];
      if (!n) { n = tile(spec[0], spec[1], spec[2], spec[3]); host.append(n); return; }
      text(n.children[0], spec[0]);
      text(n.children[1], spec[1], spec[2] || '');
      if (spec[3] !== undefined) { if (!n.children[2]) n.append(el('small')); text(n.children[2], spec[3]); }
      else if (n.children[2]) n.children[2].remove();
    });
    while (host.children.length > list.length) host.lastChild.remove();
  }
  /* A labelled two-sided bar: a | (eq) | b, with the numbers written on and under it. */
  /* Built once per host and updated in place (it runs on every poll). */
  function split(host, spec) {
    if (!host.firstChild) {
      const bar = el('div', 'split');
      bar.append(el('i', 'a'), el('i', 'eq'), el('i', 'b'));
      const labels = el('div', 'split-labels');
      const left = el('span', 'up'); left.append(document.createTextNode(''), el('b'));
      const right = el('span', 'down'); right.append(document.createTextNode(''), el('b'));
      labels.append(left, el('span', 'target-c'), right);
      host.append(bar, labels, el('div', 'split-meta'));
    }
    const [bar, labels, meta] = host.children, [a, e, b] = bar.children;
    const total = (spec.a || 0) + (spec.b || 0) + (spec.eq || 0);
    const pa = total > 0 ? spec.a / total * 100 : 0, pb = total > 0 ? spec.b / total * 100 : 0, pe = total > 0 ? (spec.eq || 0) / total * 100 : 0;
    a.hidden = !(pa > 0); text(a, pa >= 12 ? Math.round(pa) + '%' : ''); a.style.width = pa + '%';
    e.hidden = !(total > 0 && spec.eq); e.style.width = Math.max(pe, 0.6) + '%';
    b.hidden = !(pb > 0); text(b, pb >= 12 ? Math.round(pb) + '%' : ''); b.style.width = pb + '%';
    const [left, mid, right] = labels.children;
    if (left.firstChild.data !== spec.aLabel + ' ') left.firstChild.data = spec.aLabel + ' ';
    text(left.lastChild, spec.aText);
    mid.hidden = !spec.eqText; text(mid, spec.eqText || '');
    if (right.firstChild.data !== spec.bLabel + ' ') right.firstChild.data = spec.bLabel + ' ';
    text(right.lastChild, spec.bText);
    const list = spec.meta || [];
    while (meta.children.length < list.length) { const sp = el('span'); sp.append(document.createTextNode(''), el('b')); meta.append(sp); }
    while (meta.children.length > list.length) meta.lastChild.remove();
    list.forEach(([k, v], i) => { const sp = meta.children[i]; if (sp.firstChild.data !== k + ' ') sp.firstChild.data = k + ' '; text(sp.lastChild, v); });
    meta.hidden = !list.length;
  }
  /* One-second BRTI samples against the target: the last 60 outside the final minute, the settlement samples
   * inside it (CONTRACT.md round 5, target_path.basis). */
  function renderPath(m) {
    const p = m.brti.path, host = $('path'), final = p && p.basis === 'final_minute';
    text('path-title', final ? 'Final minute vs target · settlement samples' : 'Last 60 s vs target · CF BRTI');
    $('path-title').classList.toggle('final', Boolean(final));
    if (live() && p && finite(p.above_count) && p.count > 0) {
      const pct = n => Math.round(n / p.count * 100) + '%';
      split(host, {a: p.above_count, eq: p.at_target_count, b: p.below_count, aLabel: '▲ Above', aText: p.above_count + ' · ' + pct(p.above_count), bLabel: '▼ Below', bText: p.below_count + ' · ' + pct(p.below_count),
        eqText: p.at_target_count ? 'At ' + p.at_target_count : '', meta: [['Samples', p.count + ' / 60'], ['Crossings', String(p.crossings)], ['Last cross', F.clock(p.last_cross_ms)]]});
    } else {
      split(host, {a: 0, b: 0, aLabel: '▲ Above', aText: '—', bLabel: '▼ Below', bText: '—',
        meta: [['Samples', (p ? p.count : 0) + ' / 60'], ['Target', m.market && m.market.strikeState !== 'missing' ? F.usd(m.market.strike) : m.current ? 'pending' : '—']]});
    }
  }
  function renderMoves(m) {
    const b = m.brti, ok = live();
    tiles('moves', [
      ['Δ 10 s', F.signedUsd(ok ? b.delta10 : null), signClass(ok ? b.delta10 : null)],
      ['Δ 30 s', F.signedUsd(ok ? b.delta30 : null), signClass(ok ? b.delta30 : null)],
      ['Δ 60 s', F.signedUsd(ok ? b.delta60 : null), signClass(ok ? b.delta60 : null)],
      ['60 s range', F.usd(ok && b.range60 ? b.range60.range : null), '']
    ]);
    $('moves').lastChild.title = ok && b.range60 ? 'Low ' + F.usd(b.range60.low) + ' · high ' + F.usd(b.range60.high) : '';
  }
  function renderRanges(m) {
    const host = $('ranges'), ok = live();
    const rows = m.brti.horizons || [];
    rows.forEach((h, i) => {
      let row = host.children[i];
      if (!row) {
        row = el('div', 'rail-row');
        row.append(el('span', 'label'), el('span', 'rail-end'), el('div', 'rail'), el('span', 'rail-end'), el('div', 'rail-meta'));
        host.append(row);
      }
      const [lab, lo, rail, hi, meta] = row.children;
      text(lab, h.seconds >= 60 ? h.seconds / 60 + 'm' : h.seconds + 's');
      const valid = ok && h.complete && finite(h.low) && finite(h.high);
      text(lo, valid ? F.num(h.low, 2) : 'low —');
      text(hi, valid ? F.num(h.high, 2) : 'high —');
      // Markers and labels are created once per row and moved in place.
      if (!rail.firstChild) {
        const now = el('i', 'now'); now.title = 'BRTI now';
        const t = el('i', 'tgt'); t.title = 'Target';
        const edge = el('span', 'tgt-edge');
        rail.append(now, t, edge);
        for (const k of ['Change', 'Range', 'Travel']) { const sp = el('span', '', k + ' '); sp.append(el('b')); meta.append(sp); }
      }
      const [nowM, tgtM, edgeM] = rail.children;
      nowM.hidden = !(valid && finite(h.range_position));
      if (!nowM.hidden) nowM.style.left = (Math.max(0, Math.min(1, h.range_position)) * 100) + '%';
      const tp = valid && finite(h.target_position) ? h.target_position : null;
      tgtM.hidden = !(tp !== null && tp >= 0 && tp <= 1);
      if (!tgtM.hidden) tgtM.style.left = (tp * 100) + '%';
      edgeM.hidden = !(tp !== null && (tp < 0 || tp > 1));
      if (!edgeM.hidden) {
        text(edgeM, tp < 0 ? '◀◆' : '◆▶');
        edgeM.title = tp < 0 ? 'Target below the range' : 'Target above the range';
        edgeM.style.left = tp < 0 ? '-4px' : ''; edgeM.style.right = tp < 0 ? '' : '-4px';
      }
      [[valid ? F.signedUsd(h.change_usd) : '—', valid ? signClass(h.change_usd) : ''], [valid ? F.usd(h.range_usd) : '—', ''], [valid ? F.usd(h.travel_usd) : '—', '']]
        .forEach(([v, c], k) => text(meta.children[k].lastChild, v, c));
    });
    while (host.children.length > rows.length) host.lastChild.remove();
  }
  /* ---------- BRTI constituents on Now: mid − BRTI per venue, a 5-minute line each on one shared scale ---------- */
  const VENUE_COLOR = id => colors.venue[Math.max(0, A.VENUES.indexOf(id))] || colors.fg2;
  const SPARK_S = 300;
  /* Rows built once and updated in place. spec: [id, label, color, dashed] */
  function keyedRows(host, specs, make) {
    if (host.dataset.keys !== specs.map(x => x[0]).join(',')) {
      host.replaceChildren(...specs.map(make));
      host.dataset.keys = specs.map(x => x[0]).join(',');
    }
    return [...host.children];
  }
  let consSparkKey = '';
  function renderConstituents(m) {
    const ok = availability === 'live', k = m.sections.constituents, venues = m.venues;
    const bpText = v => (finite(v) ? F.signed(v, Math.abs(v) >= 10 ? 1 : 2) + ' bp' : '—');
    const head = [
      ['Max − min', ok && k ? bpText(k.mid_range_bp).replace('+', '') : '—', '', ok && k ? F.usd(k.mid_range_usd) : undefined],
      ['Median − BRTI', ok && k ? bpText(k.median_minus_brti_bp) : '—', signClass(ok && k ? k.median_minus_brti_bp : null), ok && k ? F.signedUsd(k.median_minus_brti_usd) : undefined],
      ['In median', ok && k ? k.median_count + ' / 7' : '—', '']
    ];
    tiles('cons-head', head);
    const b = m.sections.binance, prem = b && finite(b.coinbase_premium_bp) ? b.coinbase_premium_bp : null;
    const bin = b && finite(b.spot_mid_usd) && live() && finite(m.brti.value) ? (b.spot_mid_usd - m.brti.value) / m.brti.value * 10000 : null;
    const specs = venues.map(v => [v.id, v.label, VENUE_COLOR(v.id), false]).concat(b ? [['binance', 'Binance USD', colors.venue[7], true], ['premium', 'Coinbase premium', colors.fg2, false]] : []);
    const rows = keyedRows($('cons-rows'), specs, ([id, label, color, dashed]) => {
      const r = el('div', 'cons-row');
      const sw = el('i', 'sw' + (dashed ? ' dashed' : '')); sw.style.borderColor = color;
      r.append(sw, el('span', 'name', label), el('canvas', 'spark'), el('b'), el('span', 'usd'));
      return r;
    });
    venues.forEach((v, i) => {
      const r = rows[i], vok = ok && v.state === 'live' && finite(v.diffBp);
      r.classList.toggle('out', ok && !v.inMedian);
      r.title = v.label + (v.inMedian ? '' : ' · not in the median') + (finite(v.fromMedianPct) ? ' · from median ' + F.signed(v.fromMedianPct * 100, 2) + ' bp' : '');
      text(r.children[3], vok ? bpText(v.diffBp) : (ok ? v.state : '—'), vok ? signClass(v.diffBp) : '');
      text(r.children[4], vok ? F.signedUsd(v.diff) : '');
    });
    if (b) {
      const rb = rows[venues.length], rp = rows[venues.length + 1];
      const binUsd = ok && finite(b.spot_mid_usd) && live() && finite(m.brti.value) ? b.spot_mid_usd - m.brti.value : null;
      text(rb.children[3], ok && finite(bin) ? bpText(bin) : '—', signClass(ok ? bin : null));
      text(rb.children[4], F.signedUsd(binUsd));
      rb.title = 'Binance BTCUSDT × USDT/USD − BRTI' + (ok && finite(b.spot_mid_usd) ? ' · ' + F.usd(b.spot_mid_usd) : '');
      text(rp.children[3], ok && finite(prem) ? bpText(prem) : '—', signClass(ok ? prem : null));
      text(rp.children[4], '');
      rp.title = 'Coinbase mid − Binance BTCUSDT × USDT/USD, bp';
    }
    // Lines: redrawn when the one-second series advance.
    const d = m.deviations(), end = d.t.length ? d.t[d.t.length - 1] : m.nowMs / 1000, x0 = end - SPARK_S;
    const key = ok + ':' + d.key + ':' + rows.length + ':' + mode;
    if (key === consSparkKey) return;
    consSparkKey = key;
    let lim = 0.5;
    const grow = (t, ys) => { for (let i = S.lowerBound(t, x0); i < t.length; i++) if (finite(ys[i])) lim = Math.max(lim, Math.abs(ys[i])); };
    for (const v of venues) if (d.byVenue[v.id]) grow(d.t, d.byVenue[v.id]);
    if (b) grow(d.premium.t, d.premium.binance);
    venues.forEach((v, i) => CH.drawSpark(rows[i].children[2], d.t, ok ? d.byVenue[v.id] || [] : [], x0, end, -lim, lim, VENUE_COLOR(v.id), colors, false));
    if (b) {
      CH.drawSpark(rows[venues.length].children[2], d.premium.t, ok ? d.premium.binance : [], x0, end, -lim, lim, colors.venue[7], colors, true);
      let pl = 0.5;
      for (let i = S.lowerBound(d.premium.t, x0); i < d.premium.t.length; i++) if (finite(d.premium.bp[i])) pl = Math.max(pl, Math.abs(d.premium.bp[i]));
      CH.drawSpark(rows[venues.length + 1].children[2], d.premium.t, ok ? d.premium.bp : [], x0, end, -pl, pl, colors.fg2, colors, false);
    }
    $('cons-rows').dataset.scale = F.num(lim, 1);
    text('cons-title', 'Constituents · mid − BRTI · lines 5m ±' + F.num(lim, 1) + ' bp');
  }

  /* ---------- Other Kalshi coins at the same close ---------- */
  function renderCoins(m) {
    const ok = availability === 'live', k = m.sections.kalshi_coins, lv = m.sections.kalshi_coins_live;
    const coins = k && Array.isArray(k.coins) ? k.coins : [];
    const c = lv && lv.coins ? lv.coins : {};
    const at = (col, i) => (c[col] ? c[col][i] : null);
    const host = $('coins-head');
    if (!host.firstChild) host.append(el('strong', 'coins-count'), el('span', 'coins-of'), el('span', 'coins-btc'));
    const known = ok && lv && lv.known_count > 0 ? lv.known_count : null, above = known !== null ? lv.above_count : null;
    text(host.children[0], finite(above) ? String(above) : '—', finite(above) && finite(known) && known > 0 ? (above * 2 > known ? 'up' : above * 2 < known ? 'down' : '') : '');
    text(host.children[1], finite(known) ? ' of ' + known + ' above strike' : ' above strike');
    // BTC as in the hero: the newest BRTI point against the bound market's target.
    const btc = ok && live() && m.current ? m.brti.distanceBps : null;
    text(host.children[2], 'BTC ' + (finite(btc) ? (btc > 0 ? '▲ ' : btc < 0 ? '▼ ' : '') + F.signed(btc, 1) + ' bp' : '—'), signClass(btc));
    const cards = keyedRows($('coin-cards'), coins.map(x => [x.coin]), ([coin]) => {
      const card = el('div', 'coin-card');
      const top = el('div', 'ctop');
      top.append(el('span', 'coin', coin), el('i'), el('b'));
      card.append(top, el('span', 'mid'));
      return card;
    });
    coins.forEach((x, i) => {
      const card = cards[i], dist = ok ? num(at('distance_bp', i)) : null, mid = ok ? num(at('yes_mid', i)) : null, side = ok ? at('side', i) : null;
      const [cn, cg, cv] = card.children[0].children;
      text(cn, x.coin);
      text(cg, side === 'above' ? '▲' : side === 'below' ? '▼' : side === 'at' ? '=' : '', side === 'above' ? 'up' : side === 'below' ? 'down' : '');
      // No market for this coin at this close: "none" on the wider second line instead of a cut-off value.
      text(cv, finite(dist) ? F.signed(dist, Math.abs(dist) >= 10 ? 0 : 1) : x.ticker ? '—' : '', signClass(dist));
      text(card.children[1], !x.ticker ? 'none' : finite(mid) ? F.cents(mid) + '¢' : finite(ok ? at('yes_bid', i) : null) || finite(ok ? at('yes_ask', i) : null) ? F.cents(at('yes_bid', i)) + '/' + F.cents(at('yes_ask', i)) + '¢' : '—');
      card.title = x.coin + (x.ticker ? ' · ' + x.ticker + ' · strike ' + F.num(x.strike, x.strike_decimals ?? 2) + ' · index ' + F.num(at('index_value', i), x.strike_decimals ?? 2) : ' · no market listed for this window');
      card.className = 'coin-card' + (side === 'above' ? ' above' : side === 'below' ? ' below' : '');
    });
  }

  /* ---------- BTC ladder rungs nearest BRTI ---------- */
  const {rungLevel, rungText, hms} = window.KSD.views;
  function ladderRows(m, series) {
    const L = m.sections.kalshi_ladder, Q = m.sections.kalshi_ladder_quotes;
    const i = L && Array.isArray(L.ladders) ? L.ladders.findIndex(x => x.series === series) : -1;
    if (i < 0) return null;
    const lad = L.ladders[i], q = Q && Q.ladders ? Q.ladders.find(x => x.series === series) : null;
    return {lad, rows: (lad.rungs || []).map((r, j) => ({r, level: rungLevel(r), bid: q ? num(q.yes_bid[j]) : null, ask: q ? num(q.yes_ask[j]) : null, mid: q ? num(q.yes_mid[j]) : null}))};
  }
  function closeText(lad) {
    if (!lad || !finite(lad.close_ms)) return '';
    return lad.same_close_as_window ? 'closes with this window' : 'closes ' + F.clock(lad.close_ms, false);
  }
  function renderLadderNow(m) {
    const ok = availability === 'live', x = ladderRows(m, 'KXBTCD');
    text('ladder-title', 'BTC above/below ladder' + (x && x.lad.event_ticker ? ' · ' + closeText(x.lad) : ''));
    $('ladder-title').classList.toggle('flag', Boolean(x && x.lad.same_close_as_window));
    const brti = live() ? m.brti.value : null;
    let rows = x ? x.rows : [];
    if (rows.length && finite(brti)) {
      let best = 0;
      rows.forEach((r, j) => { if (finite(r.level) && Math.abs(r.level - brti) < Math.abs(rows[best].level - brti)) best = j; });
      rows = rows.slice(Math.max(0, best - 2), best + 3);
    } else rows = rows.slice(4, 9);
    const host = $('ladder-now');
    const list = keyedRows(host, [['h']].concat(rows.map((_, j) => ['r' + j])), ([id]) => {
      const r = el('div', id === 'h' ? 'rung head' : 'rung');
      r.append(el('span'), el('span'), el('span'), el('span'));
      return r;
    });
    const h = list[0];
    text(h.children[0], 'Strike'); text(h.children[1], 'YES bid'); text(h.children[2], 'YES ask'); text(h.children[3], 'BRTI − strike');
    for (let j = 0; j < 5; j++) {
      const row = list[j + 1];
      if (!row) continue;
      const r = rows[j];
      if (!r) { for (const c of row.children) text(c, ''); continue; }
      const gap = finite(brti) && finite(r.level) ? brti - r.level : null;
      text(row.children[0], rungText(r.r));
      text(row.children[1], ok ? F.cents(r.bid) : '—', 'up');
      text(row.children[2], ok ? F.cents(r.ask) : '—', 'down');
      text(row.children[3], ok && finite(gap) ? F.signedUsd(gap, 0) : '—', ok ? signClass(gap) : '');
      row.title = r.r.ticker;
    }
    if (!x || !x.lad.event_ticker) { text(h.children[0], x ? 'No listing' : '—'); }
  }

  /* ---------- Outside BTC: Hyperliquid perpetuals, FX, NYSE, next release ---------- */
  function renderOutside(m) {
    const ok = availability === 'live', mac = m.sections.macro, cal = m.calendar, cd = m.countdown;
    const hl = coin => (mac && Array.isArray(mac.hyperliquid) ? mac.hyperliquid.find(x => x.coin === coin) : null);
    const fx = pair => (mac && Array.isArray(mac.fx) ? mac.fx.find(x => x.pair === pair) : null);
    const pct = r => (ok && r && r.state === 'live' && finite(r.change_15m_pct) ? r.change_15m_pct : null);
    const sp = pct(hl('xyz:SP500')), nq = pct(hl('xyz:XYZ100')), au = pct(hl('xyz:GOLD'));
    const eu = fx('EUR/USD'), eub = ok && eu && finite(eu.change_15m_bp) ? eu.change_15m_bp : null;
    const nyse = cal && cal.nyse ? cal.nyse : null;
    const nyseText = {pre_market: 'Pre-market', regular: 'Open', after_hours: 'After hours', closed: 'Closed', holiday: 'Holiday'};
    const toOpen = cd && finite(cd.nyse_to_open_s) ? cd.nyse_to_open_s : null, toClose = cd && finite(cd.nyse_to_close_s) ? cd.nyse_to_close_s : null;
    const nyseSub = nyse ? (nyse.state === 'regular' ? 'closes in ' + hms(toClose) : 'opens in ' + hms(toOpen)) : undefined;
    const next = cal && cal.next_releases && cal.next_releases[0], nextS = cd && cd.next_releases_s ? cd.next_releases_s[0] : null;
    const inWin = cal && cal.window_contains_release;
    tiles('outside', [
      ['S&P 500 15m', F.pct(sp, 2), signClass(sp), 'Hyperliquid perp'],
      ['Nasdaq-100 15m', F.pct(nq, 2), signClass(nq), 'Hyperliquid perp'],
      ['Gold 15m', F.pct(au, 2), signClass(au), 'Hyperliquid perp'],
      ['EUR/USD 15m', F.bp(eub, 1), signClass(eub), 'Kraken'],
      ['NYSE', nyse ? nyseText[nyse.state] || nyse.state : '—', '', nyseSub],
      [inWin ? 'Release in window' : 'Next release', next ? CH.releaseName(next) : '—', (inWin ? 'event-c' : '') + (next && CH.releaseName(next).length > 16 ? ' long' : ''), next ? F.clock(next.time_ms, false) + ' · ' + hms(nextS) : undefined]
    ]);
  }
  /* Values computed here (from the saved one-second ticks or the bound strike) rather than posted by Kalshi are
   * named in the panel title, which has room at every width. */
  function renderPrevious(m) {
    const p = m.previous;
    tiles('previous', [
      ['Window', p ? F.clock(p.window[0], false) + '–' + F.clock(p.window[1], false) : '—', ''],
      ['Result', p && p.result ? p.result.toUpperCase() : '—', p && p.result === 'yes' ? 'up' : p && p.result === 'no' ? 'down' : '', p && p.status ? p.status : undefined],
      ['Settled at', F.usd(p ? p.settled : null), ''],
      ['Target', F.usd(p ? p.target : null), 'target-c']
    ]);
    const parts = p ? [p.resultComputed ? 'result' : null, p.settledComputed ? 'settlement' : null, p.targetComputed ? 'target' : null].filter(Boolean) : [];
    text('previous-tag', parts.length ? parts.join(', ') + ' computed' : '');
  }

  /* ---------- Flows ---------- */
  let bookShown = '';
  function renderBook(m) {
    // The book section's version changes exactly when the book changes.
    const ex = exchangeText(m);
    const key = availability + ':' + (m.versions.book ?? '') + ':' + (m.versions.quotes ?? '') + ':' + ex;
    if (key === bookShown) return;
    bookShown = key;
    const book = m.book;
    const asks = book.asks.slice(0, 12), bids = book.bids.slice(0, 12);
    const maxCum = Math.max(1e-9, ...asks.map(l => l.cumulative_quantity), ...bids.map(l => l.cumulative_quantity));
    // Rows are kept and rewritten in place; the book changes many times a second.
    const fill = (host, levels, side) => {
      const ok = levels.length && availability === 'live';
      const want = ok ? levels.length : 1;
      if (host.dataset.mode !== (ok ? 'rows' : 'empty')) { host.replaceChildren(); host.dataset.mode = ok ? 'rows' : 'empty'; }
      if (!ok) {
        if (!host.firstChild) host.append(el('div', 'empty-row'));
        text(host.firstChild, availability !== 'live' ? 'Unavailable' : ex || (book.synced ? 'No resting ' + side : 'Book resyncing'));
        return;
      }
      while (host.children.length < want) { const r = el('div', 'book-row'); r.append(el('i', 'depth'), el('span', 'px'), el('span'), el('span')); host.append(r); }
      while (host.children.length > want) host.lastChild.remove();
      levels.forEach((l, i) => {
        const r = host.children[i];
        r.firstChild.style.width = (l.cumulative_quantity / maxCum * 100) + '%';
        text(r.children[1], F.cents(l.price_cents)); text(r.children[2], F.contracts(l.quantity)); text(r.children[3], F.contracts(l.cumulative_quantity));
      });
    };
    fill($('asks'), [...asks].reverse(), 'asks');
    fill($('bids'), bids, 'bids');
    const q = m.quotes, sp = $('book-spread');
    sp.replaceChildren();
    if (availability === 'live' && finite(q.spread)) {
      sp.append(document.createTextNode('Spread '), el('b', '', F.cents(q.spread) + '¢'), document.createTextNode('   ·   bid '), el('b', 'up', F.cents(q.yesBid)),
        document.createTextNode('  ask '), el('b', 'down', F.cents(q.yesAsk)));
    } else sp.textContent = 'Spread —';
  }
  let kalshiTape = null, spotTape = null, totalsShown = '';
  function totalsLine(host, parts) {
    while (host.children.length < parts.length) { const sp = el('span'); sp.append(document.createTextNode(''), el('b')); host.append(sp); }
    while (host.children.length > parts.length) host.lastChild.remove();
    parts.forEach(([k, v, c], i) => { const sp = host.children[i]; if (sp.firstChild.data !== k + ' ') sp.firstChild.data = k + ' '; text(sp.lastChild, v, c || ''); });
  }
  function renderTapes(m) {
    if (!kalshiTape) kalshiTape = TP.createTape($('tape'), TP.kalshiSpec);
    if (!spotTape) spotTape = TP.createTape($('cb-tape'), TP.spotSpec);
    const live = availability === 'live', k = m.tape.kalshi, c = m.tape.coinbase;
    kalshiTape.update(live ? {rev: k.rev, rows: k.rows, from: k.from, to: k.to, key: k.ticker} : null);
    spotTape.update(live ? {rev: c.rev, rows: c.rows, from: c.from, to: c.to, key: c.windowStart} : null);
    const key = live + ':' + k.rev + ':' + c.rev;
    if (key === totalsShown) return;
    totalsShown = key;
    const t = k.totals, ok = live && t.trades > 0;
    totalsLine($('tape-totals'), [['Trades', ok ? F.num(t.trades, 0) : '—'], ['Contracts', ok ? F.contracts(t.contracts) : '—'], ['Paid', ok ? F.usdCompact(t.notional) : '—'],
      ['YES taker', ok ? F.contracts(t.yes) : '—', 'up'], ['NO taker', ok ? F.contracts(t.no) : '—', 'down']]);
    const s = c.totals, sok = live && s.trades > 0;
    totalsLine($('cb-tape-totals'), [['Trades', sok ? F.num(s.trades, 0) : '—'], ['BTC', sok ? F.num(s.size, 2) : '—'], ['Notional', sok ? F.usdCompact(s.notional) : '—'],
      ['Buy', sok ? F.num(s.buy, 2) : '—', 'up'], ['Sell', sok ? F.num(s.sell, 2) : '—', 'down']]);
  }
  function flowSplit(host, sf, ok) {
    split(host, ok && sf && (sf.gross_btc || 0) > 0 ? {a: sf.buy_btc, b: sf.sell_btc, aLabel: '▲ Buy', aText: F.num(sf.buy_btc, 3) + ' BTC', bLabel: '▼ Sell', bText: F.num(sf.sell_btc, 3) + ' BTC',
      meta: [['Trades', String(sf.trade_count)], ['VWAP', F.usd(sf.vwap)], ['Coverage', F.num(sf.observed_seconds, 1) + ' / ' + sf.window_seconds + ' s']]}
      : {a: 0, b: 0, aLabel: '▲ Buy', aText: '—', bLabel: '▼ Sell', bText: '—', meta: [['Coverage', ok && sf && finite(sf.observed_seconds) ? F.num(sf.observed_seconds, 1) + ' / ' + (sf.window_seconds || 30) + ' s' : '—']]});
  }
  /* Coinbase BTC volume: the current window against the four before it, as BTC per minute over the part of
   * each window that was observed (the backend's observed_ms: the milliseconds the trade stream was connected,
   * saved per minute, so a restart keeps them). A rate needs 30 s observed. */
  function windowRate(w) {
    const minutes = finite(w.observed_ms) ? w.observed_ms / 60000 : null;
    return {minutes, rate: minutes !== null && minutes >= 0.5 ? w.total_btc / minutes : null};
  }
  function renderWindows(m) {
    const host = $('cb-windows'), ok = availability === 'live', list = ok ? m.coinbase.windows || [] : [];
    const rows = list.map(w => ({w, ...windowRate(w)}));
    const max = Math.max(1e-9, ...rows.map(r => r.rate || 0));
    // Rows kept and rewritten in place.
    if (host.dataset.mode !== (rows.length ? 'rows' : 'empty')) { host.replaceChildren(); host.dataset.mode = rows.length ? 'rows' : 'empty'; }
    if (!rows.length) {
      if (!host.firstChild) host.append(el('div', 'empty-row'));
      text(host.firstChild, ok ? 'Awaiting trades' : 'Unavailable');
      return;
    }
    while (host.children.length < rows.length) {
      const r = el('div', 'win-row'), bar = el('div', 'win-bar'), rate = el('span', 'win-rate');
      bar.append(el('i')); rate.append(el('b'), document.createTextNode(' BTC/min'));
      r.append(el('span', 'win-name'), bar, rate, el('span', 'win-meta'));
      host.append(r);
    }
    while (host.children.length > rows.length) host.lastChild.remove();
    rows.forEach(({w, minutes, rate}, i) => {
      const r = host.children[i], cls = 'win-row' + (w.complete ? '' : ' partial') + (w.in_progress ? ' now' : '');
      if (r.className !== cls) r.className = cls;
      text(r.children[0], F.clock(w.start_ms, false) + '–' + F.clock(w.end_ms, false));
      r.children[1].firstChild.style.width = (rate === null ? 0 : rate / max * 100) + '%';
      text(r.children[2].firstChild, rate === null ? '—' : F.num(rate, rate >= 10 ? 1 : 2));
      // A window says what was measured: the seconds the stream saw, and trade-id gaps when any were noticed.
      const seen = minutes === null || minutes <= 0 ? '' : D.windowSeen(w);
      text(r.children[3], minutes === 0 ? 'not received' : F.num(w.total_btc, 2) + ' BTC · ' + F.num(w.trade_count, 0) + ' trades' +
        (seen ? ' · ' + seen : w.in_progress ? ' · ' + F.countdown(m.nowMs - w.start_ms) + ' in' : ''));
    });
  }
  function renderFlows(m) {
    renderBook(m);
    renderTapes(m);
    const f = m.flow, ok = availability === 'live';
    split($('kalshi-flow'), ok && (f.gross_quantity || 0) > 0 ? {a: f.yes_quantity, b: f.no_quantity, aLabel: '▲ YES taker', aText: F.contracts(f.yes_quantity) + ' ct', bLabel: '▼ NO taker', bText: F.contracts(f.no_quantity) + ' ct',
      meta: [['YES prints', String(f.yes_count)], ['NO prints', String(f.no_count)], ['Coverage', F.num(f.observed_seconds, 1) + ' / ' + f.window_seconds + ' s']]}
      : {a: 0, b: 0, aLabel: '▲ YES taker', aText: '—', bLabel: '▼ NO taker', bText: '—', meta: [['Coverage', ok ? F.num(f.observed_seconds, 1) + ' / ' + f.window_seconds + ' s' : '—']]});
    const mi = m.micro;
    tiles('resting', [
      ['Touch bid', ok ? F.contracts(mi.top_bid_quantity) : '—', 'up', 'ct'],
      ['Touch ask', ok ? F.contracts(mi.top_ask_quantity) : '—', 'down', 'ct'],
      ['Touch imbalance', ok ? F.ratioPct(mi.top_imbalance) : '—', signClass(ok ? mi.top_imbalance : null)],
      ['Within ' + (mi.band_cents || 2) + '¢ bid', ok ? F.contracts(mi.band_bid_quantity) : '—', 'up', 'ct'],
      ['Within ' + (mi.band_cents || 2) + '¢ ask', ok ? F.contracts(mi.band_ask_quantity) : '—', 'down', 'ct'],
      [(mi.band_cents || 2) + '¢ imbalance', ok ? F.ratioPct(mi.band_imbalance) : '—', signClass(ok ? mi.band_imbalance : null)]
    ]);
    flowSplit($('coinbase-flow'), m.coinbase.view && m.coinbase.view.flow, ok);
    renderWindows(m);
    flowSplit($('kraken-flow'), m.context.spotFlow, ok);
    const dv = m.context.derivative || {}, dok = ok && dv.state === 'live';
    tiles('deribit', [
      ['Mark', F.usd(dok ? dv.mark_price : null), ''],
      ['Index', F.usd(dok ? dv.index_price : null), ''],
      ['Basis', F.bp(dok ? dv.basis_bps : null, 2), signClass(dok ? dv.basis_bps : null)],
      ['Funding · 8h', F.fundingBp(dok ? dv.funding_8h_pct : null), signClass(dok ? dv.funding_8h_pct : null)],
      ['Open interest', F.usdCompact(ok ? dv.open_interest_usd : null), '', (dv.open_interest_delay_hours || 8) + 'h delayed']
    ]);
    const vt = $('venues-table');
    while (vt.children.length < m.venues.length) { const tr = el('tr'); for (let k = 0; k < 4; k++) tr.append(el('td')); vt.append(tr); }
    while (vt.children.length > m.venues.length) vt.lastChild.remove();
    m.venues.forEach((v, i) => {
      const vok = ok && v.state === 'live', td = vt.children[i].children;
      text(td[0], v.label); text(td[1], vok ? F.num(v.bid, 2) : v.state); text(td[2], vok ? F.num(v.ask, 2) : '—');
      text(td[3], vok && finite(v.diff) ? F.signedUsd(v.diff) : '—', signClass(vok ? v.diff : null));
    });
    // Sizes at the best bid and ask come from the Coinbase book only.
    const cbv = m.venues.find(v => v.id === 'coinbase'), cok = ok && cbv && cbv.state === 'live' && finite(cbv.bidSize);
    totalsLine($('venues-sizes'), [['Coinbase size at best bid', cok ? F.num(cbv.bidSize, 4) + ' BTC' : '—'], ['· ask', cok ? F.num(cbv.askSize, 4) + ' BTC' : '—']]);
    const mk = m.market;
    tiles('contract', [
      ['Volume', F.contracts(mk ? mk.volume : null), '', 'ct'],
      ['Open interest', F.contracts(mk ? mk.openInterest : null), '', 'ct'],
      ['Ticker', mk ? mk.ticker.replace(/^KXBTC15M-/, '') : '—', 'small-v']
    ]);
  }

  /* ---------- Context ---------- */
  let horizonsShown = '';
  function renderHorizons(m) {
    const key = String(m.versions.context_horizons ?? '');
    if (key !== horizonsShown) {
      horizonsShown = key;
      $('horizons').replaceChildren(...m.context.horizons.map(h => {
        const tr = el('tr', h.complete ? '' : 'dim');
        const label = (h.seconds >= 3600 ? h.seconds / 3600 + 'h' : h.seconds / 60 + 'm') + (h.complete ? '' : ' · partial');
        const cells = [label, F.signedUsd(h.change_usd), F.pct(h.change_pct, 2), F.usd(h.low), F.usd(h.high), F.usd(h.above_low), F.usd(h.below_high),
          F.num(h.volume_btc, 2), F.usd(h.vwap), finite(h.realized_vol_pct) ? F.num(h.realized_vol_pct, 3) + '%' : '—', F.ratioPct(h.efficiency)];
        cells.forEach((c, i) => tr.append(el('td', i === 1 || i === 2 || i === 10 ? signClass(i === 10 ? h.efficiency : h.change_usd) : '', c)));
        return tr;
      }));
    }
    const z = m.context.deviation || {};
    tiles('deviation', [
      ['Close vs mean', finite(z.z_score) ? F.signed(z.z_score, 2) + ' σ' : '—', signClass(z.z_score)],
      ['1h mean', F.usd(z.mean), ''],
      ['1h SD', F.usd(z.standard_deviation), ''],
      ['Bars', (z.count ?? '—') + ' / 60', '', 'end ' + F.clock(z.end_ms, false)]
    ]);
  }
  function subAvailable(m, sub) {
    if (sub === 'candles' || sub === 'horizons') return true;
    return (A.CONTEXT_SECTIONS[sub] || []).some(name => m.sections[name] !== undefined && m.sections[name] !== null);
  }
  function syncSubtabs(m) {
    let changed = false;
    for (const b of document.querySelectorAll('[data-sub]')) {
      const show = m ? subAvailable(m, b.dataset.sub) : ['candles', 'horizons'].includes(b.dataset.sub);
      if (b.hidden === show) { b.hidden = !show; changed = true; }
    }
    if (m && !subAvailable(m, state.sub)) { state.sub = 'candles'; changed = true; }
    for (const n of document.querySelectorAll('[data-subpane]')) {
      const hide = n.dataset.subpane !== state.sub;
      if (n.hidden !== hide) { n.hidden = hide; changed = true; }
    }
    for (const b of document.querySelectorAll('[data-sub]')) b.setAttribute('aria-selected', String(b.dataset.sub === state.sub));
    if (changed) scheduleResize();
  }
  function renderContext(m) {
    syncSubtabs(m);
    if (state.sub === 'candles') { ensureCandles(); syncCandleSource(); if (candles) candles.update(m); }
    else if (state.sub === 'horizons') renderHorizons(m);
    else if (views[state.sub]) views[state.sub](m);
  }

  /* ---------- status bar ---------- */
  function feedClass(s) {
    if (availability !== 'live') return availability === 'stale' ? 'warn' : 'down';
    if (s === 'live') return 'live';
    if (['stale', 'partial', 'resyncing', 'connecting', 'awaiting current market', 'time uncertain'].includes(s)) return 'warn';
    return 'down';
  }
  /* One dot per feed group: amber or red when any member is stale or down; hover lists the members. */
  const RANK = {live: 0, warn: 1, down: 2};
  function renderFeeds(m, now) {
    const host = $('feeds');
    const groups = A.FEED_GROUPS.map(g => ({...g, members: []})).concat([{id: 'other', label: 'Other', members: []}]);
    for (const f of m.feeds) (groups.find(g => g.id === f.group) || groups[groups.length - 1]).members.push(f);
    const shown = groups.filter(g => g.members.length);
    const items = keyedRows(host, shown.map(g => [g.id]), ([id]) => {
      const n = el('span', 'feed'); n.tabIndex = 0; n.dataset.group = id;
      n.append(el('i'), el('span'), el('div', 'feed-pop'));
      return n;
    });
    shown.forEach((g, gi) => {
      const n = items[gi];
      let worst = 'live', liveCount = 0;
      for (const f of g.members) { const c = feedClass(f.state); if (RANK[c] > RANK[worst]) worst = c; if (c === 'live') liveCount++; }
      const cls = 'feed ' + worst + (gi >= shown.length - 2 ? ' right' : '');
      if (n.className !== cls) n.className = cls;
      text(n.children[1], g.label + ' ' + liveCount + '/' + g.members.length);
      // The member list is written only while it is shown (hover or focus); it is hidden otherwise.
      if (!n.matches(':hover, :focus-within')) return;
      const pop = n.children[2];
      const rows = keyedRows(pop, [['title']].concat(g.members.map(f => [f.id])), ([id]) => {
        const r = el('div', id === 'title' ? 'pop-title' : 'pop-row');
        if (id !== 'title') r.append(el('i'), el('span', 'pop-name'), el('span', 'pop-state'), el('span', 'pop-age'));
        return r;
      });
      text(rows[0], g.label + ' · ' + liveCount + ' of ' + g.members.length + ' live · age');
      // Each feed: name, state, and the age of its last message (the time since it arrived).
      g.members.forEach((f, i) => {
        const r = rows[i + 1], c = feedClass(f.state);
        if (r.dataset.c !== c) { r.className = 'pop-row ' + c; r.dataset.c = c; }
        text(r.children[1], f.label);
        text(r.children[2], availability === 'live' ? f.state : availability);
        text(r.children[3], F.age(now, finite(f.receivedMs) ? f.receivedMs : f.sourceMs));
      });
      // Kept inside the window: the list opens over the status bar, clamped to both window edges.
      const box = n.getBoundingClientRect(), w = pop.offsetWidth, room = document.documentElement.clientWidth - 8;
      const x = Math.max(8, Math.min(box.left, room - w));
      pop.style.left = (x - box.left) + 'px';
    });
  }
  function renderLink() {
    const n = $('link-state');
    n.className = availability === 'live' ? '' : availability;
    text(n, availability === 'live' ? 'Live' : availability === 'stale' ? 'Stale · last ' + F.clock(lastEndMs) : availability === 'connecting' ? 'Connecting' : 'Unavailable' + (lastEndMs ? ' · last ' + F.clock(lastEndMs) : ''));
  }

  /* ---------- render ---------- */
  function render(m) {
    model = m;
    lastEndMs = m.nowMs;
    renderLink();
    renderHero(m);
    // Strip, and Desk at 1600 px and wider: the window's trend line in the hero.
    if (mode === 'strip' || $('sparkline').clientWidth > 0) stripLast = CH.drawSparkline($('sparkline'), m, colors, live());
    if (mode === 'strip') { /* the hero is the whole window */ }
    else if (state.tab === 'now') {
      ensureCharts();
      main.update(m, nowSec());
      yes.update(m, main.xRange());
      text('plot-title', main.axis() === 'distance' ? 'BRTI − target' : 'BRTI');
      $('main-empty').hidden = m.series.brti.t.length > 0;
      $('yes-empty').hidden = yes.hasData() || (live() && finite(m.quotes.yesBid));
      mainLegend(main.plot.cursor.idx);
      yesLegend(yes.plot.cursor.idx);
      renderPath(m); renderMoves(m); renderRanges(m); renderPrevious(m);
      renderConstituents(m); renderCoins(m); renderLadderNow(m); renderOutside(m);
    } else if (state.tab === 'flows') renderFlows(m);
    else if (state.tab === 'context') renderContext(m);
    if (!feedsShown) { feedsShown = true; renderFeeds(m, m.nowMs); }
    scheduleQa('render');
  }
  function safeRender(m) {
    try { render(m); renderingError = null; } catch (error) { renderingError = String((error && error.message) || error); showError('Display error: ' + renderingError); }
  }
  function blank(stateName) {
    availability = stateName;
    renderLink();
    for (const id of ['distance', 'brti', 'yes-bid', 'yes-ask', 'no-bid', 'no-ask', 'spread']) text(id, '—', '');
    text('distance-bps', '—'); text('distance-side', '', '');
    for (const id of ['yes-bid-size', 'yes-ask-size', 'no-bid-size', 'no-ask-size']) text(id, '—');
    text('book-state', stateName);
    $('kalshi').disabled = true;
    if (model) {
      if (state.tab === 'now' && mode !== 'strip' && main) {
        renderPath(model); renderMoves(model); renderRanges(model); renderConstituents(model); renderCoins(model); renderLadderNow(model); renderOutside(model);
        mainLegend(null); yesLegend(null); main.plot.redraw(false);
      }
      if (state.tab === 'flows') renderFlows(model);
      renderFeeds(model, model.nowMs);
    }
    scheduleQa('blank');
  }
  function showError(message) {
    const n = $('command-error');
    text(n, message); n.hidden = false;
    clearTimeout(showError.timer);
    showError.timer = setTimeout(() => { n.hidden = true; }, 5000);
  }

  /* ---------- scrolling frame (30 fps) ---------- */
  let frameId = 0, lastFrame = 0;
  function frame(t) {
    frameId = requestAnimationFrame(frame);
    if (document.hidden || t - lastFrame < 33 || !model || !main || state.tab !== 'now' || mode === 'strip') return;
    if (matchMedia('(prefers-reduced-motion: reduce)').matches && state.view !== 'window') return;
    lastFrame = t;
    main.frame(nowSec());
    yes.frame(main.xRange());
  }

  /* ---------- window, tabs, controls ---------- */
  function selectTab() {
    $('workspace').scrollTop = 0;
    for (const n of document.querySelectorAll('[data-pane]')) n.hidden = n.dataset.pane !== state.tab;
    for (const n of document.querySelectorAll('[data-tab]')) n.setAttribute('aria-selected', String(n.dataset.tab === state.tab));
    syncSubtabs(model);
    scheduleResize();
  }
  function applyWindowState(ws) {
    if (!ws || !['desk', 'float', 'strip'].includes(ws.mode)) return;
    mode = ws.mode;
    document.body.dataset.mode = mode;
    for (const b of document.querySelectorAll('button[data-mode]')) b.setAttribute('aria-pressed', String(b.dataset.mode === mode));
    $('maximize').setAttribute('aria-pressed', String(Boolean(ws.maximized)));
    $('fullscreen').setAttribute('aria-pressed', String(Boolean(ws.fullscreen)));
    selectTab();
    if (model) safeRender(model);
    scheduleQa('mode');
  }
  let busy = false;
  async function command(name, args) {
    if (busy) return;
    if (name === 'open_kalshi' && !(model && model.tradable && availability === 'live')) return;
    busy = true;
    try {
      const result = await A.command(name, args);
      if (['set_mode', 'maximize_window', 'fullscreen_window'].includes(name)) applyWindowState(result);
    } catch (_) { showError('Window command unavailable'); } finally { busy = false; }
  }
  let resizeId = 0;
  function scheduleResize() {
    cancelAnimationFrame(resizeId);
    resizeId = requestAnimationFrame(() => {
      if (main) main.resize();
      if (yes) yes.resize();
      if (candles) candles.resize();
      views.resize();
      if (kalshiTape) kalshiTape.resize();
      if (spotTape) spotTape.resize();
      if (model) safeRender(model);
    });
  }
  function pressed(selector, attr, value) {
    for (const n of document.querySelectorAll(selector)) n.setAttribute('aria-pressed', String(n.dataset[attr] === String(value)));
  }
  function syncControls() {
    pressed('[data-view]', 'view', state.view);
    pressed('[data-axis]', 'axis', state.axis);
    pressed('[data-scale]', 'scale', state.scale);
    pressed('[data-bars]', 'bars', state.bars);
    pressed('[data-span]', 'span', state.span);
    pressed('[data-cscale]', 'cscale', state.cscale);
    pressed('[data-vspan]', 'vspan', state.vspan);
    $('grid-step').value = String(state.gridStep);
    $('candle-grid-step').value = String(state.cgridStep);
    $('show-mean').checked = state.showMean;
    $('band-basis').value = state.band;
    for (const b of document.querySelectorAll('[data-span]')) {
      const ok = D.candleChoiceValid(state.bars, Number(b.dataset.span));
      b.disabled = !ok;
    }
    for (const b of document.querySelectorAll('[data-bars]')) {
      const ok = D.candleChoiceValid(Number(b.dataset.bars), state.span);
      b.disabled = !ok;
    }
    text('plot-title', main ? (main.axis() === 'distance' ? 'BRTI − target' : 'BRTI') : state.axis === 'distance' ? 'BRTI − target' : 'BRTI');
    $('main-controls').classList.toggle('open', state.controlsOpen);
    $('controls-toggle').setAttribute('aria-expanded', String(state.controlsOpen));
    document.body.classList.toggle('companion-space', state.companionSpace);
    $('companion-space').setAttribute('aria-pressed', String(state.companionSpace));
  }
  function changed(resetMain) {
    persist(); syncControls();
    if (resetMain && main) { main.reset(); if (yes) yes.reset(); }
    if (model) safeRender(model);
  }
  for (const b of document.querySelectorAll('[data-tab]')) b.addEventListener('click', () => { state.tab = b.dataset.tab; persist(); selectTab(); if (model) safeRender(model); scheduleQa('tab'); });
  /* Panel titles on Now open the matching Context view. */
  for (const h of document.querySelectorAll('[data-goto]')) h.addEventListener('click', () => {
    state.tab = 'context'; state.sub = h.dataset.goto; persist(); selectTab(); if (model) safeRender(model); qaCapture('goto:' + state.sub);
  });
  for (const b of document.querySelectorAll('[data-sub]')) b.addEventListener('click', () => {
    if (b.hidden) return;
    state.sub = b.dataset.sub; persist(); syncSubtabs(model); if (model) safeRender(model); qaCapture('sub:' + state.sub);
  });
  for (const b of document.querySelectorAll('[data-view]')) b.addEventListener('click', () => {
    state.view = b.dataset.view; changed(true);
    qaCapture('view:' + state.view);
  });
  for (const b of document.querySelectorAll('[data-axis]')) b.addEventListener('click', () => { state.axis = b.dataset.axis; changed(true); qaCapture('axis:' + state.axis); });
  for (const b of document.querySelectorAll('[data-scale]')) b.addEventListener('click', () => { state.scale = b.dataset.scale; changed(true); qaCapture('scale:' + state.scale); });
  $('grid-step').addEventListener('change', () => { state.gridStep = Number($('grid-step').value) || 5; state.scale = 'grid'; changed(true); });
  $('show-mean').addEventListener('change', () => { state.showMean = $('show-mean').checked; changed(true); });
  $('band-basis').addEventListener('change', () => { state.band = $('band-basis').value; changed(true); qaCapture('band:' + state.band); });
  $('controls-toggle').addEventListener('click', () => { state.controlsOpen = !state.controlsOpen; syncControls(); scheduleResize(); });
  for (const b of document.querySelectorAll('[data-bars]')) b.addEventListener('click', () => {
    if (b.disabled) return;
    state.bars = Number(b.dataset.bars); persist(); syncControls();
    if (candles) candles.setInterval(state.bars, state.span);
    scheduleQa('bars');
  });
  for (const b of document.querySelectorAll('[data-span]')) b.addEventListener('click', () => {
    if (b.disabled) return;
    state.span = Number(b.dataset.span); persist(); syncControls();
    if (candles) candles.setSpan(state.span);
    scheduleQa('span');
  });
  for (const b of document.querySelectorAll('[data-csource]')) b.addEventListener('click', () => {
    if (b.disabled) return;
    state.csource = b.dataset.csource; persist(); syncCandleSource(); scheduleQa('csource');
  });
  for (const b of document.querySelectorAll('[data-vspan]')) b.addEventListener('click', () => { state.vspan = Number(b.dataset.vspan); persist(); syncControls(); views.setSpan(state.vspan); if (model) safeRender(model); });
  for (const b of document.querySelectorAll('[data-cscale]')) b.addEventListener('click', () => { state.cscale = b.dataset.cscale; persist(); syncControls(); if (candles) candles.rescale(); });
  $('candle-grid-step').addEventListener('change', () => { state.cgridStep = Number($('candle-grid-step').value) || 25; state.cscale = 'grid'; persist(); syncControls(); if (candles) candles.rescale(); });
  $('about-toggle').addEventListener('click', () => { const a = $('about'); a.hidden = !a.hidden; $('about-toggle').setAttribute('aria-expanded', String(!a.hidden)); });
  for (const b of document.querySelectorAll('button[data-mode]')) b.addEventListener('click', () => command('set_mode', {mode: b.dataset.mode}));
  $('maximize').addEventListener('click', () => command('maximize_window'));
  $('fullscreen').addEventListener('click', () => command('fullscreen_window'));
  $('minimize').addEventListener('click', () => command('minimize_window'));
  $('close').addEventListener('click', () => command('close_window'));
  $('kalshi').addEventListener('click', () => command('open_kalshi'));
  /* The desktop host marks the native window title, so the docking script docks Kalshi only while this is on. */
  const tellCompanion = () => A.command('set_companion_space', {on: state.companionSpace}).catch(() => {});
  $('companion-space').addEventListener('click', () => { state.companionSpace = !state.companionSpace; persist(); syncControls(); scheduleResize(); tellCompanion(); });
  $('windowbar').addEventListener('mousedown', e => { if (e.button === 0 && !e.target.closest('button,input,select,nav')) command('drag_window'); });
  document.addEventListener('keydown', e => {
    if (e.key === 'F11') { e.preventDefault(); command('fullscreen_window'); return; }
    if (e.ctrlKey && !e.altKey && !e.metaKey && ['1', '2', '3'].includes(e.key)) { e.preventDefault(); command('set_mode', {mode: {1: 'desk', 2: 'float', 3: 'strip'}[e.key]}); }
  });
  let windowRefresh = 0;
  const refreshWindow = () => { clearTimeout(windowRefresh); windowRefresh = setTimeout(() => A.command('window_state').then(applyWindowState).catch(() => {}), 120); };
  window.addEventListener('resize', () => { refreshWindow(); scheduleResize(); });
  window.addEventListener('focus', refreshWindow);
  for (const id of ['main-chart', 'yes-chart', 'candle-chart', 'venue-chart', 'venue-aux', 'ws-chart']) new ResizeObserver(scheduleResize).observe($(id));
  document.addEventListener('visibilitychange', () => { if (!document.hidden && model) safeRender(model); });
  setInterval(() => { if (model) renderFeeds(model, nowSec() * 1000); }, 1000);
  $('feeds').addEventListener('mouseover', () => { if (model) renderFeeds(model, nowSec() * 1000); });

  /* ---------- QA report: enabled only by the desktop host (SIGNAL_DESK_QA_REPORT) ---------- */
  const QA = window.__KALSHI_QA__ === true;
  let qaSeq = 0, qaTimer = 0;
  const errors = [];
  if (QA) {
    window.addEventListener('error', e => errors.push(String(e.message || e)));
    window.addEventListener('securitypolicyviolation', e => errors.push('CSP ' + e.violatedDirective + ' ' + e.blockedURI));
  }
  /* The host accepts reports up to 256 KB: at 5 Hz the 30m view holds 9,000 points, so the report
   * carries their extent and count, and the points themselves only when there are few. */
  function mainReport() {
    const pts = main.visible();
    let lo = Infinity, hi = -Infinity, loM = Infinity, hiM = -Infinity, n = 0;
    for (const p of pts) {
      if (finite(p[1])) { lo = Math.min(lo, p[1]); hi = Math.max(hi, p[1]); n++; }
      if (finite(p[2])) { loM = Math.min(loM, p[2]); hiM = Math.max(hiM, p[2]); }
    }
    return {...main.diagnostics(), visibleCount: pts.length, visibleExtent: n ? {lo, hi, loMean: finite(loM) ? loM : null, hiMean: finite(hiM) ? hiM : null} : null,
      visible: pts.length <= 1500 ? pts : undefined};
  }
  /* BRTI points the main chart holds for the last 10 s, and the sub-second offsets they carry. */
  function brtiRate(m) {
    const s = m.series.brti, end = s.t[s.t.length - 1];
    if (!finite(end)) return null;
    const i0 = s.t.findIndex(t => t > end - 10), pts = s.t.slice(i0);
    return {points10s: pts.length, offsetsMs: [...new Set(pts.map(t => Math.round((t % 1) * 1000)))].sort((a, b) => a - b), total: s.t.length,
      firstMs: Math.round(s.t[0] * 1000), lastMs: Math.round(end * 1000), channel: m.brti.channel};
  }
  function rect(n) { const r = n.getBoundingClientRect(); return {x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height)}; }
  function qaReport(reason) {
    const visible = n => n && n.getClientRects().length > 0;
    const named = {};
    for (const [k, sel] of Object.entries({hero: '.hero', distance: '#distance', remaining: '#remaining', brti: '#brti', strike: '#strike', yesBid: '#yes-bid', yesAsk: '#yes-ask', noBid: '#no-bid', noAsk: '#no-ask',
      mainChart: '#main-chart', yesChart: '#yes-chart', candleChart: '#candle-chart', statusbar: '.statusbar', sideCol: '.side-col', book: '.book-panel', tape: '.tape-panel', sparkline: '#sparkline', title: '#market-title',
      previous: '#previous', previousTarget: '#previous .tile:last-child', plotTitle: '#plot-title', typical: '.hd-typical', finalMinute: '.hd-final', finalDiff: '#fm-diff',
      constituents: '.rail-venues', coins: '.rail-coins', coinsCount: '.coins-count', ladder: '.rail-ladder', outside: '.rail-outside', feeds: '#feeds'})) {
      const n = document.querySelector(sel);
      if (visible(n)) named[k] = rect(n);
    }
    const controls = [...document.querySelectorAll('button,select')].filter(visible).map(n => ({id: n.id || null, data: {...n.dataset}, text: n.textContent.trim().slice(0, 24), disabled: n.disabled, pressed: n.getAttribute('aria-pressed'), rect: rect(n)}));
    // Rail items wider than the rail (a sideways scrollbar) and rail panels whose bottom is below the rail's.
    const col = document.querySelector('.side-col');
    let railOverflow = null, railPanels = null;
    if (visible(col)) {
      const cr = col.getBoundingClientRect();
      railOverflow = [...col.querySelectorAll('*')].filter(visible).filter(n => n.getBoundingClientRect().right > cr.right + 1)
        .slice(0, 6).map(n => ({tag: n.tagName, cls: String(n.className), right: Math.round(n.getBoundingClientRect().right), colRight: Math.round(cr.right)}));
      railPanels = [...col.querySelectorAll('.rail > .rail-col > .panel')].filter(visible).map(n => ({cls: n.className.replace('panel ', ''), ...rect(n), inView: n.getBoundingClientRect().bottom <= cr.bottom + 1}));
    }
    const overflows = [...document.querySelectorAll('.panel,.hero,.windowbar,.statusbar,.tile,.q')].filter(visible)
      .filter(n => !['auto', 'scroll'].includes(getComputedStyle(n).overflowY) && (n.scrollWidth > n.clientWidth + 1))
      .map(n => ({cls: n.className, id: n.id, w: n.clientWidth, sw: n.scrollWidth}));
    // Text cut off with an ellipsis inside its own box, which the check above does not see.
    const truncated = [...document.querySelectorAll('.app *')].filter(n => n.children.length === 0 && visible(n))
      .filter(n => getComputedStyle(n).textOverflow === 'ellipsis' && n.scrollWidth > n.clientWidth + 1)
      .slice(0, 40).map(n => ({tag: n.tagName, cls: String(n.className), id: n.id, text: n.textContent.slice(0, 60), w: n.clientWidth, sw: n.scrollWidth}));
    return {
      reason, seq: ++qaSeq, at: Date.now(), mode, tab: state.tab, view: state.view, scale: state.scale, axis: state.axis, effectiveAxis: main ? main.axis() : null, showMean: state.showMean,
      availability, width: innerWidth, height: innerHeight, bodyOverflow: document.documentElement.scrollWidth > innerWidth || document.documentElement.scrollHeight > innerHeight,
      workspaceScroll: {h: $('workspace').scrollHeight, client: $('workspace').clientHeight}, overflows, truncated, railOverflow, railPanels, named, controls, renderingError, errors: errors.slice(-10),
      market: model && model.market ? {ticker: model.market.ticker, strike: model.market.strike, strikeState: model.market.strikeState, selection: model.market.selection} : null,
      main: main ? mainReport() : null,
      yes: yes ? yes.diagnostics() : null,
      candles: candles ? candles.diagnostics() : null,
      sub: state.sub, subtabs: [...document.querySelectorAll('[data-sub]')].map(b => ({sub: b.dataset.sub, hidden: b.hidden})),
      transfer: feed.transfer(),
      brti: model ? brtiRate(model) : null,
      tape: model ? {kalshiGroups: model.tape.kalshi.to - model.tape.kalshi.from, coinbaseGroups: model.tape.coinbase.to - model.tape.coinbase.from,
        kalshiTrades: model.tape.kalshi.totals.trades, coinbaseTrades: model.tape.coinbase.totals.trades, coinbaseBtc: model.tape.coinbase.totals.size,
        coinbaseWindowStart: model.tape.coinbase.windowStart, coinbaseTotalsText: $('cb-tape-totals').textContent,
        oldestKalshi: model.tape.kalshi.to > model.tape.kalshi.from ? model.tape.kalshi.rows[model.tape.kalshi.from].second : null,
        tapeRows: kalshiTape ? kalshiTape.rowCount() : null} : null,
      previous: model ? model.previous : null,
      moves: [...$('moves').children].map(t => [t.children[0].textContent, t.children[1].textContent]),
      path: {title: $('path-title').textContent, values: $('path').textContent},
      typicalText: [...document.querySelectorAll('.hd-typical > div')].map(r => r.textContent),
      windows: model ? model.windows : null,
      coinbaseWindows: model ? model.coinbase.windows.map(w => ({start: w.start_ms, total: w.total_btc, trades: w.trade_count, complete: w.complete, observed_ms: w.observed_ms, unobserved_ms: w.unobserved_ms, gap_count: w.gap_count})) : null,
      cbWindowsText: [...$('cb-windows').children].map(r => r.textContent),
      agree: model ? {heroText: $('distance').textContent, heroDistance: model.brti.distance, brtiText: $('brti').textContent, newestMs: model.brti.sourceMs,
        chartTag: main ? main.diagnostics().tag : null, strip: stripLast, plotTitle: $('plot-title').textContent} : null,
      libs: {uPlot: typeof window.uPlot, lightweightCharts: window.LightweightCharts ? window.LightweightCharts.version() : null},
      sizes: feed.store.sizes ? {...feed.store.sizes(), domNodes: document.getElementsByTagName('*').length} : null
    };
  }
  function send(reason) { A.command('qa_report', {report: JSON.stringify(qaReport(reason))}).catch(() => {}); }
  function qaCapture(reason) { if (QA) send(reason); }
  function scheduleQa(reason) {
    if (!QA || qaTimer) return;
    qaTimer = setTimeout(() => { qaTimer = 0; send(reason); }, 1500);
  }

  /* ---------- start ---------- */
  const feed = A.createFeed({data: m => { availability = 'live'; safeRender(m); }, unavailable: s => blank(s)}, {measure: QA});
  syncControls();
  selectTab();
  A.command('window_state').then(applyWindowState).catch(() => {});
  tellCompanion();
  feed.start();
  frameId = requestAnimationFrame(frame);
  window.addEventListener('beforeunload', () => { feed.stop(); cancelAnimationFrame(frameId); });
})();
