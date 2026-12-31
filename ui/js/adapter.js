/* The one place the interface reads data and talks to the desktop host.
 *
 * Source: the `get_delta` command (CONTRACT.md, version 1), polled every 200 ms. Each reply holds
 * only what changed since the cursor sent with the request; `apply` is the contract's reference
 * reducer. `get_snapshot` is called only once, as a fallback, if `get_delta` fails before any
 * reply has arrived.
 *
 * Everything else in ui/ reads only the model returned by `Store.model()`:
 *   nowMs, current (bool), tradable (bool), versions {section: version}, sections {raw section data}
 *   market   {ticker, eventTicker, title, openMs, closeMs, remainingMs, elapsed, status, selection,
 *             strike, strikeState ('confirmed' | 'computed' | 'missing'), strikeType, strikeDecimals,
 *             volume, openInterest} | null
 *             a bound market without a strike yet takes the settlement of the window before it, computed
 *             from the saved one-second ticks (strikeState 'computed'), as the chart draws it
 *   brti     {value, state, channel, sourceMs, receivedMs, distance, distanceBps, trailing, finalMinute,
 *             settlement, delta10, delta30, delta60, range60, horizons[], path}
 *   quotes   {yesBid, yesAsk, noBid, noAsk, yesBidSize, yesAskSize, noBidSize, noAskSize, spread, valid, receivedMs}
 *   book {bids[], asks[], synced}   flow {...}   micro {...}
 *   series   {brti: {key, t[], price[], dist[], mean[], meanDist[], seq},   5 Hz, seconds, ascending;
 *                   dist = BRTI − the target of the window each point belongs to; the distance
 *                   lines break at each close (null), the price lines join across it (undefined)
 *             quotes: {key, t[], bid[], ask[], mid[], bidA/B, askA/B, midA/B}}   every ticker, 1 Hz, null row between tickers
 *   windows[] {open, close, listed, strike, strikeFrom ('kalshi' | 'settlement' | 'computed'), settled, halfway {brti, ms}}
 *             the 15-minute windows of the last 31 minutes, oldest first. Only a window Kalshi listed (listed:
 *             the bound market, previous_market, the settled list, or a window with recorded quotes) has a
 *             target, settlement and halfway; settled = Kalshi's expiration_value, else the next window's target
 *             when Kalshi listed it, else computed from the one-second ticks
 *   tradeBuckets(x0, x1, w) -> {start, w, n, yes[], no[]}   Kalshi contracts per w seconds and taker side, all tickers
 *   tape     {kalshi: Tape, coinbase: Tape}   Tape = {rev, rows[] ascending, totals, windowStart}
 *   candles  {60: [], 300: [], 900: []} with keys in candleKeys
 *   venues[] {id, label, state, bid, ask, mid, bidSize, askSize, diff, diffBp, fromMedianPct, inMedian, spreadBp, ...}
 *             the seven BRTI constituents once `constituents` arrives, else Coinbase, Kraken, Bitstamp
 *   coinbase {view, windows[]}   windows carry observed_ms (CONTRACT.md round 5)
 *   feeds[]  {id, label, group, state, sourceMs, receivedMs}   clocks from `source_clocks` when sent
 *   context  {horizons[], deviation, spotFlow, derivative}
 *   previous {window [openMs, closeMs], ticker, target, targetComputed, settled, settledComputed,
 *             result, resultComputed, status} | null   the newest window Kalshi listed that has closed
 *   typical  {sdBp, sdN, sdBlock, sdDayType, rv15Bp, rv60Bp, impliedBp, atmBp, normStatic, normRv15, normRv60, normImplied,
 *             timeFactor, secondsLeft, ...}   every reference is the sd of the 15-minute move in bp
 *   landmarks, calendar, countdown   the sections as sent
 *   candleSources {kraken, brti, coinbase: bool}   candlesOf(source) -> {sets, keys}
 *   deviations() -> {t[], byVenue {id: bp[]}, spread[], premium {t[], bp[], binance[]}}   one-second, seconds
 *   liquidations   the `liquidations` series as held
 */
