/* Context sub-views fed by the round-2 sections: Venues, Kalshi markets, Derivatives, Macro, Windows.
 * They read only the model (adapter.js). Tables keep their rows and update cell text in place. */
(function (root) {
  'use strict';
  const F = root.KSD.format, S = root.KSD.scale, A = root.KSD.adapter, CH = root.KSD.charts;
  const finite = F.finite, num = v => (finite(v) ? v : null);
  const FONT = '"DejaVu Sans", "Noto Sans", sans-serif';
  const $ = id => document.getElementById(id);
  const el = (tag, cls, t) => { const n = document.createElement(tag); if (cls) n.className = cls; if (t !== undefined) n.textContent = t; return n; };
  function text(n, value, cls) {
    if (typeof n === 'string') n = $(n);
    const v = String(value);
    if (n.textContent !== v) n.textContent = v;
    if (cls !== undefined && n.className !== cls) n.className = cls;
  }
  const signClass = v => (finite(v) ? (v > 0 ? 'up' : v < 0 ? 'down' : '') : '');
  const bp = (v, d) => (finite(v) ? F.signed(v, d ?? (Math.abs(v) >= 10 ? 1 : 2)) + ' bp' : '—');
  const age = (now, ms) => F.age(now, ms);
  /* Keeps n rows of `cols` cells in a tbody and sets each row's cells: rows(i) -> [[text, cls], ...]. */
  function table(id, n, cols, cells, rowClass) {
    const body = $(id);
    while (body.children.length < n) { const tr = el('tr'); for (let k = 0; k < cols; k++) tr.append(el('td')); body.append(tr); }
    while (body.children.length > n) body.lastChild.remove();
    for (let i = 0; i < n; i++) {
      const tr = body.children[i], cs = cells(i);
      for (let k = 0; k < cols; k++) { const c = cs[k] || ['']; text(tr.children[k], c[0] ?? '—', c[1] || ''); }
      const rc = rowClass ? rowClass(i) : '';
      if (tr.className !== rc) tr.className = rc;
    }
  }
  function tiles(id, list) {
    const host = $(id);
    list.forEach((spec, i) => {
      let t = host.children[i];
      if (!t) { t = el('div', 'tile'); t.append(el('span', 'label'), el('strong'), el('small')); host.append(t); }
      text(t.children[0], spec[0]);
      text(t.children[1], spec[1], spec[2] || '');
      text(t.children[2], spec[3] ?? '');
      t.children[2].hidden = spec[3] === undefined;
    });
    while (host.children.length > list.length) host.lastChild.remove();
  }
  /* Values of one series resampled onto times t (seconds): the nearest point within maxGap seconds. */
  function resample(t, srcT, srcV, maxGap = 1.5) {
    const out = new Array(t.length).fill(null);
    let j = 0;
    for (let i = 0; i < t.length; i++) {
      while (j + 1 < srcT.length && srcT[j + 1] <= t[i]) j++;
      let best = null, gap = Infinity;
      for (const k of [j, j + 1]) if (k >= 0 && k < srcT.length && Math.abs(srcT[k] - t[i]) < gap) { gap = Math.abs(srcT[k] - t[i]); best = k; }
      if (best !== null && gap <= maxGap) out[i] = num(srcV[best]);
    }
    return out;
  }
  const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
  const monthDay = ms => { const d = new Date(ms); return MONTHS[d.getMonth()] + ' ' + d.getDate(); };
  const strikeSign = {greater: '>', greater_or_equal: '≥', less: '<', less_or_equal: '≤'};
  const rungLevel = r => (r.strike_type === 'between' ? (finite(r.floor_strike) && finite(r.cap_strike) ? (r.floor_strike + r.cap_strike) / 2 : null)
    : r.strike_type === 'less' || r.strike_type === 'less_or_equal' ? r.cap_strike : r.floor_strike);
  const rungText = r => (r.strike_type === 'between' ? F.num(r.floor_strike, 0) + '–' + F.num(r.cap_strike, 2) : (strikeSign[r.strike_type] || '') + ' ' + F.num(rungLevel(r), 2));
  /* Seconds as h:mm:ss (m:ss under an hour, days over 48 h). */
  function hms(s) {
    if (!finite(s)) return '—';
    const neg = s < 0, a = Math.abs(Math.round(s));
    if (a >= 172800) return (neg ? '−' : '') + Math.floor(a / 86400) + 'd ' + Math.floor(a % 86400 / 3600) + 'h';
    const h = Math.floor(a / 3600), mm = Math.floor(a % 3600 / 60), ss = a % 60, p = n => String(n).padStart(2, '0');
    return (neg ? '−' : '') + (h ? h + ':' + p(mm) : mm) + ':' + p(ss);
  }

  function create(env) {
    const C = env.colors;
    const ok = () => env.available();
    let vChart = null, vAux = null, vKey = '', vSpan = env.state().vspan || 900;

    /* ---------------- Venues ---------------- */
    function lineChart(container, series, onHover) {
      return new root.uPlot({
        width: Math.max(10, container.clientWidth), height: Math.max(10, container.clientHeight), padding: [10, 8, 0, 8],
        legend: {show: false}, select: {show: false},
        cursor: {drag: {x: false, y: false}, points: {size: 6}, sync: {key: 'ksd-venues', setSeries: false}},
        scales: {x: {time: true, auto: false}, y: {auto: false, range: (u, a, b) => [a, b]}},
        axes: [
          {stroke: C.label, font: '12px ' + FONT, grid: {stroke: C.grid, width: 1}, ticks: {show: false}, size: 24, gap: 4, space: 80, values: (u, vals) => vals.map(v => F.clock(v * 1000, u.scales.x.max - u.scales.x.min <= 300))},
          {side: 1, stroke: C.label, font: '12px ' + FONT, grid: {stroke: C.grid, width: 1}, ticks: {show: false}, size: 64, gap: 6, values: (u, vals) => vals.map(v => F.signed(v, Math.abs(vals[1] - vals[0]) < 1 ? 1 : 0))}
        ],
        series: [{}, ...series],
        hooks: {setCursor: [u => onHover(u.cursor.idx)], drawClear: [u => {
          const y = u.valToPos(0, 'y', true), {left, top, width, height} = u.bbox;
          if (y > top && y < top + height) { u.ctx.fillStyle = C.ruleStrong; u.ctx.fillRect(left, Math.round(y), width, Math.max(1, root.devicePixelRatio || 1)); }
        }]}
      }, [[], ...series.map(() => [])], container);
    }
    /* One lane per series, top to bottom, all on the same ±lim scale (set in setLanes), each with its zero line
     * and name; lane i maps [−lim, lim] onto its own band through scale `y<i>`. It has no y axis: its right padding
     * is the Max − min chart's padding plus its 64 px axis, so the two time axes line up. */
    function laneChart(container, series, onHover) {
      const n = series.length, scales = {x: {time: true, auto: false}};
      series.forEach((sr, i) => { scales['y' + i] = {auto: false, range: (u, a, b) => [a, b]}; sr.scale = 'y' + i; });
      return new root.uPlot({
        width: Math.max(10, container.clientWidth), height: Math.max(10, container.clientHeight), padding: [6, 8 + 64, 0, 8],
        legend: {show: false}, select: {show: false},
        cursor: {drag: {x: false, y: false}, points: {size: 6}, sync: {key: 'ksd-venues', setSeries: false}},
        scales,
        axes: [{stroke: C.label, font: '12px ' + FONT, grid: {stroke: C.grid, width: 1}, ticks: {show: false}, size: 24, gap: 4, space: 80,
          values: (u, vals) => vals.map(v => F.clock(v * 1000, u.scales.x.max - u.scales.x.min <= 300))}],
        series: [{}, ...series],
        hooks: {setCursor: [u => onHover(u.cursor.idx)], drawClear: [u => {
          const {left, top, width, height} = u.bbox, ctx = u.ctx, px = root.devicePixelRatio || 1, lane = height / n;
          ctx.save();
          series.forEach((sr, i) => {
            if (i) { ctx.fillStyle = C.rule; ctx.fillRect(left, Math.round(top + i * lane), width, Math.max(1, px)); }
            const z = Math.round(u.valToPos(0, 'y' + i, true));
            ctx.fillStyle = C.ruleStrong; ctx.fillRect(left, z, width, Math.max(1, px));
          });
          ctx.restore();
        }], draw: [u => {
          // Lane names over the lines, on a dark box.
          const {left, top, height} = u.bbox, ctx = u.ctx, px = root.devicePixelRatio || 1, lane = height / n;
          ctx.save();
          ctx.font = (11 * px) + 'px ' + FONT; ctx.textBaseline = 'top'; ctx.textAlign = 'left';
          series.forEach((sr, i) => {
            const y = Math.round(top + i * lane + 2 * px), w = ctx.measureText(sr.label).width + 8 * px;
            ctx.fillStyle = 'rgba(0,0,0,0.78)'; ctx.fillRect(left + 2 * px, y - px, w, 14 * px);
            ctx.fillStyle = sr.stroke; ctx.fillText(sr.label, left + 6 * px, y);
          });
          ctx.restore();
        }]}
      }, [[], ...series.map(() => [])], container);
    }
    function setLanes(chart, n, lim) {
      const l = lim * 1.15;
      for (let i = 0; i < n; i++) chart.setScale('y' + i, {min: l * (1 - 2 * n + 2 * i), max: l * (1 + 2 * i)});
    }
    let vData = null, vLim = null;
    function venueLegend(idx) {
      const host = $('venue-legend'), m = env.model();
      if (!m) return;
      const ids = A.VENUES.concat(['binance']);
      if (host.children.length !== ids.length) {
        host.replaceChildren(...ids.map((id, i) => { const k = el('span', 'key vkey'); k.style.setProperty('--c', C.venue[i]); k.classList.toggle('dash', id === 'binance'); k.append(document.createTextNode(id === 'binance' ? 'Binance USD' : A.VENUE_LABEL[id]), el('b')); return k; }));
      }
      ids.forEach((id, i) => {
        let v;
        if (idx != null && vData) v = vData[i + 1][idx];
        else if (id === 'binance') { const b = m.sections.binance; v = b && finite(b.spot_mid_usd) && finite(m.brti.value) ? (b.spot_mid_usd - m.brti.value) / m.brti.value * 10000 : null; }
        else { const r = m.venues.find(x => x.id === id); v = r ? r.diffBp : null; }
        text(host.children[i].lastChild, ok() && finite(v) ? F.signed(v, 2) : '—');
      });
    }
    function auxLegend(idx) {
      const host = $('venue-aux-legend'), m = env.model();
      if (!m) return;
      if (!host.children.length) {
        const a = el('span', 'key spreadk', 'Max − min '); a.append(el('b'));
        const b = el('span', 'key premk', 'Coinbase premium '); b.append(el('b'));
        host.append(a, b);
      }
      const k = m.sections.constituents, bn = m.sections.binance;
      const sv = idx != null && vData ? vData.aux[1][idx] : k ? k.mid_range_bp : null, pv = idx != null && vData ? vData.aux[2][idx] : bn ? bn.coinbase_premium_bp : null;
      text(host.children[0].lastChild, ok() && finite(sv) ? F.num(sv, 2) : '—');
      text(host.children[1].lastChild, ok() && finite(pv) ? F.signed(pv, 2) : '—');
    }
    function venues(m) {
      if (!vChart && root.uPlot) {
        vChart = laneChart($('venue-chart'), A.VENUES.map((id, i) => ({label: A.VENUE_LABEL[id], stroke: C.venue[i], width: 1.6, spanGaps: false, points: {show: false}}))
          .concat([{label: 'Binance USD', stroke: C.venue[7], width: 1.6, dash: [5, 4], spanGaps: false, points: {show: false}}]), venueLegend);
        vAux = lineChart($('venue-aux'), [{label: 'Max − min', stroke: C.fg2, width: 1.8, spanGaps: false, points: {show: false}},
          {label: 'Coinbase premium', stroke: C.accent, width: 1.6, dash: [6, 4], spanGaps: false, points: {show: false}}], auxLegend);
      }
      const d = m.deviations(), live = ok();
      const key = live + ':' + d.key + ':' + vSpan;
      if (vChart && key !== vKey) {
        vKey = key;
        const t = d.t, bin = resample(t, d.premium.t, d.premium.binance), prem = resample(t, d.premium.t, d.premium.bp);
        const blank = () => new Array(t.length).fill(null);
        vData = [t, ...A.VENUES.map(id => (live ? d.byVenue[id] : blank())), live ? bin : blank()];
        vData.aux = [t, live ? d.spread : blank(), live ? prem : blank()];
        const end = t.length ? t[t.length - 1] : m.nowMs / 1000, x0 = end - vSpan;
        const fitOf = arrs => { const e = S.extent(t, arrs, x0, end); const r = S.fit(e ? {min: Math.min(e.min, 0), max: Math.max(e.max, 0)} : {min: -1, max: 1}, {fraction: 0.1, minPad: 0.5}); return r; };
        const e1 = S.extent(t, vData.slice(1), x0, end), r2 = fitOf(vData.aux.slice(1));
        vLim = Math.max(0.5, e1 ? Math.max(Math.abs(e1.min), Math.abs(e1.max)) : 0.5);
        vChart.setData(vData, false); vAux.setData(vData.aux, false);
        vChart.batch(() => { vChart.setScale('x', {min: x0, max: end}); setLanes(vChart, vData.length - 1, vLim); });
        text('venue-chart-title', 'Mid − BRTI · bp · one lane per venue · ±' + F.num(vLim, vLim < 10 ? 1 : 0) + ' bp each');
        vAux.batch(() => { vAux.setScale('x', {min: x0, max: end}); vAux.setScale('y', {min: r2[0], max: r2[1]}); });
      }
      venueLegend(vChart ? vChart.cursor.idx : null);
      auxLegend(vAux ? vAux.cursor.idx : null);
      const now = m.nowMs, vs = m.venues, k = m.sections.constituents, bn = m.sections.binance;
      table('venue-table', vs.length + (bn ? 1 : 0), 10, i => {
        if (i === vs.length) {
          const mid = bn && finite(bn.spot_mid_usd) ? bn.spot_mid_usd : null, d2 = live && finite(mid) && finite(m.brti.value) ? mid - m.brti.value : null;
          return [['Binance BTCUSDT × USDT/USD'], [live && bn.spot && finite(bn.spot.bid) ? F.num(bn.spot.bid, 2) + ' ₮' : '—'], [live && bn.spot && finite(bn.spot.ask) ? F.num(bn.spot.ask, 2) + ' ₮' : '—'], ['—'],
            [F.signedUsd(d2), signClass(d2)], [bp(live && finite(d2) ? d2 / m.brti.value * 1e4 : null), signClass(d2)], ['—'], ['not a constituent'], ['—'], [age(now, bn && bn.spot ? bn.spot.received_ms : null)]];
        }
        const v = vs[i], vok = live && v.state === 'live' && finite(v.bid);
        return [[v.label], [vok ? F.num(v.bid, 2) : v.state], [vok ? F.num(v.ask, 2) : '—'], [vok ? F.usd(v.ask - v.bid) : '—'], [vok ? F.signedUsd(v.diff) : '—', signClass(vok ? v.diff : null)],
          [vok ? bp(v.diffBp) : '—', signClass(vok ? v.diffBp : null)], [finite(v.fromMedianPct) ? bp(v.fromMedianPct * 100, 2) : '—', signClass(v.fromMedianPct)], [v.inMedian ? 'yes' : 'no', v.inMedian ? '' : 'down'],
          [finite(v.sourceAgeMs) ? F.num(v.sourceAgeMs / 1000, 2) + ' s' : '—'], [finite(v.receiptAgeMs) ? F.num(v.receiptAgeMs / 1000, 2) + ' s' : '—']];
      }, i => (i < vs.length ? 'vrow' : 'vrow dim'));
      // Swatches in the first cell.
      [...$('venue-table').children].forEach((tr, i) => { tr.style.setProperty('--c', C.venue[i] || C.fg2); });
      const usdt = bn && bn.usdt_usd ? bn.usdt_usd.mid : null;
      tiles('venue-tiles', [
        ['CF BRTI', F.usd(env.live() ? m.brti.value : null), ''],
        ['Median mid', F.usd(live && k ? k.median_mid : null), '', k ? k.median_count + ' venues' : undefined],
        ['Median − BRTI', bp(live && k ? k.median_minus_brti_bp : null), signClass(live && k ? k.median_minus_brti_bp : null), live && k ? F.signedUsd(k.median_minus_brti_usd) : undefined],
        ['Max − min', bp(live && k ? k.mid_range_bp : null).replace('+', ''), '', live && k ? F.usd(k.mid_range_usd) : undefined],
        ['Largest from median', live && k && finite(k.max_abs_from_median_pct) ? F.num(k.max_abs_from_median_pct * 100, 2) + ' bp' : '—', ''],
        ['Coinbase premium', bp(live && bn ? bn.coinbase_premium_bp : null), signClass(live && bn ? bn.coinbase_premium_bp : null), 'vs Binance × USDT/USD'],
        ['USDT/USD', live && finite(usdt) ? F.num(usdt, 5) : '—', '', 'Kraken']
      ]);
    }

    /* ---------------- Kalshi markets ---------------- */
    function markets(m) {
      const live = ok(), now = m.nowMs, k = m.sections.kalshi_coins, lv = m.sections.kalshi_coins_live;
      const coins = k && k.coins ? k.coins : [], c = lv && lv.coins ? lv.coins : {};
      const at = (col, i) => (c[col] ? c[col][i] : null);
      text('mk-coins-title', 'Other 15-minute coins' + (k && finite(k.close_ms) ? ' · close ' + F.clock(k.close_ms, false) : '') + (lv && finite(lv.above_count) ? ' · ' + lv.above_count + ' of ' + lv.known_count + ' above strike' : ''));
      table('mk-coins', coins.length, 12, i => {
        const x = coins[i], d = live ? num(at('distance_bp', i)) : null, dec = x.strike_decimals ?? 2, side = at('side', i);
        if (!x.ticker) return [[x.coin], ['no market'], [], [], [], [], [], [], [], [], [], []];
        return [[x.coin], [x.ticker.replace(/^KX[A-Z]+15M-/, '')], [F.num(x.strike, dec)], [live ? F.num(at('index_value', i), dec) : '—'], [bp(d), signClass(d)],
          [live && side ? (side === 'above' ? '▲ above' : side === 'below' ? '▼ below' : 'at') : '—', side === 'above' ? 'up' : side === 'below' ? 'down' : ''],
          [live ? F.cents(at('yes_bid', i)) : '—'], [live ? F.cents(at('yes_ask', i)) : '—'], [live ? F.cents(at('yes_mid', i)) : '—'],
          [live ? F.contracts(at('yes_bid_size', i)) : '—'], [live ? F.contracts(at('yes_ask_size', i)) : '—'], [age(now, at('quote_ms', i)) + (at('quote_source', i) === 'rest' ? ' · REST' : '')]];
      });
      const race = k && k.coin_race ? k.coin_race : null, rq = lv && lv.coin_race ? lv.coin_race : {};
      const rm = race && race.markets ? race.markets : [];
      text('mk-race-title', 'Coin race · KXCRYPTOLEAD15M' + (race && race.event_ticker ? ' · ' + race.event_ticker.replace(/^KXCRYPTOLEAD15M-/, '') : ' · none open'));
      table('mk-race', rm.length, 7, i => {
        const x = rm[i], g = col => (rq[col] ? rq[col][i] : null);
        return [[x.coin || '—'], [x.status || '—'], [live ? F.cents(g('yes_bid')) : '—'], [live ? F.cents(g('yes_ask')) : '—'], [live ? F.cents(g('yes_mid')) : '—'], [live ? F.contracts(g('yes_bid_size')) : '—'], [live ? F.contracts(g('yes_ask_size')) : '—']];
      });
      const L = m.sections.kalshi_ladder, Q = m.sections.kalshi_ladder_quotes, brti = env.live() ? m.brti.value : null;
      for (const [series, id, name] of [['KXBTCD', 'mk-kxbtcd', 'BTC above/below · KXBTCD'], ['KXBTC', 'mk-kxbtc', 'BTC range · KXBTC']]) {
        const lad = L && L.ladders ? L.ladders.find(x => x.series === series) : null, q = Q && Q.ladders ? Q.ladders.find(x => x.series === series) : null;
        const rungs = lad && lad.rungs ? lad.rungs : [];
        const close = lad && finite(lad.close_ms) ? (lad.same_close_as_window ? ' · closes with this window ' + F.clock(lad.close_ms, false) : ' · closes ' + F.clock(lad.close_ms, false)) : '';
        text(id + '-title', name + (lad && lad.event_ticker ? ' · ' + lad.event_ticker + close + ' · ' + lad.markets_listed + ' listed' : ' · no listing'), lad && lad.same_close_as_window ? 'flag' : '');
        let nearest = -1;
        if (finite(brti)) rungs.forEach((r, j) => { const l = rungLevel(r); if (finite(l) && (nearest < 0 || Math.abs(l - brti) < Math.abs(rungLevel(rungs[nearest]) - brti))) nearest = j; });
        table(id, rungs.length, 7, j => {
          const r = rungs[j], l = rungLevel(r), g = col => (q && q[col] ? q[col][j] : null), gap = finite(brti) && finite(l) ? brti - l : null;
          return [[rungText(r)], [F.signedUsd(gap, 0), signClass(gap)], [live ? F.cents(g('yes_bid')) : '—', 'up'], [live ? F.cents(g('yes_ask')) : '—', 'down'], [live ? F.cents(g('yes_mid')) : '—'], [live ? F.contracts(g('yes_bid_size')) : '—'], [live ? F.contracts(g('yes_ask_size')) : '—']];
        }, j => (j === nearest ? 'near' : ''));
      }
    }

    /* ---------------- Derivatives ---------------- */
    const VENUE_NAME = {binance: 'Binance', bybit: 'Bybit', okx: 'OKX', hyperliquid: 'Hyperliquid', kraken_futures: 'Kraken Futures', cryptocom: 'Crypto.com', deribit: 'Deribit'};
    function derivatives(m) {
      const live = ok(), now = m.nowMs, d = m.sections.derivatives || {}, iv = m.sections.implied_vol, t = m.typical || {}, bn = m.sections.binance;
      const f = d.funding || [];
      table('dv-funding', f.length, 10, i => {
        const r = f[i], on = live && r.state === 'live' && finite(r.rate);
        return [[VENUE_NAME[r.venue] || r.venue], [r.instrument || '—'], [on ? F.signed(r.rate * 100, 4) + '%' : '—', signClass(on ? r.rate : null)], [finite(r.interval_hours) ? F.num(r.interval_hours, 0) + 'h' : '—'],
          [on ? bp(r.rate_8h_bp, 2) : '—', signClass(on ? r.rate_8h_bp : null)], [live && finite(r.predicted_rate) ? F.signed(r.predicted_rate * 100, 4) + '%' : '—'],
          [finite(r.next_funding_ms) ? hms((r.next_funding_ms - now) / 1000) : '—'], [on ? F.num(r.mark, 1) : '—'], [on ? F.num(r.index, 1) : '—'], [age(now, r.received_ms)]];
      });
      const oi = d.open_interest || [];
      table('dv-oi', oi.length, 8, i => {
        const r = oi[i], on = live && r.state === 'live';
        return [[VENUE_NAME[r.venue] || r.venue], [r.instrument || '—'], [on ? F.num(r.btc, 0) : '—'], [on ? F.usdCompact(r.usd) : '—'], [on && finite(r.change_15m_btc) ? F.signed(r.change_15m_btc, 0) : '—', signClass(on ? r.change_15m_btc : null)],
          [on && finite(r.change_15m_pct) ? F.pct(r.change_15m_pct, 2) : '—', signClass(on ? r.change_15m_pct : null)], [finite(r.history_seconds) ? F.num(r.history_seconds / 60, 0) + ' min' : '—'], [age(now, r.received_ms)]];
      });
      tiles('dv-oi-delayed', (d.open_interest_delayed || []).map(r => [(VENUE_NAME[r.venue] || r.venue) + ' ' + (r.instrument || '') + ' OI', F.usdCompact(live ? r.usd : null), '', (r.delay_hours || 8) + 'h delay']));
      // Liquidations: per window, long and short USD as two bars on one scale.
      const liq = d.liquidations || [], lmax = Math.max(1, ...liq.map(r => Math.max(r.long_usd || 0, r.short_usd || 0)));
      const host = $('dv-liq');
      while (host.children.length < liq.length) {
        const g = el('div', 'liq');
        g.append(el('span', 'label'), el('div', 'lbar long'), el('div', 'lbar short'), el('small'));
        for (const b of g.querySelectorAll('.lbar')) b.append(el('i'), el('span'));
        host.append(g);
      }
      while (host.children.length > liq.length) host.lastChild.remove();
      liq.forEach((r, i) => {
        const g = host.children[i], name = r.seconds >= 60 ? r.seconds / 60 + ' min' : r.seconds + ' s';
        text(g.children[0], name);
        for (const [k, side, n] of [[1, 'long', 'Longs closed'], [2, 'short', 'Shorts closed']]) {
          const v = live ? r[side + '_usd'] : null, b = g.children[k];
          b.firstChild.style.width = (finite(v) ? v / lmax * 100 : 0) + '%';
          text(b.lastChild, n + ' ' + F.usdCompact(v) + ' · ' + (live && finite(r[side + '_count']) ? r[side + '_count'] : '—'));
        }
        text(g.children[3], 'Connected all ' + name + ': ' + (r.venues_covering && r.venues_covering.length ? r.venues_covering.map(v => VENUE_NAME[v] || v).join(', ') : 'none'));
      });
      const s = m.liquidations, n = s && s.ts ? Math.min(40, s.ts.length) : 0;
      table('dv-tape', live ? n : 0, 6, i => {
        const j = s.ts.length - 1 - i;
        return [[F.clock(s.ts[j])], [VENUE_NAME[s.venue[j]] || s.venue[j]], [s.side[j] === 'long' ? 'long' : 'short', s.side[j] === 'long' ? 'down' : 'up'], [F.num(s.qty[j], s.qty[j] >= 1 ? 3 : 4)], [F.num(s.price[j], 1)], [F.usdCompact(s.usd[j])]];
      });
      // The sd of the 15-minute move from each source, on one bp axis.
      const atm = iv && iv.atm;
      const rows = [['Implied · DVOL', live ? t.impliedBp : null, 'iv'], ['Implied · ATM ' + (atm ? atm.instrument : ''), live ? t.atmBp : null, 'iv'],
        ['Time of day · ' + (t.sdBlock ? t.sdBlock.replace('-', '–') + ' UTC ' + (t.sdDayType || '') : ''), t.sdBp, 'typ'],
        ['Realized · last 15 min', live ? t.rv15Bp : null, 'rv'], ['Realized · last 60 min', live ? t.rv60Bp : null, 'rv']];
      const mmax = Math.max(1, ...rows.map(r => (finite(r[1]) ? r[1] : 0)));
      const mb = $('dv-moves');
      while (mb.children.length < rows.length) { const r = el('div', 'mbar'); r.append(el('span', 'label'), el('div', 'track'), el('b')); r.children[1].append(el('i')); mb.append(r); }
      rows.forEach(([name, v, cls], i) => {
        const r = mb.children[i];
        text(r.children[0], name);
        r.children[1].firstChild.className = cls;
        r.children[1].firstChild.style.width = (finite(v) ? v / mmax * 100 : 0) + '%';
        text(r.children[2], finite(v) ? F.num(v, 1) + ' bp' + (finite(t.usdPerBp) ? ' · ' + F.usdCompact(v * t.usdPerBp) : '') : '—');
      });
      tiles('dv-iv', [
        ['DVOL', live && iv && finite(iv.dvol) ? F.num(iv.dvol, 2) + '%' : '—', '', 'annualized'],
        ['ATM mark IV', live && atm && finite(atm.mark_iv) ? F.num(atm.mark_iv, 2) + '%' : '—', '', atm ? atm.instrument : undefined],
        ['ATM bid / ask IV', live && atm ? F.num(atm.bid_iv, 1) + ' / ' + F.num(atm.ask_iv, 1) : '—', ''],
        ['Realized 15m coverage', t.rv15 && finite(t.rv15.coverage) ? F.num(t.rv15.coverage * 100, 0) + '%' : '—', ''],
        ['Realized 60m coverage', t.rv60 && finite(t.rv60.coverage) ? F.num(t.rv60.coverage * 100, 0) + '%' : '—', '']
      ]);
      const perp = bn && bn.perp, sf = bn && bn.spot_flow, pf = bn && bn.perp_flow;
      const flow = x => (live && x && finite(x.net_btc) ? F.signed(x.net_btc, 2) + ' BTC' : '—');
      tiles('dv-binance', [
        ['Perp mark', F.usd(live && perp ? perp.mark : null), '', 'USDT'],
        ['Perp index', F.usd(live && perp ? perp.index : null), '', 'USDT'],
        ['Perp basis', bp(live && perp ? perp.basis_bp : null), signClass(live && perp ? perp.basis_bp : null)],
        ['Spot taker net 30 s', flow(sf), signClass(live && sf ? sf.net_btc : null), sf ? 'buy ' + F.num(sf.buy_btc, 2) + ' · sell ' + F.num(sf.sell_btc, 2) : undefined],
        ['Perp taker net 30 s', flow(pf), signClass(live && pf ? pf.net_btc : null), pf ? 'buy ' + F.num(pf.buy_btc, 1) + ' · sell ' + F.num(pf.sell_btc, 1) : undefined]
      ]);
    }

    /* ---------------- Macro ---------------- */
    const NYSE = {pre_market: 'Pre-market', regular: 'Regular session', after_hours: 'After hours', closed: 'Closed', holiday: 'Holiday'};
    function macro(m) {
      const live = ok(), now = m.nowMs, mac = m.sections.macro || {}, cal = m.calendar, cd = m.countdown || {};
      const hl = mac.hyperliquid || [];
      table('mc-hl', hl.length, 8, i => {
        const r = hl[i], on = live && r.state === 'live', pd = on && finite(r.mark) && finite(r.prev_day_px) ? (r.mark / r.prev_day_px - 1) * 100 : null;
        return [[r.label || r.coin], [on ? F.num(r.mark, 2) : '—'], [on ? F.num(r.oracle, 2) : '—'], [on ? F.pct(r.change_15m_pct, 3) : '—', signClass(on ? r.change_15m_pct : null)],
          [on ? F.pct(r.change_60m_pct, 3) : '—', signClass(on ? r.change_60m_pct : null)], [F.pct(pd, 2), signClass(pd)], [on ? F.usdCompact(r.volume_24h_usd) : '—'], [age(now, r.received_ms)]];
      });
      const fx = (mac.fx || []).concat(mac.gold ? [mac.gold] : []);
      table('mc-fx', fx.length, 8, i => {
        const r = fx[i], on = live && r.state === 'live', dp = r.pair === 'PAXG/USD' ? 2 : 5;
        return [[r.label || r.pair], [on ? F.num(r.bid, dp) : '—'], [on ? F.num(r.ask, dp) : '—'], [on ? F.num(r.mid, dp) : '—'], [on ? F.num(r.spread_bp, 2) : '—'],
          [on ? bp(r.change_15m_bp, 2) : '—', signClass(on ? r.change_15m_bp : null)], [on ? bp(r.change_60m_bp, 2) : '—', signClass(on ? r.change_60m_bp : null)], [finite(r.history_seconds) ? F.num(r.history_seconds / 60, 0) + ' min' : '—']];
      });
      const km = m.sections.kalshi_macro, kl = m.sections.kalshi_macro_live || {}, mk = km && km.markets ? km.markets : [];
      const g = (col, i) => (kl[col] ? kl[col][i] : null);
      $('mc-kalshi-table').classList.toggle('no-underlying', !(kl.underlying || []).some(finite));
      text('mc-kalshi-title', 'Kalshi 15-minute macro markets' + (km && finite(km.close_ms) ? ' · close ' + F.clock(km.close_ms, false) : ''));
      table('mc-kalshi', mk.length, 10, i => {
        const r = mk[i], ls = r.last_settled, dec = finite(r.strike_decimals) ? r.strike_decimals : 2, u = num(g('underlying', i)), ud = num(g('underlying_distance', i));
        const res = ls ? (ls.result === 'yes' ? 'YES' : ls.result === 'no' ? 'NO' : '—') + ' ' + F.clock(ls.close_ms, false) : '—';
        return [[r.label], [r.ticker ? F.num(r.strike, dec) : 'no market'], [live && r.ticker ? F.cents(g('yes_bid', i)) : '—'], [live && r.ticker ? F.cents(g('yes_ask', i)) : '—'], [live && r.ticker ? F.cents(g('yes_mid', i)) : '—'],
          [live && finite(u) ? F.num(u, dec) : '—'], [live && finite(ud) ? F.signed(ud, dec) : '—', signClass(ud)], [res, ls ? (ls.result === 'yes' ? 'up' : 'down') : ''],
          [ls && finite(ls.move) ? F.signed(ls.move, dec) : '—', signClass(ls ? ls.move : null)], [ls ? bp(ls.move_bp, 1) : '—', signClass(ls ? ls.move_bp : null)]];
      }, i => (mk[i] && mk[i].ticker ? '' : 'dim'));
      const ny = cal && cal.nyse;
      tiles('mc-nyse', [
        ['State', ny ? NYSE[ny.state] || ny.state : '—', '', ny && ny.early_close_day ? 'early close day' : ny && ny.holiday ? ny.holiday : undefined],
        ['Today', ny && finite(ny.session_open_ms) ? F.clock(ny.session_open_ms, false) + '–' + F.clock(ny.session_close_ms, false) : 'no session', ''],
        ['Next open', ny && finite(ny.next_open_ms) ? F.clock(ny.next_open_ms, false) : '—', '', 'in ' + hms(cd.nyse_to_open_s)],
        ['Next close', ny && finite(ny.next_close_ms) ? F.clock(ny.next_close_ms, false) : '—', '', 'in ' + hms(cd.nyse_to_close_s)]
      ]);
      const rel = cal && cal.next_releases ? cal.next_releases : [], win = cal && cal.window_releases ? cal.window_releases : [];
      const all = win.concat(rel.filter(r => !win.some(w => w.time_ms === r.time_ms && w.name === r.name)));
      const secs = r => { const i = rel.indexOf(r); if (i >= 0 && cd.next_releases_s) return cd.next_releases_s[i]; const j = win.indexOf(r); return j >= 0 && cd.window_releases_s ? cd.window_releases_s[j] : (r.time_ms - now) / 1000; };
      table('mc-releases', all.length, 10, i => {
        const r = all[i], w = r.window_moves, rw = w && w.release_window, aw = w && w.after_window, bh = w && w.baseline_same_utc_hour;
        return [[CH.releaseName(r) + (r.type && CH.releaseName(r) !== r.name ? ' · ' + r.name : '')], [r.agency || '—'], [F.clock(r.time_ms, false) + ' · ' + monthDay(r.time_ms)],
          [hms(secs(r)), r.in_current_window ? 'event-c' : ''], [rw ? F.num(rw.median_bp, 1) + ' · ' + F.num(rw.p90_bp, 1) : '—'], [rw ? String(rw.n) : '—'], [aw ? F.num(aw.median_bp, 1) : '—'], [aw ? String(aw.n) : '—'],
          [bh ? F.num(bh.median_bp, 1) : '—'], [bh ? String(bh.n) : '—']];
      }, i => (all[i].in_current_window ? 'inwin' : ''));
    }

    /* ---------------- Windows ---------------- */
    function strip(canvas, ws, m) {
      const px = root.devicePixelRatio || 1, w = canvas.clientWidth, h = canvas.clientHeight;
      if (!w || !h) return;
      if (canvas.width !== Math.round(w * px) || canvas.height !== Math.round(h * px)) { canvas.width = Math.round(w * px); canvas.height = Math.round(h * px); }
      const ctx = canvas.getContext('2d');
      ctx.setTransform(px, 0, 0, px, 0, 0); ctx.clearRect(0, 0, w, h);
      const list = ws.slice().reverse(), n = list.length;
      if (!n) return;
      const max = Math.max(5, ...list.map(x => Math.max(Math.abs(x.move_bp || 0), x.sd_bp || 0)));
      const gap = 4, bw = (w - gap * (n + 1)) / n, mid = h / 2, Y = v => mid - v / max * (h / 2 - 6);
      ctx.fillStyle = C.ruleStrong; ctx.fillRect(0, Math.round(mid), w, 1);
      list.forEach((x, i) => {
        const v = finite(x.move_bp) ? x.move_bp : 0, x0 = gap + i * (bw + gap), y = Y(v);
        ctx.fillStyle = x.result === 'yes' ? C.up : x.result === 'no' ? C.down : C.muted;
        const top = Math.min(y, mid), hh = Math.max(2, Math.abs(y - mid));
        ctx.fillRect(Math.round(x0), Math.round(top), Math.max(1, Math.round(bw)), Math.round(hh));
        // That window's ±1 sd of the 15-minute move (its UTC block and day type) as ticks across the bar.
        if (finite(x.sd_bp)) {
          ctx.fillStyle = C.fg2;
          for (const s of [1, -1]) ctx.fillRect(Math.round(x0 - 1), Math.round(Y(s * x.sd_bp)), Math.round(bw + 2), 2);
        }
      });
    }
    function openingCanvas(canvas, o) {
      const px = root.devicePixelRatio || 1, w = canvas.clientWidth, h = canvas.clientHeight;
      if (!w || !h) return;
      if (canvas.width !== Math.round(w * px) || canvas.height !== Math.round(h * px)) { canvas.width = Math.round(w * px); canvas.height = Math.round(h * px); }
      const ctx = canvas.getContext('2d');
      ctx.setTransform(px, 0, 0, px, 0, 0); ctx.clearRect(0, 0, w, h);
      if (!o) return;
      const vals = o.yes_bid.concat(o.yes_ask).filter(finite);
      if (!vals.length) return;
      let lo = Math.min(...vals) - 1, hi = Math.max(...vals) + 1;
      const L = 30, X = k => L + k / 60 * (w - L - 4), Y = v => 4 + (hi - v) / (hi - lo) * (h - 22);
      ctx.strokeStyle = C.grid; ctx.fillStyle = C.label; ctx.font = '10px ' + FONT; ctx.textBaseline = 'middle';
      const step = Math.max(1, Math.ceil((hi - lo) / 4));
      for (let v = Math.ceil(lo); v <= hi; v += step) { const y = Math.round(Y(v)) + 0.5; ctx.beginPath(); ctx.moveTo(L, y); ctx.lineTo(w, y); ctx.stroke(); ctx.fillText(String(v), 2, y); }
      ctx.textBaseline = 'bottom';
      for (const k of [0, 15, 30, 45, 60]) ctx.fillText(k + ' s', Math.min(w - 26, X(k) - (k ? 8 : 0)), h);
      for (const [arr, color, dash] of [[o.yes_bid, C.up, []], [o.yes_ask, C.down, [6, 3]]]) {
        ctx.strokeStyle = color; ctx.lineWidth = 2; ctx.setLineDash(dash); ctx.beginPath();
        let pen = false;
        arr.forEach((v, k) => { if (!finite(v)) { pen = false; return; } const y = Y(v); if (pen) { ctx.lineTo(X(k), y); } else ctx.moveTo(X(k), y); ctx.lineTo(X(k + 1), y); pen = true; });
        ctx.stroke();
      }
      ctx.setLineDash([]);
    }
    let wsKey = '';
    function windows(m) {
      const pw = m.sections.previous_windows, ws = pw && pw.windows ? pw.windows : [], lm = m.landmarks;
      const key = [m.versions.previous_windows, m.versions.landmarks, m.versions.time_of_day, $('ws-chart').clientWidth, $('ws-chart').clientHeight].join(':');
      if (key !== wsKey) {
        wsKey = key;
        strip($('ws-chart'), ws, m);
        const list = ws.slice().reverse(), cells = $('ws-cells');
        cells.style.gridTemplateColumns = 'repeat(' + Math.max(1, list.length) + ', minmax(0, 1fr))';
        while (cells.children.length < list.length) { const c = el('div', 'wcell'); c.append(el('span', 'wt'), el('b'), el('span', 'wx'), el('span', 'wd')); cells.append(c); }
        while (cells.children.length > list.length) cells.lastChild.remove();
        list.forEach((x, i) => {
          const c = cells.children[i];
          text(c.children[0], F.clock(x.open_ms, false));
          text(c.children[1], F.signed(x.move_bp, Math.abs(x.move_bp) >= 10 ? 0 : 1), x.result === 'yes' ? 'up' : x.result === 'no' ? 'down' : '');
          text(c.children[2], finite(x.move_over_sd) ? F.signed(x.move_over_sd, 1) + ' sd' : '—');
          text(c.children[3], finite(x.decile) ? 'd' + x.decile : '—');
          c.title = x.ticker + ' · target ' + F.num(x.strike, 2) + ' · settled ' + F.num(x.settlement, 2) + ' · ' + (x.result || '').toUpperCase() + ' · ' + F.signedUsd(x.move_usd) +
            ' · sd of the 15-minute move ' + F.num(x.sd_bp, 1) + ' bp (' + x.sd_utc_block + ' UTC ' + x.sd_day_type + ', n ' + x.sd_n + ')';
        });
        const yes = ws.filter(x => x.result === 'yes').length;
        text('ws-legend', ws.length ? 'YES ' + yes + ' · NO ' + (ws.length - yes) : '—');
        const fl = pw && pw.previous_decile_flip, newest = ws[0];
        tiles('ws-flip', [
          ['Newest window', newest ? F.clock(newest.open_ms, false) + '–' + F.clock(newest.close_ms, false) : '—', '', newest ? bp(newest.move_bp, 1) + ' · decile ' + newest.decile : undefined],
          ['Flip rate after decile ' + (fl ? fl.decile : '—'), fl && finite(fl.flip_rate) ? F.num(fl.flip_rate * 100, 1) + '%' : '—', '', fl ? 'n ' + F.num(fl.n, 0) : undefined],
          ['Flip rate, all windows', fl && finite(fl.overall_flip_rate) ? F.num(fl.overall_flip_rate * 100, 1) + '%' : '—', '', fl ? 'n ' + F.num(fl.overall_n, 0) : undefined],
          ['Decile edges · bp', pw && pw.decile_edges_bp ? pw.decile_edges_bp.map(v => F.num(v, 1)).join(' · ') : '—', 'small-v']
        ]);
        const og = $('ws-open');
        if (!og.children.length) for (const name of ['current', 'previous']) {
          const b = el('div', 'open-box'); b.dataset.k = name;
          b.append(el('span', 'label'), el('canvas', 'open-chart'), el('div', 'tiles'));
          og.append(b);
        }
        for (const b of og.children) {
          const side = lm && lm[b.dataset.k], o = side && side.opening;
          text(b.children[0], (b.dataset.k === 'current' ? 'This window' : 'Previous window') + (side && finite(side.open_ms) ? ' · ' + F.clock(side.open_ms, false) : ''));
          openingCanvas(b.children[1], o);
          const sp = k => (o && finite(o.spread[k]) ? F.cents(o.spread[k]) + '¢' : '—');
          const host = b.children[2]; host.id = host.id || 'ws-open-' + b.dataset.k;
          tiles(host.id, [
            ['First two-sided', o && finite(o.first_two_sided_s) ? o.first_two_sided_s + ' s' : '—', ''],
            ['Spread 0 s', sp(0), ''], ['10 s', sp(10), ''], ['30 s', sp(30), ''], ['59 s', sp(59), ''],
            ['Seconds sampled', o ? o.sampled + ' / 60' : '—', '', o && o.history_filled ? o.history_filled + ' from history' : undefined]
          ]);
        }
        const t = m.typical || {};
        const rowsT = [[(t.utcBlock ? t.utcBlock.replace('-', '–') : '—') + ' UTC block · ' + (t.dayType || ''), t.block], [(finite(t.utcHour) ? String(t.utcHour).padStart(2, '0') + ':00' : '—') + ' UTC hour · ' + (t.dayType || ''), t.hour]];
        table('ws-typical', rowsT.length, 6, i => {
          const [name, r] = rowsT[i];
          return [[name], [r ? F.num(r.n, 0) : '—'], [r ? F.num(r.p25_bp, 2) : '—'], [r ? F.num(r.median_bp, 2) : '—'], [r ? F.num(r.p75_bp, 2) : '—'], [r ? F.num(r.p90_bp, 2) : '—']];
        });
      }
    }

    return {
      venues, markets, derivatives, macro, windows,
      setSpan(s) { vSpan = s; vKey = ''; },
      resize() {
        for (const [chart, id] of [[vChart, 'venue-chart'], [vAux, 'venue-aux']]) {
          const c = $(id);
          if (chart && c.clientWidth > 0 && c.clientHeight > 0) chart.setSize({width: c.clientWidth, height: c.clientHeight});
        }
        vKey = ''; wsKey = '';
      },
      diagnostics: () => ({venueChart: vChart ? {xMin: vChart.scales.x.min, xMax: vChart.scales.x.max, laneLimitBp: vLim, points: vData ? vData[0].length : 0} : null})
    };
  }
  root.KSD.views = {create, resample, hms, rungLevel, rungText};
})(window);
