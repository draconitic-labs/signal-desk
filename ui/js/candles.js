/* Candles on TradingView Lightweight Charts v5: pan, zoom and scroll-back are built in.
 * Volume sits in its own pane below the price pane. */
(function (root) {
  'use strict';
  const F = root.KSD.format, S = root.KSD.scale, D = root.KSD.derive;
  const finite = F.finite;
  const FONT = '"DejaVu Sans", "Noto Sans", sans-serif';
  const RULE = {fraction: 0.08, minPad: 1};
  const MARK_PX = Math.ceil(12 * 2.5);
  /* Title on the last bar's axis label; BRTI has no last-bar label (its live value is the BRTI line). */
  const SOURCE_TITLE = {brti: '', coinbase: 'Coinbase', kraken: 'Kraken'};
  const num = v => (typeof v === 'number' && Number.isFinite(v) ? v : null);
  const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

  function tickMark(time, type) {
    const d = new Date(time * 1000);
    if (type <= 2) return MONTHS[d.getMonth()] + ' ' + d.getDate();
    return F.clock(time * 1000, type === 4);
  }

  /* 15-minute boundaries and the current window, drawn under the bars. */
  class Windows {
    constructor(env) {
      this.env = env; this.chart = null; this.request = null;
      this.renderer = {draw: target => this.draw(target)};
      this.view = {zOrder: () => 'bottom', renderer: () => this.renderer};
    }
    attached(p) { this.chart = p.chart; this.request = p.requestUpdate; }
    detached() { this.chart = null; }
    paneViews() { return [this.view]; }
    updateAllViews() {}
    draw(target) {
      const chart = this.chart; if (!chart) return;
      const ts = chart.timeScale(), lr = ts.getVisibleLogicalRange(), vr = ts.getVisibleRange();
      if (!lr || !vr) return;
      const interval = this.env.interval(), C = this.env.colors, m = this.env.market();
      target.useBitmapCoordinateSpace(scope => {
        const ctx = scope.context, hr = scope.horizontalPixelRatio, vrr = scope.verticalPixelRatio, H = scope.bitmapSize.height;
        // Bar spacing in pixels, measured on the time scale itself (one logical step).
        const a = ts.logicalToCoordinate(Math.floor(lr.from)), b = ts.logicalToCoordinate(Math.floor(lr.from) + 1);
        const spacing = a !== null && b !== null && b > a ? b - a : scope.mediaSize.width / Math.max(1e-6, lr.to - lr.from);
        const edge = t => { const x = ts.timeToCoordinate(t); return x === null ? null : x - spacing / 2; };
        if (m && finite(m.openMs) && finite(m.closeMs)) {
          const x0 = edge(Math.floor(m.openMs / 1000 / interval) * interval);
          if (x0 !== null) {
            const w = (m.closeMs - m.openMs) / 1000 / interval * spacing;
            ctx.fillStyle = C.targetFill; ctx.fillRect(Math.round(x0 * hr), 0, Math.round(w * hr), H);
          }
        }
        if (interval >= 900) return;
        ctx.fillStyle = C.ruleStrong;
        for (const b of D.boundaries(vr.from - interval, vr.to + interval)) {
          const x = edge(b);
          if (x === null) continue;
          ctx.fillRect(Math.round(x * hr), 0, Math.max(1, Math.round(hr)), H);
        }
        ctx.fillStyle = C.label; ctx.font = Math.round(11 * vrr) + 'px ' + FONT; ctx.textBaseline = 'top';
        let lastLabel = -Infinity;
        for (const b of D.boundaries(vr.from - interval, vr.to + interval)) {
          const x = edge(b);
          if (x === null || x - lastLabel < 46) continue;
          ctx.fillText(F.clock(b * 1000, false), Math.round((x + 3) * hr), Math.round(4 * vrr));
          lastLabel = x;
        }
      });
    }
    refresh() { if (this.request) this.request(); }
  }

  /* Axis tick labels within this many pixels of a price tag (target, BRTI, last bar) are left blank
   * rather than drawn half under the tag. */
  const TAG_CLEAR_PX = 13;

  function createCandles(container, env) {
    const L = root.LightweightCharts, C = env.colors;
    let candles = null, tagPrices = [];
    function underTag(p) {
      if (!candles) return false;
      const y = candles.priceToCoordinate(p);
      if (y === null) return false;
      for (const t of tagPrices) { const ty = candles.priceToCoordinate(t); if (ty !== null && Math.abs(ty - y) < TAG_CLEAR_PX) return true; }
      return false;
    }
    const chart = L.createChart(container, {
      autoSize: true,
      layout: {background: {type: L.ColorType.Solid, color: C.bg}, textColor: C.label, fontSize: 12, fontFamily: FONT, attributionLogo: false,
        panes: {separatorColor: C.rule, separatorHoverColor: C.ruleStrong, enableResize: false}},
      grid: {vertLines: {color: C.grid}, horzLines: {color: C.grid}},
      rightPriceScale: {borderColor: C.rule, scaleMargins: {top: 0, bottom: 0}, minimumWidth: 86, entireTextOnly: true},
      timeScale: {borderColor: C.rule, timeVisible: true, secondsVisible: false, rightOffset: 4, minBarSpacing: 0.5, tickMarkFormatter: tickMark},
      localization: {locale: 'en-US', timeFormatter: t => tickMark(t, 2) + ' ' + F.clock(t * 1000, false), priceFormatter: p => F.num(p, 1),
        tickmarksPriceFormatter: prices => {
          let step = Infinity;
          for (let i = 1; i < prices.length; i++) step = Math.min(step, Math.abs(prices[i] - prices[i - 1]));
          const d = F.tickDecimals(finite(step) ? step : 1);
          return prices.map(p => (underTag(p) ? '' : F.num(p, d)));
        }},
      crosshair: {mode: L.CrosshairMode.Normal, vertLine: {color: C.label, labelBackgroundColor: C.ruleStrong}, horzLine: {color: C.label, labelBackgroundColor: C.ruleStrong}}
    });
    let interval = env.state().bars, strike = null, gridPrev = null, lastBars = [], lastKey = '', model = null, appliedWidth = container.clientWidth, hasVolume = true;
    // Down bars filled like up bars, so they read as red rather than as thin grey outlines on black.
    candles = chart.addSeries(L.CandlestickSeries, {
      upColor: C.up, downColor: C.down, borderUpColor: C.up, borderDownColor: C.down, wickUpColor: C.up, wickDownColor: C.down,
      borderVisible: true, priceLineColor: C.fg2, priceLineStyle: L.LineStyle.Dotted, lastValueVisible: env.source() !== 'brti', priceLineVisible: env.source() !== 'brti', title: SOURCE_TITLE[env.source()] || '',
      priceFormat: {type: 'price', precision: 1, minMove: 0.1},
      autoscaleInfoProvider: original => {
        const res = original();
        if (!res || !res.priceRange) return res;
        const st = env.state(), ext = {min: res.priceRange.minValue, max: res.priceRange.maxValue};
        let r;
        if (st.cscale === 'grid') {
          const last = lastBars.length ? lastBars[lastBars.length - 1].close : (ext.min + ext.max) / 2;
          const h = chart.panes()[0] ? chart.panes()[0].getHeight() : 300;
          // Lightweight Charts spaces price labels at least ceil(fontSize x 2.5) = 30 px apart and picks the
          // smallest step of 1, 2, 2.5, 4, 5 x 10^n that fits; this many divisions makes that step the chosen one.
          r = S.grid(last, st.cgridStep, Math.max(2, Math.floor(h / MARK_PX)), gridPrev);
          gridPrev = r;
        } else if (st.cscale === 'target' && finite(strike)) r = S.centred(ext, strike, RULE);
        else r = S.fit(ext, RULE);
        return {priceRange: {minValue: r[0], maxValue: r[1]}, margins: {above: 0, below: 0}};
      }
    });
    /* The volume pane exists only for a source with traded volume (Coinbase, Kraken); BRTI is an index. */
    let volume = null;
    function addVolume() {
      volume = chart.addSeries(L.HistogramSeries, {priceFormat: {type: 'volume'}, lastValueVisible: false, priceLineVisible: false, base: 0, title: ''}, 1);
      volume.priceScale().applyOptions({scaleMargins: {top: 0.12, bottom: 0}, borderColor: C.rule, minimumWidth: 86});
      const panes = chart.panes();
      if (panes[1] && panes[1].setStretchFactor) { panes[0].setStretchFactor(4); panes[1].setStretchFactor(1); }
    }
    function dropVolume() {
      if (!volume) return;
      chart.removeSeries(volume); volume = null;
      if (chart.panes().length > 1) chart.removePane(1);
    }
    addVolume();
    const windows = new Windows({interval: () => interval, colors: C, market: () => model && model.market});
    candles.attachPrimitive(windows);
    let targetLine = null, brtiLine = null;
    const label = document.getElementById('volume-label');
    function placeLabel() {
      const p = chart.panes();
      if (label && p[0]) label.style.top = (p[0].getHeight() + 6) + 'px';
    }
    function legend(bar, vol) {
      if (!bar) { env.legend('—'); return; }
      env.legend(F.clock(bar.time * 1000, false) + '  O ' + F.num(bar.open, 1) + '  H ' + F.num(bar.high, 1) + '  L ' + F.num(bar.low, 1) + '  C ' + F.num(bar.close, 1) +
        (hasVolume ? '  · ' + (finite(vol) ? F.num(vol, vol < 10 ? 3 : 1) + ' BTC' : '—') : ''));
    }
    const volumeAt = time => { const v = lastBars.find(b => b.time === time); return v ? v.vol : null; };
    chart.subscribeCrosshairMove(param => {
      const bar = param && param.time ? param.seriesData.get(candles) : null;
      if (bar) legend(bar, volumeAt(param.time));
      else { const b = lastBars[lastBars.length - 1]; legend(b, b && b.vol); }
    });
    const setOf = m => (m.candlesOf ? m.candlesOf(env.source()) : {sets: m.candles, keys: m.candleKeys});
    function rows(m) {
      return (setOf(m).sets[interval] || []).map(c => ({time: Math.round(c.start_ms / 1000), open: c.open, high: c.high, low: c.low, close: c.close, vol: num(c.volume_btc), complete: c.complete}));
    }
    const volBar = b => ({time: b.time, value: b.vol, color: b.close >= b.open ? C.upBar : C.downBar});
    const candleBar = b => ({time: b.time, open: b.open, high: b.high, low: b.low, close: b.close});
    function showRange(span) {
      const now = Date.now() / 1000;
      if (!lastBars.length) return;
      const from = Math.max(lastBars[0].time, now - span), to = lastBars[lastBars.length - 1].time + interval;
      chart.timeScale().setVisibleRange({from, to});
      chart.priceScale('right').applyOptions({autoScale: true});
      gridPrev = null;
    }
    function setLines(m) {
      const s = m.market && m.market.strikeState !== 'missing' ? m.market.strike : null;
      strike = s;
      if (s === null) { if (targetLine) { candles.removePriceLine(targetLine); targetLine = null; } }
      else if (!targetLine) targetLine = candles.createPriceLine({price: s, color: C.target, lineWidth: 2, lineStyle: L.LineStyle.Dashed, axisLabelVisible: true,
        title: m.market.strikeState === 'computed' ? 'Target · computed' : 'Target', axisLabelColor: C.target, axisLabelTextColor: C.bg});
      else targetLine.applyOptions({price: s, title: m.market.strikeState === 'computed' ? 'Target · computed' : 'Target'});
      const b = env.live() ? m.brti.value : null;
      if (!finite(b)) { if (brtiLine) { candles.removePriceLine(brtiLine); brtiLine = null; } }
      else if (!brtiLine) brtiLine = candles.createPriceLine({price: b, color: C.fg, lineWidth: 1, lineStyle: L.LineStyle.SparseDotted, axisLabelVisible: true, title: 'BRTI', axisLabelColor: C.fg, axisLabelTextColor: C.bg});
      else brtiLine.applyOptions({price: b});
      const last = lastBars.length ? lastBars[lastBars.length - 1].close : null;
      const next = [s, finite(b) ? b : null, last].filter(finite);
      // Tick labels are formatted when the scale's marks are rebuilt; rebuild them when a tag moves.
      const moved = next.length !== tagPrices.length || next.some((p, i) => {
        const a = candles.priceToCoordinate(p), o = candles.priceToCoordinate(tagPrices[i]);
        return a === null || o === null || Math.abs(a - o) >= 2;
      });
      tagPrices = next;
      if (moved) chart.priceScale('right').applyOptions({entireTextOnly: true});
    }
    return {
      chart,
      update(m) {
        model = m;
        const key = env.source() + '|' + interval + '|' + setOf(m).keys[interval];
        setLines(m);
        if (key === lastKey) { windows.refresh(); return; }
        const next = rows(m), prev = lastBars;
        const incremental = prev.length && next.length && next[0].time === prev[0].time && next.length >= prev.length && next.length - prev.length <= 3 && lastKey.split('|').slice(0, 2).join('|') === key.split('|').slice(0, 2).join('|');
        // An index (BRTI) has no traded volume: no volume pane.
        const vol = next.some(b => finite(b.vol) && b.vol > 0);
        if (vol !== hasVolume) {
          hasVolume = vol; if (label) label.hidden = !vol;
          if (vol) addVolume(); else dropVolume();
        }
        if (incremental) {
          for (let i = prev.length - 1; i < next.length; i++) { candles.update(candleBar(next[i])); if (volume) volume.update(volBar(next[i])); }
        } else {
          candles.setData(next.map(candleBar)); if (volume) volume.setData(next.map(volBar));
        }
        const first = !prev.length && next.length;
        lastBars = next; lastKey = key;
        if (first) showRange(env.state().span);
        const b = lastBars[lastBars.length - 1]; legend(b, b && b.vol);
        placeLabel();
      },
      setInterval(seconds, span) {
        interval = seconds; lastKey = ''; lastBars = []; gridPrev = null;
        if (model) { this.update(model); showRange(span); }
      },
      setSource(span) {
        // BRTI's live value is the BRTI price line; the last bar's close would be a second tag for the same index.
        candles.applyOptions({title: SOURCE_TITLE[env.source()] || '', lastValueVisible: env.source() !== 'brti', priceLineVisible: env.source() !== 'brti'});
        lastKey = ''; lastBars = []; gridPrev = null;
        if (model) { this.update(model); showRange(span); }
      },
      setSpan(span) { showRange(span); },
      rescale() { gridPrev = null; chart.priceScale('right').applyOptions({autoScale: true}); },
      resize() {
        placeLabel(); windows.refresh();
        // A mode change resizes the pane; keep the selected range in view instead of the old bar spacing.
        const w = container.clientWidth;
        if (w > 0 && Math.abs(w - appliedWidth) > appliedWidth * 0.15) { appliedWidth = w; showRange(env.state().span); }
      },
      diagnostics() {
        let priceRange = null;
        try { priceRange = candles.priceScale().getVisibleRange(); } catch (_) { /* older API */ }
        const lr = chart.timeScale().getVisibleLogicalRange();
        return {source: env.source(), interval, bars: lastBars.length, hasVolume, logicalFrom: lr && lr.from, logicalTo: lr && lr.to, visibleBars: lr ? lr.to - lr.from : null, priceRange,
          paneHeights: chart.panes().map(p => p.getHeight())};
      }
    };
  }
  root.KSD.candles = {createCandles};
})(window);