(function (root) {
  'use strict';
  const finite = v => typeof v === 'number' && Number.isFinite(v);
  const num = v => (finite(v) ? v : null);
  const positive = v => (finite(v) && v > 0 ? v : null);
  const POLL_MS = 200;
  const STALE_MS = 2500;
  const HISTORY_MS = 30 * 60 * 1000;
  const WINDOW_MS = 15 * 60 * 1000;
  /* How far back the interface keeps each series after appending (the contract lets the client drop
   * points older than its own display window). */
  const KEEP_MS = {brti: HISTORY_MS + 10_000, quotes: HISTORY_MS + 10_000, venues: HISTORY_MS + 10_000,
    kalshi_trades: WINDOW_MS + 60_000, coinbase_trades: WINDOW_MS + 60_000,
    premium: HISTORY_MS + 10_000, liquidations: HISTORY_MS + 10_000};
  /* Per-second Kalshi trade groups of earlier markets stay for the 30m YES chart. */
  const KALSHI_GROUPS_KEEP_MS = HISTORY_MS + 60_000;
  /* Context sub-tabs fed by backend sections; each stays hidden until one of its sections arrives. */
  const CONTEXT_SECTIONS = {
    venues: ['constituents'],
    markets: ['kalshi_coins', 'kalshi_ladder'],
    derivatives: ['derivatives', 'implied_vol'],
    macro: ['macro', 'kalshi_macro', 'calendar'],
    windows: ['previous_windows', 'landmarks', 'time_of_day']
  };
  /* Candle parts with the `candles` structure (CONTRACT.md); the selector offers a source once its part has arrived. */
  const CANDLE_PARTS = {kraken: 'candles', brti: 'candles_brti', coinbase: 'candles_coinbase'};
  /* BRTI constituents in the contract's order (CF Constituent Exchanges List). */
  const VENUES = ['coinbase', 'kraken', 'bitstamp', 'gemini', 'lmax', 'bullish', 'cryptocom'];
  const VENUE_LABEL = {coinbase: 'Coinbase', kraken: 'Kraken', bitstamp: 'Bitstamp', gemini: 'Gemini', lmax: 'LMAX Digital', bullish: 'Bullish', cryptocom: 'Crypto.com'};

  function invoke(command, args) {
    const api = root.wisp && root.wisp.invoke;
    return api ? api(command, args) : Promise.reject(new Error('Desktop connection unavailable'));
  }

  /* ---------------- contract reducer ---------------- */
  /* `candles` (Kraken) keeps its names from version 1; the round-3 parts sit in `parts`, keyed by part name. */
  const emptyParts = () => ({candles_brti: {bars: new Map(), revision: null, seen: false}, candles_coinbase: {bars: new Map(), revision: null, seen: false}});
  function emptyState() { return {session: null, sections: {}, versions: {}, series: {}, candles: new Map(), revision: null, candlesSeen: false, parts: emptyParts()}; }
  /* Array append without spreading arguments (a reset can carry 100,000 points). */
  function append(dst, src) { for (let i = 0; i < src.length; i++) dst.push(src[i]); }
  /* One candle part (revision, reset, bars, removed, oldest) applied to its bar map; returns the map. */
  function applyCandles(bars, part) {
    if (part.reset) bars = new Map();
    for (const b of part.bars || []) bars.set(`${b.interval_seconds}:${b.start_ms}`, b);
    for (const [g, t] of part.removed || []) bars.delete(`${g}:${t}`);
    for (const [g, t] of Object.entries(part.oldest || {}))
      for (const [k, b] of bars) if (b.interval_seconds == g && b.start_ms < t) bars.delete(k);
    return bars;
  }
  /* Columns the interface never reads are not kept, and repeated strings share one copy, so the kept rings
   * (about 60,000 Kalshi trades at busy times) hold less. */
  const SKIP_COLUMNS = {kalshi_trades: ['id'], coinbase_trades: ['id']};
  const SHARED_STRINGS = {kalshi_trades: ['ticker', 'taker'], quotes: ['ticker'], venues: ['venue'], liquidations: ['venue', 'side'], coinbase_trades: ['taker']};
  const strings = new Map();
  function shared(v) {
    if (typeof v !== 'string') return v;
    const c = strings.get(v);
    if (c !== undefined) return c;
    if (strings.size > 5000) strings.clear();
    strings.set(v, v);
    return v;
  }
  function apply(state, r) {
    if (r.full) { state.sections = {}; state.versions = {}; state.series = {}; state.candles = new Map(); state.revision = null; state.candlesSeen = false; state.parts = emptyParts(); }
    if (!state.parts) state.parts = emptyParts();
    state.session = r.session;
    for (const [name, s] of Object.entries(r.sections || {})) { state.sections[name] = s.data; state.versions[name] = s.version; }
    for (const [name, d] of Object.entries(r.series || {})) {
      const cols = d.columns;
      if (d.reset || !state.series[name]) state.series[name] = Object.fromEntries(Object.keys(cols).map(k => [k, []]));
      const dst = state.series[name], skip = SKIP_COLUMNS[name] || [], share = SHARED_STRINGS[name] || [];
      for (const k of skip) delete dst[k];
      for (const k of Object.keys(cols)) {
        if (skip.includes(k)) continue;
        if (!dst[k]) dst[k] = [];
        if (share.includes(k)) { const a = dst[k], src = cols[k]; for (let i = 0; i < src.length; i++) a.push(shared(src[i])); }
        else append(dst[k], cols[k]);
      }
      dst.last_seq = d.last_seq;
    }
    if (r.candles) {
      state.candles = applyCandles(state.candles, r.candles);
      state.revision = r.candles.revision;
      state.candlesSeen = true;
    }
    for (const [name, p] of Object.entries(state.parts)) {
      const part = r[name];
      if (!part) continue;
      p.bars = applyCandles(p.bars, part);
      p.revision = part.revision;
      p.seen = true;
    }
    return state;
  }
  function cursor(state, historyMs = HISTORY_MS) {
    const parts = state.parts || {};
    return {session: state.session, history_ms: historyMs, sections: state.versions,
      series: Object.fromEntries(Object.entries(state.series).map(([k, v]) => [k, v.last_seq])),
      candles: state.revision,
      candles_brti: parts.candles_brti ? parts.candles_brti.revision : null,
      candles_coinbase: parts.candles_coinbase ? parts.candles_coinbase.revision : null};
  }
  /* First index with ts[i] >= x (ts ascending). */
  function lowerBound(ts, x) {
    let lo = 0, hi = ts.length;
    while (lo < hi) { const mid = (lo + hi) >> 1; if (ts[mid] < x) lo = mid + 1; else hi = mid; }
    return lo;
  }
  /* Old points are dropped in batches: removing a few rows from the front of every column on every poll moves
   * the whole array each time (a 60,000-trade ring, five times a second). */
  const TRIM_MIN = 512;
  const trimDue = (n, length) => n > 0 && (n >= Math.max(TRIM_MIN, length >> 4) || n * 2 >= length);
  /* Drops points older than each series' keep window. Returns {name: dropped count}. */
  function trim(state, nowMs, keep = KEEP_MS) {
    const dropped = {};
    for (const [name, s] of Object.entries(state.series)) {
      const ms = keep[name];
      if (!ms || !s.ts || !s.ts.length) continue;
      const n = lowerBound(s.ts, nowMs - ms);
      if (!trimDue(n, s.ts.length)) continue;
      for (const k of Object.keys(s)) if (Array.isArray(s[k])) s[k].splice(0, n);
      dropped[name] = n;
    }
    return dropped;
  }

  /* ---------------- get_snapshot as one full reply (fallback only) ---------------- */
  function snapshotAsDelta(raw) {
    const m = raw.market || null, b = raw.benchmark || {}, c = raw.context || {}, cb = raw.coinbase || null;
    const sec = data => ({version: 0, data});
    const strip = (o, keys) => { if (!o) return o; const x = {...o}; for (const k of keys) delete x[k]; return x; };
    const history = raw.history || {};
    const bench = history.benchmark || [], quotes = history.quotes || [], trades = (raw.trades || []).slice().reverse();
    const cbTrades = cb && cb.trades ? cb.trades.slice().reverse() : [];
    const col = (rows, f) => rows.map(f);
    return {
      contract: 1, session: null, now_ms: raw.now_ms, full: true,
      sections: {
        clock: sec({now_ms: raw.now_ms, remaining_ms: m ? m.remaining_ms : null, elapsed_fraction: m ? m.elapsed_fraction : null}),
        market: sec(strip(m, ['remaining_ms', 'elapsed_fraction'])),
        benchmark: sec(strip(b, ['horizons', 'target_path'])),
        benchmark_horizons: sec({horizons: b.horizons || [], target_path: b.target_path || null}),
        quotes: sec(raw.quotes || {}), book: sec(raw.book || {bids: [], asks: [], synced: false}),
        microstructure: sec(raw.microstructure || {}), flow: sec(raw.flow || {}), sources: sec(raw.sources || []),
        previous_market: sec(raw.previous_market || null), rollover: sec(raw.rollover || null), diagnostics: sec(raw.diagnostics || {}),
        context: sec(strip(c, ['candles', 'horizons', 'deviation'])),
        context_horizons: sec({horizons: c.horizons || [], deviation: c.deviation || null}),
        coinbase: sec(strip(cb, ['trades', 'windows'])), coinbase_windows: sec(cb ? cb.windows || [] : [])
      },
      series: {
        brti: {reset: true, last_seq: 0, columns: {seq: col(bench, () => 0), ts: col(bench, p => p.ts_ms), v: col(bench, p => num(p.value)), a: col(bench, p => num(p.avg60))}},
        quotes: {reset: true, last_seq: 0, columns: {seq: col(quotes, () => 0), ts: col(quotes, p => p.ts_ms), ticker: col(quotes, p => p.market_ticker),
          bid: col(quotes, p => num(p.bid_cents)), ask: col(quotes, p => num(p.ask_cents)), bid_size: col(quotes, () => null), ask_size: col(quotes, () => null)}},
        kalshi_trades: {reset: true, last_seq: 0, columns: {seq: col(trades, () => 0), ts: col(trades, t => t.ts_ms), ticker: col(trades, () => m ? m.ticker : ''),
          id: col(trades, t => t.id), yes: col(trades, t => t.yes_price_cents), qty: col(trades, t => t.quantity), taker: col(trades, t => t.taker_side), block: col(trades, t => Boolean(t.is_block))}},
        coinbase_trades: {reset: true, last_seq: 0, columns: {seq: col(cbTrades, () => 0), ts: col(cbTrades, t => t.ts_ms), id: col(cbTrades, t => t.id),
          price: col(cbTrades, t => t.price), size: col(cbTrades, t => t.size_btc), taker: col(cbTrades, t => t.taker_side)}}
      },
      candles: {reset: true, revision: null, oldest: {}, bars: c.candles || [], removed: []}
    };
  }

  /* ---------------- ordered groups (trades per second) ---------------- */
  /* Rows kept in ascending `order`; trades arrive in time order, so a new row is normally appended. */
  /* `index` maps a key to base + position, so dropping rows from the front only removes their keys instead of
   * rebuilding the whole index (it ran on every poll once the Coinbase window was full). */
  class Groups {
    constructor(make) { this.rows = []; this.index = new Map(); this.base = 0; this.make = make; this.rev = 0; }
    pos(key) { const a = this.index.get(key); return a === undefined ? undefined : a - this.base; }
    at(key, order) {
      const i = this.pos(key);
      if (i !== undefined) return this.rows[i];
      const row = this.make(); row.key = key; row.order = order;
      const rows = this.rows;
      if (!rows.length || rows[rows.length - 1].order <= order) { rows.push(row); this.index.set(key, this.base + rows.length - 1); return row; }
      let lo = 0, hi = rows.length;
      while (lo < hi) { const mid = (lo + hi) >> 1; if (rows[mid].order <= order) lo = mid + 1; else hi = mid; }
      rows.splice(lo, 0, row);
      for (let j = lo; j < rows.length; j++) this.index.set(rows[j].key, this.base + j);
      return row;
    }
    dropBefore(order) {
      let n = 0;
      while (n < this.rows.length && this.rows[n].order < order) n++;
      if (!n) return;
      for (let j = 0; j < n; j++) this.index.delete(this.rows[j].key);
      this.rows.splice(0, n);
      this.base += n;
      this.rev++;
    }
  }
  const tapeRow = () => ({second: 0, side: '', count: 0, size: 0, notional: 0, low: Infinity, high: -Infinity, block: false});
  /* One YES-chart marker per second and taker side: price = quantity-weighted mean, low/high = the second's range. */
  const dotRow = () => ({t: 0, price: 0, qty: 0, pq: 0, low: Infinity, high: -Infinity, count: 0, side: ''});
  /* One Kalshi market's trades: per-second tape rows and per second/side/price chart markers. */
  /* `cols` mirrors dots.rows as columns for the YES chart, kept up to date as trades arrive (no copy per poll). */
  const dotCols = () => ({t: [], price: [], qty: [], side: [], low: [], high: [], count: []});
  function kalshiTape() {
    return {tape: new Groups(tapeRow), dots: new Groups(dotRow), cols: dotCols(), totals: {trades: 0, contracts: 0, notional: 0, yes: 0, no: 0}, rev: 0, lastTs: 0};
  }
  function setCol(c, i, d) { c.t[i] = d.t; c.price[i] = d.price; c.qty[i] = d.qty; c.side[i] = d.side; c.low[i] = d.low; c.high[i] = d.high; c.count[i] = d.count; }
  /* `cnt`, `lo` and `hi` describe an aggregated reset row (cnt trades, yes range lo..hi); a raw trade is one trade at `yes`. */
  function addKalshiTrade(k, ts, yes, qty, taker, block, cnt, lo, hi) {
    if (!finite(cnt) || cnt < 1) { cnt = 1; lo = yes; hi = yes; }
    if (!finite(ts) || !finite(qty)) return;
    const second = Math.floor(ts / 1000) * 1000, side = taker === 'yes' ? 'yes' : taker === 'no' ? 'no' : 'unknown';
    const rank = side === 'yes' ? 0 : side === 'no' ? 1 : 2;
    const paid = finite(yes) ? (side === 'no' ? 100 - yes : yes) : null;
    const g = k.tape.at(second + ':' + side, second * 4 + rank);
    g.second = second; g.side = side; g.count += cnt; g.size += qty;
    if (paid !== null) g.notional += qty * paid / 100;
    if (finite(yes)) { if (lo < g.low) g.low = lo; if (hi > g.high) g.high = hi; }
    g.block = g.block || Boolean(block);
    if (finite(yes)) {
      const key = second + ':' + side, before = k.dots.rows.length;
      const d = k.dots.at(key, second * 4 + rank);
      d.t = second / 1000 + 0.5; d.side = side; d.qty += qty; d.pq += qty * yes; d.count += cnt;
      d.price = d.qty > 0 ? d.pq / d.qty : yes;
      if (lo < d.low) d.low = lo;
      if (hi > d.high) d.high = hi;
      const i = k.dots.pos(key), n = k.dots.rows.length;
      if (n > before && i !== n - 1) { k.cols = dotCols(); k.dots.rows.forEach((r, j) => setCol(k.cols, j, r)); }
      else setCol(k.cols, i, d);
    }
    const t = k.totals;
    t.trades += cnt; t.contracts += qty; if (paid !== null) t.notional += qty * paid / 100;
    if (side === 'yes') t.yes += qty; else if (side === 'no') t.no += qty;
    if (ts > k.lastTs) k.lastTs = ts;
    k.rev++;
  }
  function addSpotTrade(k, ts, price, size, taker, cnt, lo, hi) {
    if (!finite(cnt) || cnt < 1) { cnt = 1; lo = price; hi = price; }
    if (!finite(ts) || !finite(size)) return;
    const second = Math.floor(ts / 1000) * 1000, side = taker === 'buy' ? 'buy' : taker === 'sell' ? 'sell' : 'unknown';
    const g = k.tape.at(second + ':' + side, second * 4 + (side === 'buy' ? 0 : side === 'sell' ? 1 : 2));
    g.second = second; g.side = side; g.count += cnt; g.size += size;
    if (finite(price)) { g.notional += size * price; if (lo < g.low) g.low = lo; if (hi > g.high) g.high = hi; }
    if (ts > k.lastTs) k.lastTs = ts;
    k.rev++;
  }
  /* Tape rows of one window, ascending; totals over those rows. */
  function windowRows(groups, startMs, endMs) {
    const rows = groups.rows;
    let lo = 0, hi = rows.length;
    while (lo < hi) { const mid = (lo + hi) >> 1; if (rows[mid].second < startMs) lo = mid + 1; else hi = mid; }
    let end = lo;
    while (end < rows.length && rows[end].second < endMs) end++;
    return {from: lo, to: end};
  }

  /* ---------------- derived series ---------------- */
  /* `win` is the open (ms) of the 15-minute window a point belongs to, null on break and boundary rows;
   * `strikes` maps each window open to the target its distances were computed with. */
  /* distA/distB (meanA/meanB) hold the distances of even/odd windows only, null elsewhere: the chart draws them as
   * two series, so two neighbouring windows never share a line (a one-point gap is narrower than a pixel in 30m). */
  function brtiSeries() { return {key: '', t: [], price: [], mean: [], dist: [], meanDist: [], distA: [], distB: [], meanA: [], meanB: [], win: [], strikes: new Map(), rev: 0, seq: 0, lastTs: null}; }
  const BRTI_COLUMNS = ['t', 'price', 'mean', 'dist', 'meanDist', 'distA', 'distB', 'meanA', 'meanB', 'win'];
  const odd = w => Math.round(w / WINDOW_MS) % 2 === 1;
  /* Writes a point's distances: the combined columns and its own window's parity column; the other parity is null. */
  function setDist(s, i, d, md) {
    s.dist[i] = d; s.meanDist[i] = md;
    const o = s.win[i] !== null && odd(s.win[i]);
    s.distA[i] = s.win[i] === null || o ? null : d; s.distB[i] = o ? d : null;
    s.meanA[i] = s.win[i] === null || o ? null : md; s.meanB[i] = o ? md : null;
  }
  /* Points further apart than this are not joined by a line (a restart or a lost feed). */
  const BREAK_MS = 2000;
  const windowOf = ts => Math.floor(ts / WINDOW_MS) * WINDOW_MS;
  function distOf(v, strike) { return finite(v) && finite(strike) ? v - strike : null; }
  /* v = null is a gap marker; a (the trailing 60 s mean) arrives on top-of-second ticks only, and
   * the other ticks carry `undefined` so the mean line joins its one-second points. Between two points
   * of different windows a boundary row breaks the distance lines and joins the price lines. */
  function pushBrti(s, ts, v, a) {
    if (s.lastTs !== null && ts - s.lastTs > BREAK_MS) {
      s.t.push((s.lastTs + ts) / 2000); s.price.push(null); s.mean.push(null); s.win.push(null); setDist(s, s.t.length - 1, null, null);
    } else if (s.lastTs !== null && windowOf(ts) !== windowOf(s.lastTs)) {
      s.t.push((s.lastTs + ts) / 2000); s.price.push(undefined); s.mean.push(undefined); s.win.push(null); setDist(s, s.t.length - 1, null, null);
    }
    s.lastTs = ts;
    const price = finite(v) ? v : null, w = windowOf(ts), strike = s.strikes.has(w) ? s.strikes.get(w) : null;
    const mean = price === null ? null : finite(a) ? a : undefined;
    s.t.push(ts / 1000); s.price.push(price); s.mean.push(mean); s.win.push(w);
    setDist(s, s.t.length - 1, distOf(price, strike), mean === undefined ? undefined : distOf(mean, strike));
  }
  /* Recomputes the distances of every window whose target changed (a new market, a confirmed strike,
   * Kalshi's settled list arriving, or a target computed from saved ticks). */
  function applyStrikes(s, strikes) {
    let changed = false;
    const opens = new Set([...strikes.keys(), ...s.strikes.keys()]);
    for (const w of opens) {
      const want = strikes.has(w) ? strikes.get(w) : null, had = s.strikes.has(w) ? s.strikes.get(w) : null;
      if (want === had) continue;
      changed = true;
      if (want === null) s.strikes.delete(w); else s.strikes.set(w, want);
      for (let i = lowerBound(s.t, w / 1000); i < s.t.length && s.t[i] < (w + WINDOW_MS) / 1000; i++) {
        if (s.win[i] !== w) continue;
        setDist(s, i, distOf(s.price[i], want), s.mean[i] === undefined ? undefined : distOf(s.mean[i], want));
      }
    }
    if (changed) s.rev++;
  }

  /* ---------------- settlement from one-second BRTI ticks ---------------- */
  /* Mean of the one-second ticks in [closeMs − 60 s, closeMs), rounded half-up to `decimals`
   * (the rule Kalshi's expiration_value follows; see CONTRACT.md benchmark.settlement). */
  function settlementFrom(series, closeMs, decimals = 2) {
    if (!series || !series.ts) return null;
    const start = closeMs - 60000;
    let count = 0, sum = 0;
    for (let i = lowerBound(series.ts, start); i < series.ts.length && series.ts[i] < closeMs; i++) {
      const ts = series.ts[i], v = series.v[i];
      if (ts % 1000 === 0 && finite(v)) { count++; sum += Math.round(v * 1e8); }
    }
    if (count !== 60) return null;
    // Exact integer half-up rounding: sum is in 1e-8 USD and stays below 2^53.
    const unit = 10 ** (8 - decimals) * count, n = 2 * sum + unit;
    return (n - (n % (2 * unit))) / (2 * unit) / 10 ** decimals;
  }
  function resultOf(settled, target, type) {
    if (!finite(settled) || !finite(target)) return null;
    const yes = type === 'greater' ? settled > target : type === 'less' ? settled < target : type === 'less_or_equal' ? settled <= target : settled >= target;
    return yes ? 'yes' : 'no';
  }

  /* ---------------- model ---------------- */
  const sourceText = {kalshi: 'Kalshi book / trades', brti: 'CF BRTI', coinbase: 'Coinbase BTC-USD book', kraken: 'Kraken BTC/USD', metadata: 'Kalshi market data'};
  /* Status-bar groups. Ids not listed fall to a group by name, else Other. */
  const FEED_GROUPS = [
    {id: 'kalshi', label: 'Kalshi', ids: ['kalshi', 'metadata']},
    {id: 'brti', label: 'BRTI venues', ids: ['brti', 'coinbase', 'kraken', 'bitstamp', 'gemini', 'lmax', 'bullish', 'cryptocom', 'coinbase-trades', 'kraken-trades', 'kraken-bars']},
    {id: 'spot', label: 'Other spot', ids: ['binance_spot']},
    {id: 'derivs', label: 'Derivatives', ids: ['binance_futures', 'bybit', 'okx', 'hyperliquid', 'kraken_futures', 'cryptocom_perp', 'deribit_iv', 'deribit']},
    {id: 'macro', label: 'Macro', ids: ['hyperliquid_xyz', 'kraken_fx']}
  ];
  function feedGroup(id) {
    for (const g of FEED_GROUPS) if (g.ids.includes(id)) return g.id;
    const s = String(id || '');
    if (/^kalshi|^cf_|cfbench|pyth/.test(s)) return 'kalshi';
    if (/fx|xyz|macro|nyse|calendar/.test(s)) return 'macro';
    if (/perp|futures|deribit|bybit|okx|hyperliquid|funding|liquid/.test(s)) return 'derivs';
    if (/binance/.test(s)) return 'spot';
    return 'other';
  }
  const bpOf = (v, ref) => (finite(v) && finite(ref) && ref !== 0 ? (v - ref) / ref * 10000 : null);
  /* The BRTI value at or before ts (ms), from the 5 Hz series, if it is at most 2 s older. */
  function brtiAt(series, ts) {
    if (!series || !series.ts || !series.ts.length) return null;
    let i = lowerBound(series.ts, ts + 1) - 1;
    while (i >= 0 && !finite(series.v[i]) && ts - series.ts[i] <= 2000) i--;
    return i >= 0 && finite(series.v[i]) && ts - series.ts[i] <= 2000 ? series.v[i] : null;
  }

  class Store {
    constructor() {
      this.state = emptyState();
      this.nowMs = null;
      this.brti = brtiSeries();
      this.kalshi = new Map();
      this.spot = kalshiTape();
      this.candleCache = {};
      this.devCache = null;
      this.targets = new Map();
      this.computedTargets = new Map();
      this.listed = new Set();
      this.quoteWindows = {key: '', opens: new Set()};
      this.quoteSeries = {key: '', t: [], bid: [], ask: [], mid: []};
      this.buckets = {yes: new Float64Array(0), no: new Float64Array(0)};
    }
    marketNow() {
      const s = this.state.sections, m = s.market || null, now = this.nowMs;
      const current = Boolean(m && m.selection_state === 'current' && finite(now) && finite(m.open_ms) && finite(m.close_ms) && now >= m.open_ms && now < m.close_ms);
      let strike = current ? positive(m && m.strike) : null, computedHere = false;
      // A market that binds before the backend has its strike (the first one after a pause or a start): the
      // settlement of the window before it from the saved one-second ticks, the rule Kalshi's floor_strike follows.
      if (current && strike === null) {
        strike = this.computedTarget(m.open_ms, finite(m.strike_decimals) ? m.strike_decimals : 2);
        computedHere = strike !== null;
      }
      return {m, current, strike, computedHere};
    }
    /* The [w − 60 s, w) settlement from the one-second ticks, kept once it is complete. */
    computedTarget(w, decimals) {
      let v = this.computedTargets.get(w);
      if (v === undefined) {
        v = settlementFrom(this.state.series.brti, w, decimals);
        if (v !== null) this.computedTargets.set(w, v);
      }
      return v === undefined ? null : v;
    }
    /* Opens (ms) of the windows Kalshi listed: the bound market, the market that closed before it, the settled list,
     * and every window holding a quote sample with a bid or an ask (the backend samples a book only while the bound
     * market is open, and the quotes come back from disk after a restart). */
    listedOpens() {
      const s = this.state.sections, out = new Set(), m = s.market, p = s.previous_market;
      if (m && finite(m.open_ms)) out.add(m.open_ms);
      if (p && finite(p.close_ms)) out.add(p.close_ms - WINDOW_MS);
      for (const w of this.settledList()) if (finite(w.open_ms)) out.add(w.open_ms);
      const q = this.state.series.quotes;
      if (q && q.ts) {
        const key = q.last_seq + ':' + q.ts.length + ':' + q.ts[0];
        if (key !== this.quoteWindows.key) {
          const opens = new Set();
          for (let i = 0; i < q.ts.length; i++) if (finite(q.bid[i]) || finite(q.ask[i])) opens.add(windowOf(q.ts[i]));
          this.quoteWindows = {key, opens};
        }
        for (const w of this.quoteWindows.opens) out.add(w);
      }
      return out;
    }
    settledList() {
      const pw = this.state.sections.previous_windows;
      return pw && Array.isArray(pw.windows) ? pw.windows : [];
    }
    /* Kalshi's expiration_value of the window closing at `close`, else the target of the window opening there when
     * Kalshi listed it, else the settlement computed from the one-second ticks. */
    settlementAt(close, decimals) {
      const p = this.state.sections.previous_market;
      if (p && p.close_ms === close && positive(p.expiration_value) !== null) return p.expiration_value;
      const w = this.settledList().find(x => x.close_ms === close);
      if (w && positive(w.settlement) !== null) return w.settlement;
      const next = this.targets.get(close);
      if (next) return next.strike;
      return this.computedTarget(close, decimals);
    }
    /* Applies one get_delta reply: the contract reducer, then the derived series and tapes. */
    ingest(r) {
      apply(this.state, r);
      this.nowMs = r.now_ms;
      const S = this.state.series, R = r.series || {};
      // BRTI 5 Hz line; each point against the target of its own window
      if (R.brti || r.full) {
        const src = S.brti || {ts: [], v: [], a: []};
        if (r.full || (R.brti && R.brti.reset)) {
          const strikes = this.brti.strikes;
          this.brti = brtiSeries(); this.brti.strikes = strikes;
          for (let i = 0; i < src.ts.length; i++) pushBrti(this.brti, src.ts[i], src.v[i], src.a[i]);
        } else {
          const c = R.brti.columns;
          for (let i = 0; i < c.ts.length; i++) pushBrti(this.brti, c.ts[i], c.v[i], c.a ? c.a[i] : null);
        }
      }
      this.targets = this.windowTargets();
      const strikes = new Map();
      for (const [w, x] of this.targets) strikes.set(w, x.strike);
      applyStrikes(this.brti, strikes);
      // Kalshi trades, per market
      if (R.kalshi_trades || r.full) {
        const reset = r.full || (R.kalshi_trades && R.kalshi_trades.reset);
        const c = reset ? S.kalshi_trades : R.kalshi_trades.columns;
        if (reset) this.kalshi.clear();
        if (c && c.ts) for (let i = 0; i < c.ts.length; i++) {
          const ticker = c.ticker[i] || '';
          let k = this.kalshi.get(ticker);
          if (!k) { k = kalshiTape(); this.kalshi.set(ticker, k); }
          const agg = reset && c.count && c.low && c.high;
          addKalshiTrade(k, c.ts[i], c.yes[i], c.qty[i], c.taker[i], c.block[i], agg ? c.count[i] : 1, agg ? c.low[i] : c.yes[i], agg ? c.high[i] : c.yes[i]);
        }
      }
      // Coinbase trades
      if (R.coinbase_trades || r.full) {
        const reset = r.full || (R.coinbase_trades && R.coinbase_trades.reset);
        const c = reset ? S.coinbase_trades : R.coinbase_trades.columns;
        if (reset) this.spot = kalshiTape();
        if (c && c.ts) {
          const agg = reset && c.count && c.low && c.high;
          for (let i = 0; i < c.ts.length; i++) addSpotTrade(this.spot, c.ts[i], c.price[i], c.size[i], c.taker[i], agg ? c.count[i] : 1, agg ? c.low[i] : c.price[i], agg ? c.high[i] : c.price[i]);
        }
      }
      this.prune();
      return this;
    }
    prune() {
      const now = this.nowMs;
      trim(this.state, now);
      const s = this.brti, n = lowerBound(s.t, (now - KEEP_MS.brti) / 1000);
      if (trimDue(n, s.t.length)) for (const k of BRTI_COLUMNS) s[k].splice(0, n);
      for (const w of this.computedTargets.keys()) if (w < now - 2 * HISTORY_MS) this.computedTargets.delete(w);
      // Same batching for the Coinbase tape: rows leave once a minute of them is older than the window.
      const spotCut = (now - KEEP_MS.coinbase_trades) * 4, rows = this.spot.tape.rows;
      if (rows.length && rows[0].order < spotCut - 240000) this.spot.tape.dropBefore(spotCut);
      const {m} = this.marketNow();
      const keep = m ? m.ticker : null;
      for (const [ticker, k] of this.kalshi) if (ticker !== keep && k.lastTs < now - KALSHI_GROUPS_KEEP_MS) this.kalshi.delete(ticker);
    }
    /* YES quotes of every market in the quotes series, oldest first; a null row separates two markets so
     * each contract's path ends at its close instead of joining the next one. */
    quotes() {
      const q = this.state.series.quotes;
      const key = q ? q.last_seq + ':' + q.ts.length + ':' + q.ts[0] : '0';
      if (key === this.quoteSeries.key) return this.quoteSeries;
      // `odd` alternates per market, so the chart draws neighbouring contracts as separate series.
      const t = [], bid = [], ask = [], mid = [], odd = [];
      let last = null, parity = false;
      if (q) for (let i = 0; i < q.ts.length; i++) {
        const b = num(q.bid[i]), a = num(q.ask[i]);
        if (last !== null && q.ticker[i] !== last) { t.push((q.ts[i] - 1) / 1000); bid.push(null); ask.push(null); mid.push(null); odd.push(null); parity = !parity; }
        last = q.ticker[i];
        t.push(q.ts[i] / 1000); bid.push(b); ask.push(a); mid.push(b !== null && a !== null ? (b + a) / 2 : null); odd.push(parity);
      }
      const split = (arr, want) => arr.map((v, i) => (odd[i] === want ? v : null));
      this.quoteSeries = {key, t, bid, ask, mid, bidA: split(bid, false), bidB: split(bid, true), askA: split(ask, false), askB: split(ask, true), midA: split(mid, false), midB: split(mid, true)};
      return this.quoteSeries;
    }
    /* Kalshi contracts per bucket of w seconds over [x0, x1] (seconds), YES and NO takers apart, every market
     * held. Buckets start on multiples of w; the arrays are reused between calls. */
    tradeBuckets(x0, x1, w) {
      const start = Math.floor(x0 / w) * w, n = Math.max(0, Math.ceil((x1 - start) / w) + 1);
      if (this.buckets.yes.length < n) this.buckets = {yes: new Float64Array(n * 2), no: new Float64Array(n * 2)};
      const yes = this.buckets.yes, no = this.buckets.no;
      yes.fill(0, 0, n); no.fill(0, 0, n);
      for (const k of this.kalshi.values()) {
        const c = k.cols;
        for (let i = lowerBound(c.t, start); i < c.t.length && c.t[i] <= x1 + w; i++) {
          const b = Math.floor((c.t[i] - start) / w);
          if (b < 0 || b >= n) continue;
          if (c.side[i] === 'yes') yes[b] += c.qty[i]; else if (c.side[i] === 'no') no[b] += c.qty[i];
        }
      }
      return {start, w, n, yes, no};
    }
    /* The target of each 15-minute window Kalshi listed: Kalshi's strike (the bound market, the market that just
     * closed, the settled list), else the previous window's settlement from Kalshi (the next target is the previous
     * expiration_value), else that settlement computed from the saved one-second ticks. A window Kalshi never listed
     * (the weekly pause, an outage) has none. */
    windowTargets() {
      const s = this.state.sections, out = new Map(), now = this.nowMs, listed = this.listedOpens();
      this.listed = listed;
      const set = (w, strike, from) => { if (finite(w) && listed.has(w) && positive(strike) !== null && !out.has(w)) out.set(w, {strike, from}); };
      const {m, strike, computedHere} = this.marketNow();
      if (m && strike !== null) set(m.open_ms, strike, computedHere || m.strike_source === 'computed' ? 'computed' : 'kalshi');
      const p = s.previous_market, list = this.settledList();
      if (p) set(p.close_ms - WINDOW_MS, p.strike, 'kalshi');
      for (const w of list) set(w.open_ms, w.strike, 'kalshi');
      if (p) set(p.close_ms, p.expiration_value, 'settlement');
      for (const w of list) set(w.close_ms, w.settlement, 'settlement');
      const b = this.state.series.brti;
      if (b && b.ts && b.ts.length && finite(now)) {
        const decimals = m && finite(m.strike_decimals) ? m.strike_decimals : 2, first = windowOf(b.ts[0]);
        for (const w of listed) {
          if (out.has(w) || w < first || w > now) continue;
          const v = this.computedTarget(w, decimals);
          if (v !== null) set(w, v, 'computed');
        }
      }
      return out;
    }
    /* The 15-minute windows of the last 31 minutes with their targets, settlements and halfway ticks; a window Kalshi
     * never listed carries none of them. */
    windows(m, landmarks) {
      const now = this.nowMs, out = [];
      if (!finite(now)) return out;
      const lm = landmarks || {}, series = this.state.series.brti, decimals = m && finite(m.strike_decimals) ? m.strike_decimals : 2;
      for (let w = windowOf(now - HISTORY_MS - 60_000); w <= windowOf(now); w += WINDOW_MS) {
        const listed = this.listed.has(w), t = listed ? this.targets.get(w) : null;
        let halfway = null;
        if (listed) {
          const mark = [lm.current, lm.previous].find(x => x && x.open_ms === w);
          if (mark && mark.halfway && finite(mark.halfway.brti)) halfway = {brti: mark.halfway.brti, ms: mark.halfway.tick_ms};
          else if (w + 450_000 <= now) { const v = brtiAt(series, w + 450_000); if (v !== null) halfway = {brti: v, ms: w + 450_000}; }
        }
        out.push({open: w, close: w + WINDOW_MS, listed, strike: t ? t.strike : null, strikeFrom: t ? t.from : null,
          settled: listed && w + WINDOW_MS <= now ? this.settlementAt(w + WINDOW_MS, decimals) : null, halfway});
      }
      return out;
    }
    /* Bars of one candle source per grid, ascending, with a change key per grid. */
    candles(source = 'kraken') {
      const part = CANDLE_PARTS[source] || 'candles';
      const p = part === 'candles' ? {bars: this.state.candles, revision: this.state.revision} : this.state.parts[part];
      const cache = this.candleCache[source];
      if (cache && cache.rev === p.revision && cache.bars === p.bars && cache.size === p.bars.size) return cache;
      const sets = {60: [], 300: [], 900: []}, keys = {};
      for (const c of p.bars.values()) if (sets[c.interval_seconds]) sets[c.interval_seconds].push(c);
      for (const k of Object.keys(sets)) {
        const rows = sets[k].sort((a, b) => a.start_ms - b.start_ms), last = rows[rows.length - 1];
        keys[k] = [source, p.revision, rows.length, rows[0] && rows[0].start_ms, last && last.start_ms, last && last.close, last && last.volume_btc, last && last.complete].join(':');
      }
      this.candleCache[source] = {rev: p.revision, bars: p.bars, size: p.bars.size, sets, keys};
      return this.candleCache[source];
    }
    /* Which candle sources this backend sends: Kraken always (version 1), BRTI and Coinbase once their part has arrived. */
    candleSources() {
      const st = this.state;
      return {kraken: true, brti: Boolean(st.parts.candles_brti.seen), coinbase: Boolean(st.parts.candles_coinbase.seen)};
    }
    feeds() {
      const s = this.state.sections, out = [];
      // Round 3 moves the clocks into `source_clocks` {id: [source_ms, received_ms]}; older backends keep them on the rows.
      const clocks = s.source_clocks && typeof s.source_clocks === 'object' ? s.source_clocks : null;
      for (const src of s.sources || []) {
        const c = clocks ? clocks[src.id] : null;
        const sourceMs = clocks ? num(c && c[0]) : num(src.source_ms), receivedMs = clocks ? num(c && c[1]) : num(src.received_ms);
        out.push({id: src.id, label: sourceText[src.id] || src.label, state: src.state, sourceMs, receivedMs});
      }
      const c = s.context || {}, cb = s.coinbase || null;
      if (cb) out.push({id: 'coinbase-trades', label: 'Coinbase trades', state: cb.flow && cb.flow.complete ? 'live' : cb.flow && finite(cb.flow.received_ms) ? 'partial' : 'unavailable',
        sourceMs: null, receivedMs: num(cb.flow && cb.flow.received_ms)});
      if (c.bitstamp) out.push({id: 'bitstamp', label: 'Bitstamp BTC/USD', state: c.bitstamp.state, sourceMs: num(c.bitstamp.source_ms), receivedMs: num(c.bitstamp.received_ms)});
      if (c.candle_source) out.push({id: 'kraken-bars', label: 'Kraken bars', state: c.candle_source.state, sourceMs: num(c.candle_source.source_ms), receivedMs: num(c.candle_source.received_ms)});
      if (c.spot_flow) out.push({id: 'kraken-trades', label: 'Kraken trades', state: c.spot_flow.complete ? 'live' : finite(c.spot_flow.received_ms) ? 'partial' : 'unavailable', sourceMs: null, receivedMs: num(c.spot_flow.received_ms)});
      if (c.derivative) out.push({id: 'deribit', label: 'Deribit perpetual', state: c.derivative.state, sourceMs: num(c.derivative.source_ms), receivedMs: num(c.derivative.received_ms)});
      for (const f of out) f.group = feedGroup(f.id);
      return out;
    }
    venues(brtiValue, brtiLive) {
      const s = this.state.sections, out = [];
      const src = id => (s.sources || []).find(x => x.id === id);
      const cb = s.coinbase || null, cs = src('coinbase');
      // Round 2: all seven constituents from the `constituents` section, Coinbase sizes from the Coinbase book.
      const k = s.constituents;
      if (k && Array.isArray(k.venues) && k.venues.length) {
        for (const v of k.venues) {
          const live = v.state === 'live' && finite(v.bid) && finite(v.ask);
          const sized = v.venue === 'coinbase' && cb && cb.book_synced;
          out.push({id: v.venue, label: VENUE_LABEL[v.venue] || v.label || v.venue, state: v.state || 'unavailable',
            bid: live ? v.bid : null, ask: live ? v.ask : null, mid: live ? num(v.mid) : null,
            bidSize: live && sized ? num(cb.bid_size_btc) : null, askSize: live && sized ? num(cb.ask_size_btc) : null,
            diff: live ? num(v.mid_minus_brti_usd) : null, diffBp: live ? num(v.mid_minus_brti_bp) : null,
            fromMedianPct: num(v.from_median_pct), inMedian: Boolean(v.in_median), spreadBp: num(v.spread_bp),
            sourceAgeMs: num(v.source_age_ms), receiptAgeMs: num(v.receipt_age_ms)});
        }
        return out;
      }
      if (cb || cs) {
        const live = Boolean(cs && cs.state === 'live' && cb && cb.book_synced && finite(cb.bid) && finite(cb.ask));
        out.push({id: 'coinbase', label: 'Coinbase', state: live ? 'live' : cb && !cb.book_synced ? 'resyncing' : cs ? cs.state : 'unavailable',
          bid: live ? cb.bid : null, ask: live ? cb.ask : null, bidSize: live ? num(cb.bid_size_btc) : null, askSize: live ? num(cb.ask_size_btc) : null,
          diff: live ? (finite(cs.difference_from_brti) ? cs.difference_from_brti : null) : null});
      }
      const kr = src('kraken');
      if (kr) out.push({id: 'kraken', label: 'Kraken', state: kr.state, bid: num(kr.bid), ask: num(kr.ask), bidSize: null, askSize: null, diff: num(kr.difference_from_brti)});
      const bs = s.context && s.context.bitstamp;
      if (bs) {
        const ok = bs.state === 'live' && finite(bs.bid) && finite(bs.ask);
        out.push({id: 'bitstamp', label: 'Bitstamp', state: bs.state, bid: num(bs.bid), ask: num(bs.ask), bidSize: null, askSize: null,
          diff: ok && brtiLive && finite(brtiValue) ? (bs.bid + bs.ask) / 2 - brtiValue : null});
      }
      return out;
    }
    /* Each constituent's mid − BRTI in bp per one-second sample of the `venues` series, the max − min of those
     * mids in bp, Binance BTCUSDT × USDT/USD − BRTI in bp and the Coinbase premium, from the `premium` series.
     * Times in seconds. Rebuilt when either series advances. */
    deviations() {
      const S = this.state.series, v = S.venues, p = S.premium, b = S.brti;
      // Keyed on the one-second series only, so it is rebuilt once a second rather than on every BRTI tick.
      const key = [v ? v.last_seq + ':' + v.ts.length : 0, p ? p.last_seq + ':' + p.ts.length : 0].join('|');
      if (this.devCache && this.devCache.key === key) return this.devCache;
      const t = [], spread = [], byVenue = Object.fromEntries(VENUES.map(id => [id, []]));
      if (v && v.ts) {
        let i = 0;
        while (i < v.ts.length) {
          const ts = v.ts[i], ref = brtiAt(b, ts);
          let j = i, lo = Infinity, hi = -Infinity;
          const row = {};
          for (; j < v.ts.length && v.ts[j] === ts; j++) {
            const bid = v.bid[j], ask = v.ask[j];
            if (!finite(bid) || !finite(ask)) continue;
            const mid = (bid + ask) / 2;
            row[v.venue[j]] = mid;
            if (mid < lo) lo = mid;
            if (mid > hi) hi = mid;
          }
          t.push(ts / 1000);
          for (const id of VENUES) byVenue[id].push(finite(row[id]) ? bpOf(row[id], ref) : null);
          spread.push(hi >= lo && finite(ref) ? (hi - lo) / ref * 10000 : null);
          i = j;
        }
      }
      const pt = [], premium = [], binance = [];
      if (p && p.ts) for (let i = 0; i < p.ts.length; i++) {
        pt.push(p.ts[i] / 1000);
        premium.push(num(p.bp[i]));
        binance.push(bpOf(num(p.binance_usd[i]), brtiAt(b, p.ts[i])));
      }
      this.devCache = {key, t, byVenue, spread, premium: {t: pt, bp: premium, binance}};
      return this.devCache;
    }
    /* The sd of the 15-minute move from three sources (time of day, realized, implied), and the distance in units
     * of that sd scaled to the time left (CONTRACT.md `time_of_day.sd_15m`, `volatility`, `implied_vol`). */
    typical(m, current, bound = null) {
      const s = this.state.sections, tod = s.time_of_day || null, vol = s.volatility || null, iv = s.implied_vol || null;
      const d = (vol && vol.distance) || {};
      const live = current && finite(d.distance_bp) && finite(d.time_factor);
      const norm = o => (live && o && finite(o.normalized) ? o.normalized : null);
      const ivBp = iv && iv.state === 'live' ? num(iv.dvol_implied_15m_bp) : null;
      const atmBp = iv && iv.state === 'live' && iv.atm ? num(iv.atm.implied_15m_bp) : null;
      const strike = bound !== null ? bound : m ? positive(m.strike) : null;
      return {
        utcBlock: tod ? tod.utc_block : null, utcHour: tod ? tod.utc_hour : null, dayType: tod ? tod.day_type : null,
        block: tod ? tod.typical_block || null : null, hour: tod ? tod.typical_hour || null : null,
        sdBp: tod && tod.sd_15m ? num(tod.sd_15m.sd_bp) : null, sdN: tod && tod.sd_15m ? num(tod.sd_15m.n) : null,
        sdBlock: tod && tod.sd_15m ? tod.sd_15m.utc_block : null, sdDayType: tod && tod.sd_15m ? tod.sd_15m.day_type : null,
        rv15: vol ? vol.rv_15m || null : null, rv60: vol ? vol.rv_60m || null : null,
        rv15Bp: vol && vol.rv_15m ? num(vol.rv_15m.bp_15m) : null, rv60Bp: vol && vol.rv_60m ? num(vol.rv_60m.bp_15m) : null,
        impliedBp: ivBp, atmBp,
        distanceBp: live ? d.distance_bp : null, timeFactor: live ? d.time_factor : null, secondsLeft: live ? num(d.seconds_left) : null,
        normStatic: norm(d.static_sd), normRv15: norm(d.rv_15m), normRv60: norm(d.rv_60m),
        normImplied: live && finite(ivBp) && ivBp > 0 && d.time_factor > 0 ? d.distance_bp / (ivBp * d.time_factor) : null,
        usdPerBp: strike !== null ? strike / 10000 : null
      };
    }
    /* The newest window Kalshi listed that has closed: the window before the bound market, or the bound market's own
     * window once it has closed; through a pause or an outage, the last window Kalshi listed. Values Kalshi has not
     * posted yet come from the bound strike or the saved one-second ticks and are marked computed. */
    previous(m, current) {
      const s = this.state.sections, p = s.previous_market || null, now = this.nowMs, list = this.settledList();
      const type = m ? m.strike_type : null, decimals = m && finite(m.strike_decimals) ? m.strike_decimals : 2;
      const fromList = w => ({window: [w.open_ms, w.close_ms], ticker: w.ticker, target: w.strike, targetComputed: false, settled: w.settlement, settledComputed: false,
        result: w.result || resultOf(w.settlement, w.strike, type), resultComputed: !w.result, status: w.status || null});
      const fromPrevious = () => {
        // The bound market's strike is the previous window's settlement value.
        const fromMarket = m && current && positive(m.strike) !== null && p.close_ms === m.open_ms;
        let settled = num(p.expiration_value), settledComputed = false;
        if (settled === null && fromMarket) { settled = m.strike; settledComputed = m.strike_source === 'computed'; }
        if (settled === null && finite(p.computed_expiration_value)) { settled = p.computed_expiration_value; settledComputed = true; }
        const target = num(p.strike);
        const result = p.result || resultOf(settled, target, type);
        return {window: [p.close_ms - WINDOW_MS, p.close_ms], ticker: p.ticker, target, targetComputed: false, settled, settledComputed,
          result, resultComputed: !p.result && result !== null, status: p.status};
      };
      const listed = w => (w ? finite(w.settlement) && finite(w.strike) : false);
      // The close of the window wanted: the bound market's open, or its close once it has closed.
      const closed = m && finite(m.close_ms) && finite(now) && now >= m.close_ms;
      const close = m && finite(m.open_ms) ? (closed ? m.close_ms : m.open_ms) : null;
      if (close !== null) {
        if (p && p.close_ms === close) return fromPrevious();
        const lw = list.find(w => w.close_ms === close);
        if (listed(lw)) return fromList(lw);
        if (this.listed.has(close - WINDOW_MS)) {
          const open = close - WINDOW_MS;
          let settled, settledComputed;
          if (!closed && current && positive(m.strike) !== null) { settled = m.strike; settledComputed = m.strike_source === 'computed'; }
          else { settled = settlementFrom(this.state.series.brti, close, decimals); settledComputed = settled !== null; }
          let target = closed ? positive(m.strike) : null, targetComputed = false;
          if (target === null) { target = settlementFrom(this.state.series.brti, open, decimals); targetComputed = target !== null; }
          const result = resultOf(settled, target, type);
          return {window: [open, close], ticker: closed ? m.ticker : null, target, targetComputed, settled, settledComputed, result, resultComputed: result !== null, status: null};
        }
      }
      // Kalshi listed no market for that window: the newest listed window that has closed before it.
      const limit = close !== null ? close : now;
      let best = null;
      for (const w of list) if (listed(w) && w.close_ms <= limit && (!best || w.close_ms > best.close_ms)) best = w;
      if (p && p.close_ms <= limit && (!best || p.close_ms > best.close_ms)) return fromPrevious();
      return best ? fromList(best) : null;
    }
    tapes(m, current) {
      const ticker = m ? m.ticker : null;
      const k = (ticker && this.kalshi.get(ticker)) || kalshiTape();
      const winStart = Math.floor(this.nowMs / WINDOW_MS) * WINDOW_MS;
      const spotRange = windowRows(this.spot.tape, winStart, winStart + WINDOW_MS);
      let spotTotals = {trades: 0, size: 0, notional: 0, buy: 0, sell: 0};
      for (let i = spotRange.from; i < spotRange.to; i++) {
        const g = this.spot.tape.rows[i];
        spotTotals.trades += g.count; spotTotals.size += g.size; spotTotals.notional += g.notional;
        if (g.side === 'buy') spotTotals.buy += g.size; else if (g.side === 'sell') spotTotals.sell += g.size;
      }
      return {
        kalshi: {rev: ticker + ':' + k.rev + ':' + k.tape.rev, rows: k.tape.rows, from: 0, to: k.tape.rows.length, totals: k.totals, ticker, live: current},
        coinbase: {rev: winStart + ':' + this.spot.rev + ':' + this.spot.tape.rev, rows: this.spot.tape.rows, from: spotRange.from, to: spotRange.to, totals: spotTotals, windowStart: winStart}
      };
    }
    /* Counts of everything this store holds, for the QA report (memory soaks). */
    sizes() {
      const series = {};
      for (const [k, v] of Object.entries(this.state.series)) series[k] = v.ts ? v.ts.length : 0;
      let tapeRows = 0, dotRows = 0;
      for (const k of this.kalshi.values()) { tapeRows += k.tape.rows.length; dotRows += k.dots.rows.length; }
      const parts = {};
      for (const [k, p] of Object.entries(this.state.parts)) parts[k] = p.bars.size;
      return {series, brtiLine: this.brti.t.length, kalshiMarkets: this.kalshi.size, kalshiTapeRows: tapeRows, kalshiDotRows: dotRows,
        spotTapeRows: this.spot.tape.rows.length, candles: this.state.candles.size, candleParts: parts,
        deviationPoints: this.devCache ? this.devCache.t.length : 0, sections: Object.keys(this.state.sections).length};
    }
    model() {
      const s = this.state.sections, {m, current, strike, computedHere} = this.marketNow();
      const clock = s.clock || {}, b = s.benchmark || {}, bh = s.benchmark_horizons || {}, q = s.quotes || {}, c = s.context || {}, ch = s.context_horizons || {};
      const strikeState = strike === null ? 'missing' : computedHere || m.strike_source === 'computed' ? 'computed' : 'confirmed';
      const bs = this.brti;
      bs.key = [bs.t.length, bs.t[0], bs.t[bs.t.length - 1], bs.price[bs.price.length - 1], bs.rev, this.state.series.brti && this.state.series.brti.last_seq].join(':');
      const brtiLive = b.state === 'live';
      const candles = this.candles('kraken');
      // The newest BRTI point: the hero, the chart's last point and tag and the Strip all show it.
      let li = bs.price.length - 1;
      while (li >= 0 && !finite(bs.price[li])) li--;
      const lastV = li >= 0 ? bs.price[li] : num(b.value), lastTs = li >= 0 ? Math.round(bs.t[li] * 1000) : num(b.source_ms);
      const lastDist = current && strike !== null && finite(lastV) ? lastV - strike : null;
      return {
        nowMs: this.nowMs,
        current,
        tradable: current && Boolean(m && m.event_ticker && ['active', 'open'].includes(m.status)),
        versions: this.state.versions,
        sections: s,
        market: m && {
          ticker: m.ticker, eventTicker: m.event_ticker, title: m.title, openMs: m.open_ms, closeMs: m.close_ms,
          remainingMs: num(clock.remaining_ms), elapsed: num(clock.elapsed_fraction), status: m.status, selection: m.selection_state,
          strike, strikeState, strikeType: m.strike_type, strikeDecimals: num(m.strike_decimals),
          volume: num(m.volume), openInterest: num(m.open_interest), volumeSource: m.volume_source, openInterestSource: m.open_interest_source
        },
        brti: {
          value: lastV, state: b.state || 'unavailable', channel: b.channel || null, sourceMs: lastTs, receivedMs: num(b.received_ms),
          distance: lastDist, distanceBps: lastDist !== null ? lastDist / strike * 10000 : null,
          trailing: b.trailing || null, finalMinute: b.final_minute || null, settlement: b.settlement || null,
          delta10: num(b.delta_10s), delta30: num(b.delta_30s), delta60: num(b.delta_60s), range60: b.range_60s || null,
          horizons: bh.horizons || [], path: bh.target_path || null
        },
        quotes: {
          yesBid: num(q.yes_bid_cents), yesAsk: num(q.yes_ask_cents), noBid: num(q.no_bid_cents), noAsk: num(q.no_ask_cents),
          yesBidSize: num(q.yes_bid_size), yesAskSize: num(q.yes_ask_size), noBidSize: num(q.no_bid_size), noAskSize: num(q.no_ask_size),
          spread: num(q.spread_cents), valid: Boolean(q.valid), receivedMs: num(q.last_received_ms)
        },
        book: s.book || {bids: [], asks: [], synced: false},
        flow: s.flow || {},
        micro: s.microstructure || {},
        series: {brti: bs, quotes: this.quotes()},
        windows: this.windows(m, s.landmarks),
        tradeBuckets: (x0, x1, w) => this.tradeBuckets(x0, x1, w),
        tape: this.tapes(m, current),
        candles: candles.sets,
        candleKeys: candles.keys,
        venues: this.venues(lastV, brtiLive),
        coinbase: {view: s.coinbase || null, windows: s.coinbase_windows || []},
        feeds: this.feeds(),
        context: {horizons: ch.horizons || [], deviation: ch.deviation || null, spotFlow: c.spot_flow || null, derivative: c.derivative || null},
        previous: this.previous(m, current),
        rollover: s.rollover || null,
        typical: this.typical(m, current, strike),
        landmarks: s.landmarks || null,
        calendar: s.calendar || null,
        countdown: s.calendar_countdown || null,
        candleSources: this.candleSources(),
        candlesOf: source => this.candles(source),
        deviations: () => this.deviations(),
        liquidations: this.state.series.liquidations || null
      };
    }
  }

  /* ---------------- transfer measurement (QA runs only) ---------------- */
  function meter(windowMs = 60000) {
    const items = [];
    let total = 0, replies = 0, first = null, max = 0;
    return {
      add(at, bytes) {
        replies++; total += bytes; if (first === null) first = {at, bytes}; if (bytes > max) max = bytes;
        items.push([at, bytes]);
        while (items.length && items[0][0] < at - windowMs) items.shift();
      },
      read(at) {
        const recent = items.filter(x => x[0] >= at - windowMs && (!first || x[0] !== first.at));
        const span = recent.length > 1 ? (recent[recent.length - 1][0] - recent[0][0]) / 1000 : 0;
        const bytes = recent.reduce((a, x) => a + x[1], 0);
        return {windowMs, replies: recent.length, bytes, spanS: Math.round(span * 10) / 10, bytesPerSecond: span > 0 ? Math.round(bytes / span) : null,
          firstReplyBytes: first ? first.bytes : null, maxReplyBytes: max, totalReplies: replies, totalBytes: total};
      }
    };
  }

  /* Polls the host. handlers.data(model) on each timely reply; handlers.unavailable(state, message)
   * when a reply is late ('stale') or fails ('unavailable'). */
  function createFeed(handlers, options = {}) {
    let closed = false, timer = 0, watchdog = 0, model = null, lastGoodAt = null, availability = 'connecting', fellBack = false, replies = 0;
    const store = new Store();
    const startedAt = performance.now();
    const measure = options.measure ? meter() : null;
    function down(state, message) {
      if (availability === state) return;
      availability = state;
      handlers.unavailable(state, message);
    }
    async function poll() {
      const started = performance.now();
      try {
        let r;
        try {
          r = await invoke('get_delta', {request: cursor(store.state)});
          if (!r || r.contract !== 1) throw new Error('Unsupported contract');
        } catch (error) {
          // One snapshot, so the window shows data while get_delta is unavailable.
          if (fellBack || replies) throw error;
          fellBack = true;
          const raw = await invoke('get_snapshot');
          if (!raw || raw.schema_version !== 1) throw error;
          r = snapshotAsDelta(raw);
        }
        if (measure) measure.add(Date.now(), JSON.stringify(r).length);
        replies++;
        // A reply that took longer than the stale limit may hold an old capture; it still updates the
        // cursor so the next poll asks only for what is newer.
        store.ingest(r);
        if (performance.now() - started >= STALE_MS) down('stale');
        else { model = store.model(); lastGoodAt = performance.now(); availability = 'live'; handlers.data(model); }
      } catch (error) {
        down('unavailable', String((error && error.message) || error));
      }
      if (!closed) timer = setTimeout(poll, Math.max(0, POLL_MS - (performance.now() - started)));
    }
    return {
      start() {
        poll();
        watchdog = setInterval(() => {
          const since = performance.now() - (lastGoodAt === null ? startedAt : lastGoodAt);
          if (since >= STALE_MS && (availability === 'live' || availability === 'connecting')) down(model ? 'stale' : 'unavailable');
        }, 250);
      },
      stop() { closed = true; clearTimeout(timer); clearInterval(watchdog); },
      get availability() { return availability; },
      get lastGoodAt() { return lastGoodAt; },
      get model() { return model; },
      transfer: () => (measure ? measure.read(Date.now()) : null),
      store
    };
  }

  const api = {Groups, trimDue, POLL_MS, STALE_MS, HISTORY_MS, KEEP_MS, CONTEXT_SECTIONS, CANDLE_PARTS, VENUES, VENUE_LABEL, FEED_GROUPS, feedGroup, brtiAt,
    emptyState, apply, applyCandles, cursor, trim, lowerBound, snapshotAsDelta, settlementFrom, resultOf, Store, meter, createFeed, command: invoke};
  if (typeof module === 'object' && module.exports) module.exports = api;
  else (root.KSD = root.KSD || {}).adapter = api;
})(typeof window !== 'undefined' ? window : globalThis);
