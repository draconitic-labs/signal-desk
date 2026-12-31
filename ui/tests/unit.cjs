/* Node tests of the interface's pure modules: formatting, vertical ranges, presentation helpers,
 * the data adapter and the colour tokens. Run: node ui/tests/unit.cjs */
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const F = require('../js/format.js');
const S = require('../js/scale.js');
const D = require('../js/derive.js');
const A = require('../js/adapter.js');
const contrast = require('./contrast.cjs');

test('dollar amounts by magnitude', () => {
  assert.equal(F.usdCompact(714999930), '$715M');
  assert.equal(F.usdCompact(71499993), '$71.5M');
  assert.equal(F.usdCompact(1234567890), '$1.23B');
  assert.equal(F.usdCompact(125000), '$125K');
  assert.equal(F.usdCompact(9870.4), '$9,870');
  assert.equal(F.usdCompact(12.5), '$12.50');
  assert.equal(F.usdCompact(-2500000), '−$2.50M');
});
test('funding in basis points, signs and dollars', () => {
  assert.equal(F.fundingBp(0.0002), '+0.02 bp');
  assert.equal(F.fundingBp(-0.01), '−1.00 bp');
  assert.equal(F.signedUsd(-15.97), '−$15.97');
  assert.equal(F.signedUsd(46.87), '+$46.87');
  assert.equal(F.signedUsd(0.001), '$0.00');
  assert.equal(F.usd(62349.03), '$62,349.03');
  assert.equal(F.bp(-2.56), '−2.6 bp');
  assert.equal(F.ratioPct(-0.324), '−32%');
});
test('whole-dollar ticks where the step allows', () => {
  assert.equal(F.tickDecimals(25), 0);
  assert.equal(F.tickDecimals(1), 0);
  assert.equal(F.tickDecimals(2.5), 1);
  assert.equal(F.tickDecimals(0.5), 1);
  assert.equal(F.tickDecimals(0.25), 2);
  assert.equal(F.tick(62400, 100), '62,400');
  assert.equal(F.tick(25, 5), '25');
  assert.equal(F.tick(62400.5, 0.5), '62,400.5');
});
test('contracts, cents, clocks', () => {
  assert.equal(F.contracts(12737.8), '12.7K', 'K from 10,000 so one widget does not mix 54,835 with 111.8K');
  assert.equal(F.contracts(9876.4), '9,876');
  assert.equal(F.contracts(4.65), '4.65');
  assert.equal(F.contracts(81), '81', 'no trailing zeros under 100');
  assert.equal(F.contracts(10.5), '10.5');
  assert.equal(F.contracts(827016.68), '827.0K');
  assert.equal(F.contracts(1760341.83), '1.76M');
  assert.equal(F.cents(48), '48');
  assert.equal(F.cents(48.5), '48.5');
  assert.equal(F.cents(62.25), '62.25');
  assert.equal(F.countdown(13 * 60000 + 47999), '13:47');
  assert.equal(F.countdown(-5), '00:00');
  assert.equal(F.age(10000, 9700), '0.3s');
});

/* 30 minutes of 1 Hz BRTI with an old extreme 20 minutes back; the last 2 minutes stay within $8. */
function thirtyMinutes(now) {
  const t = [], y = [];
  for (let i = 1800; i >= 0; i--) {
    t.push(now - i);
    y.push(i === 1200 ? 300 : i <= 120 ? -3 + (i % 9) : 40 * Math.sin(i / 60));
  }
  return {t, y};
}
test('fit: visible extent plus padding', () => {
  assert.deepEqual(S.fit({min: 10, max: 20}), [9, 21]);
  const r = S.fit({min: 10, max: 10.2});
  assert.ok(Math.abs(r[0] - 9.5) < 1e-9 && Math.abs(r[1] - 10.7) < 1e-9, 'minimum padding $0.50');
});
test('switching 30m to 2m leaves the old extreme behind', () => {
  const now = 1_800_000_000, {t, y} = thirtyMinutes(now);
  const r30 = S.range({mode: 'fit', ext: S.extent(t, [y], now - 1800, now)});
  assert.ok(r30[1] > 300, '30m range holds the extreme');
  const ext2 = S.extent(t, [y], now - 120, now);
  const r2 = S.range({mode: 'fit', ext: ext2});
  let min = Infinity, max = -Infinity;
  for (let i = 0; i < t.length; i++) if (t[i] >= now - 120) { min = Math.min(min, y[i]); max = Math.max(max, y[i]); }
  const pad = Math.max((max - min) * 0.1, 0.5);
  assert.deepEqual(r2, [min - pad, max + pad]);
  assert.ok(r2[1] < 10, '2m range excludes the 30m extreme');
});
test('the range shrinks when old extremes leave the view, and expands at once', () => {
  let current = [0, 100];
  for (let i = 0; i < 40; i++) current = S.ease(current, [40, 60], 0.3);
  assert.deepEqual(current, [40, 60], 'converges to the fitted range');
  assert.deepEqual(S.ease([40, 60], [30, 70], 0.3), [30, 70], 'a new extreme is shown immediately');
  const half = S.ease([0, 100], [40, 60], 0.3);
  assert.ok(half[0] > 0 && half[0] < 40 && half[1] < 100 && half[1] > 60, 'shrinks gradually');
});
test('extent ignores nulls and points outside the view; multiple series combine', () => {
  const t = [1, 2, 3, 4, 5], a = [5, null, 9, 1, 7], b = [null, 20, null, null, null];
  assert.deepEqual(S.extent(t, [a], 2, 4), {min: 1, max: 9, count: 2});
  assert.deepEqual(S.extent(t, [a, b], 2, 4), {min: 1, max: 20, count: 3});
  assert.equal(S.extent(t, [a], 6, 9), null);
});
test('fixed dollars per gridline', () => {
  const r = S.grid(62403, 5, 8, null);
  assert.equal(r[1] - r[0], 40);
  assert.equal(r[0] % 5, 0);
  assert.ok(r[0] < 62403 && r[1] > 62403);
  assert.deepEqual(S.grid(62410, 5, 8, r), r, 'kept while the value stays in the middle 80 %');
  const moved = S.grid(62460, 5, 8, r);
  assert.notDeepEqual(moved, r);
  assert.ok(moved[0] < 62460 && moved[1] > 62460);
  assert.deepEqual(S.ticks(r[0], r[1], 5).length, 9);
});
test('centred on the target', () => {
  const r = S.centred({min: -10, max: 30}, 0);
  assert.ok(Math.abs(r[0] + r[1]) < 1e-9, 'symmetric about the target');
  assert.ok(r[1] > 30 && r[0] < -30);
  const p = S.centred({min: 62300, max: 62420}, 62365);
  assert.ok(Math.abs((p[0] + p[1]) / 2 - 62365) < 1e-6);
});
test('nice tick steps', () => {
  assert.equal(S.niceStep(40, 8), 5);
  assert.equal(S.niceStep(9, 8), 2);
  assert.equal(S.niceStep(1000, 4), 250);
  assert.deepEqual(S.ticks(0, 10, 2.5), [0, 2.5, 5, 7.5, 10]);
});

test('trades grouped per second with the taker side paid amount', () => {
  const base = 1_800_000_000_000;
  const trades = [
    {id: 'a', ts_ms: base + 100, yes_price_cents: 48, no_price_cents: 52, quantity: 10, taker_side: 'no', is_block: false},
    {id: 'b', ts_ms: base + 900, yes_price_cents: 48, no_price_cents: 52, quantity: 5, taker_side: 'no', is_block: false},
    {id: 'c', ts_ms: base + 400, yes_price_cents: 49, no_price_cents: 51, quantity: 2, taker_side: 'yes', is_block: false},
    {id: 'd', ts_ms: base + 1200, yes_price_cents: 49, no_price_cents: 51, quantity: 100, taker_side: 'yes', is_block: true}
  ];
  const g = D.groupTrades(trades);
  assert.equal(g.length, 3);
  assert.deepEqual(g[0], {second: base + 1000, side: 'yes', count: 1, contracts: 100, notional: 49, low: 49, high: 49, block: true});
  const no = g.find(x => x.side === 'no');
  assert.equal(no.count, 2);
  assert.equal(no.contracts, 15);
  assert.ok(Math.abs(no.notional - 15 * 0.52) < 1e-9);
});
test('candle interval and range combinations', () => {
  assert.equal(D.candleChoiceValid(60, 86400), false, '1m bars over 24h exceed the 720 kept bars');
  assert.equal(D.candleChoiceValid(60, 14400), true);
  assert.equal(D.candleChoiceValid(300, 86400), true);
  assert.equal(D.candleChoiceValid(900, 86400), true);
});
test('15-minute boundaries', () => {
  assert.deepEqual(D.boundaries(1000, 3000), [1800, 2700]);
});
test('band: k × typical × √(time left ÷ 15 min), zero at the close; tie mean of the final minute', () => {
  const close = 1_800_000_900_000, strike = 62000;
  assert.ok(Math.abs(D.bandHalfWidth(1, 10, strike, close, close - 900_000) - 62) < 1e-9, '10 bp of $62,000 with the whole window left');
  assert.ok(Math.abs(D.bandHalfWidth(2, 10, strike, close, close - 225_000) - 62) < 1e-9, '2× with a quarter of the window left = 1× full');
  assert.equal(D.bandHalfWidth(1, 10, strike, close, close + 5000), 0);
  assert.equal(D.bandHalfWidth(1, null, strike, close, close), null);
  assert.equal(D.tieMean(100, 99, 30), 101, '30 ticks averaging 99 need 30 more at 101 for a 100 mean');
  assert.equal(D.tieMean(100, 99, 60), null);
});

/* ---------- get_delta replies (CONTRACT.md) ---------- */
const NOW = 1_800_000_450_000, OPEN = NOW - 450_000, CLOSE = OPEN + 900_000, STRIKE = 62365;
function market(over = {}) {
  return {ticker: 'KXBTC15M-T', event_ticker: 'KXBTC15M-E', title: 'BTC price up in next 15 mins?', open_ms: OPEN, close_ms: CLOSE, strike: STRIKE,
    strike_type: 'greater_or_equal', status: 'active', selection_state: 'current', volume: 1, open_interest: 2, strike_source: 'confirmed', strike_decimals: 2, ...over};
}
const sec = (data, version = 1) => ({version, data});
function cols(rows, names) { const out = {}; for (const n of names) out[n] = rows.map(r => r[n]); return out; }
/* A full reply: 5 Hz BRTI over the last 70 s, quotes of an old and the current ticker, Kalshi and Coinbase trades. */
function fullReply(over = {}) {
  const brti = [];
  for (let ts = NOW - 70_000; ts < NOW; ts += 200) brti.push({seq: brti.length + 1, ts, v: 62300 + (ts - (NOW - 70_000)) / 1000, a: ts % 1000 === 0 ? 62299 : null});
  const quotes = [{seq: 1, ts: NOW - 3000, ticker: 'OLD', bid: 10, ask: 90, bid_size: 1, ask_size: 1}, {seq: 2, ts: NOW - 1000, ticker: 'KXBTC15M-T', bid: 48, ask: 49, bid_size: 5, ask_size: 6}];
  const trades = [
    {seq: 1, ts: NOW - 2100, ticker: 'KXBTC15M-T', id: 'a', yes: 48, qty: 10, taker: 'no', block: false},
    {seq: 2, ts: NOW - 2050, ticker: 'KXBTC15M-T', id: 'b', yes: 48, qty: 5, taker: 'no', block: false},
    {seq: 3, ts: NOW - 2010, ticker: 'KXBTC15M-T', id: 'c', yes: 49, qty: 2, taker: 'yes', block: false},
    {seq: 4, ts: NOW - 900, ticker: 'KXBTC15M-T', id: 'd', yes: 49, qty: 100, taker: 'yes', block: true},
    {seq: 5, ts: NOW - 800, ticker: 'OLD', id: 'e', yes: 5, qty: 1, taker: 'yes', block: false}
  ];
  const cb = [{seq: 1, ts: NOW - 1500, id: 1, price: 62400, size: 0.5, taker: 'buy'}, {seq: 2, ts: NOW - 1400, id: 2, price: 62402, size: 0.25, taker: 'buy'}, {seq: 3, ts: NOW - 300, id: 3, price: 62401, size: 1, taker: 'sell'}];
  const r = {
    contract: 1, session: 's1', now_ms: NOW, full: true,
    sections: {
      clock: sec({now_ms: NOW, remaining_ms: CLOSE - NOW, elapsed_fraction: 0.5}),
      market: sec(market()),
      benchmark: sec({state: 'live', value: 62400, channel: '5hz', difference_from_strike: 35, difference_from_strike_bps: 5.6}),
      benchmark_horizons: sec({horizons: [], target_path: {}}),
      quotes: sec({yes_bid_cents: 48, yes_ask_cents: 49, valid: true}),
      book: sec({bids: [], asks: [], synced: true}), flow: sec({}), microstructure: sec({}),
      sources: sec([{id: 'coinbase', label: 'Coinbase', state: 'live', bid: 62399.99, ask: 62400.01, difference_from_brti: 0.5, reconnects: 0, gaps: 0, time_semantics: 'x'},
        {id: 'kraken', label: 'Kraken', state: 'live', bid: 62401, ask: 62402, difference_from_brti: 1.5, reconnects: 0, gaps: 0}]),
      previous_market: sec(null), rollover: sec(null), diagnostics: sec({}),
      context: sec({bitstamp: {state: 'live', bid: 62390, ask: 62392}, candle_source: {state: 'live'}, spot_flow: null, derivative: null}),
      context_horizons: sec({horizons: [], deviation: null}),
      coinbase: sec({product: 'BTC-USD', book_synced: true, bid: 62399.99, ask: 62400.01, bid_size_btc: 0.12, ask_size_btc: 0.3, flow: {}}),
      coinbase_windows: sec([{start_ms: 1, end_ms: 2, in_progress: true, complete: true, trade_count: 3, total_btc: 1.75}])
    },
    series: {
      brti: {reset: true, last_seq: brti.length, columns: cols(brti, ['seq', 'ts', 'v', 'a'])},
      quotes: {reset: true, last_seq: 2, columns: cols(quotes, ['seq', 'ts', 'ticker', 'bid', 'ask', 'bid_size', 'ask_size'])},
      kalshi_trades: {reset: true, last_seq: 5, columns: cols(trades, ['seq', 'ts', 'ticker', 'id', 'yes', 'qty', 'taker', 'block'])},
      coinbase_trades: {reset: true, last_seq: 3, columns: cols(cb, ['seq', 'ts', 'id', 'price', 'size', 'taker'])}
    },
    candles: {reset: true, revision: 7, oldest: {}, bars: [{interval_seconds: 60, start_ms: NOW - 120000, open: 1, high: 2, low: 0.5, close: 1.5, volume_btc: 3, complete: true}], removed: []}
  };
  for (const [k, v] of Object.entries(over)) r.sections[k] = sec(v, 2);
  return r;
}
const modelOf = r => new A.Store().ingest(r).model();
/* A quote sample recorded in window `open` (the backend samples a book only while a market is open, so a recorded
 * quote marks a window Kalshi listed); put first, as it is the oldest. */
function quoteIn(r, open, ticker = 'KXBTC15M-P') {
  const q = r.series.quotes.columns, row = {seq: 0, ts: open + 5000, ticker, bid: 40, ask: 42, bid_size: 1, ask_size: 1};
  for (const k of Object.keys(q)) q[k].unshift(row[k]);
  return r;
}

test('reducer: increments rebuild the same state as one full reply', () => {
  const full = fullReply();
  const a = A.apply(A.emptyState(), full);
  // The same data delivered as a full reply holding the first half, then an increment with the rest.
  const half = JSON.parse(JSON.stringify(full));
  const rest = {contract: 1, session: 's1', now_ms: NOW, full: false, sections: {}, series: {}, candles: null};
  for (const [name, d] of Object.entries(half.series)) {
    const n = Math.floor(d.columns.seq.length / 2), tail = {};
    for (const k of Object.keys(d.columns)) { tail[k] = d.columns[k].slice(n); d.columns[k] = d.columns[k].slice(0, n); }
    rest.series[name] = {reset: false, last_seq: d.last_seq, columns: tail};
    d.last_seq = d.columns.seq[d.columns.seq.length - 1] || 0;
  }
  const b = A.apply(A.apply(A.emptyState(), half), rest);
  assert.deepEqual(b.series, a.series);
  assert.deepEqual(b.sections, a.sections);
  assert.deepEqual([...b.candles.keys()], [...a.candles.keys()]);
  assert.deepEqual(A.cursor(b).series, {brti: 350, quotes: 2, kalshi_trades: 5, coinbase_trades: 3});
  assert.equal(a.series.kalshi_trades.id, undefined, 'trade ids are not kept');
  assert.equal(a.series.coinbase_trades.id, undefined);
  assert.deepEqual(a.series.kalshi_trades.ticker.slice(0, 2), ['KXBTC15M-T', 'KXBTC15M-T']);
  assert.equal(A.cursor(b).candles, 7);
  assert.equal(A.cursor(b).session, 's1');
});
test('reducer: a reset replaces a series, a full reply replaces everything, removed and pruned candles go', () => {
  const st = A.apply(A.emptyState(), fullReply());
  A.apply(st, {session: 's1', now_ms: NOW, full: false, sections: {}, series: {quotes: {reset: true, last_seq: 9, columns: {seq: [9], ts: [NOW], ticker: ['X'], bid: [1], ask: [2], bid_size: [1], ask_size: [1]}}},
    candles: {reset: false, revision: 8, oldest: {60: NOW}, bars: [{interval_seconds: 300, start_ms: NOW - 300000, close: 1}], removed: []}});
  assert.deepEqual(st.series.quotes.ticker, ['X']);
  assert.equal(st.candles.size, 1, 'the 1m bar older than oldest[60] is dropped');
  A.apply(st, {session: 's2', now_ms: NOW, full: true, sections: {clock: sec({now_ms: NOW})}, series: {}, candles: null});
  assert.deepEqual(Object.keys(st.sections), ['clock']);
  assert.deepEqual(st.series, {});
  assert.equal(st.session, 's2');
});
test('reducer: a 120,000-point reset appends without overflowing the call stack', () => {
  const n = 120000, ts = Array.from({length: n}, (_, i) => NOW - n + i);
  const st = A.apply(A.emptyState(), {session: 's', now_ms: NOW, full: true, sections: {}, series: {coinbase_trades: {reset: true, last_seq: n, columns: {seq: ts, ts, id: ts, price: ts, size: ts, taker: ts}}}, candles: null});
  assert.equal(st.series.coinbase_trades.ts.length, n);
});
test('trim drops points older than each display window', () => {
  const st = A.apply(A.emptyState(), fullReply());
  const dropped = A.trim(st, NOW, {brti: 10_000});
  assert.equal(dropped.brti, 300);
  assert.equal(st.series.brti.ts.length, 50);
  assert.equal(st.series.brti.v.length, 50);
  assert.equal(st.series.quotes.ts.length, 2, 'series without a keep window are left alone');
});
test('groups: dropping rows from the front keeps every key pointing at its row; trimming waits for a batch', () => {
  const g = new A.Groups(() => ({n: 0}));
  for (let i = 0; i < 10; i++) g.at('k' + i, i).n = i;
  g.dropBefore(4);
  assert.equal(g.rows.length, 6);
  assert.equal(g.at('k7', 7).n, 7, 'existing key still finds its row');
  assert.equal(g.rows.length, 6, 'no new row for an existing key');
  g.at('k5b', 5.5).n = 55;
  assert.deepEqual(g.rows.map(r => r.key), ['k4', 'k5', 'k5b', 'k6', 'k7', 'k8', 'k9'], 'insert in order after a drop');
  assert.equal(g.at('k9', 9).n, 9);
  assert.equal(g.pos('k2'), undefined, 'dropped keys are gone');
  assert.equal(A.trimDue(3, 60000), false, 'three old trades of 60,000 wait');
  assert.equal(A.trimDue(4000, 60000), true);
  assert.equal(A.trimDue(300, 350), true, 'most of a short series');
});
test('model: 5 Hz BRTI line, distance from the strike, 60 s mean on top-of-second ticks only', () => {
  const m = modelOf(fullReply());
  const s = m.series.brti;
  assert.equal(s.t.length, 350);
  assert.ok(Math.abs(s.t[1] - s.t[0] - 0.2) < 1e-6, 'five points a second');
  assert.equal(s.dist[s.dist.length - 1], s.price[s.price.length - 1] - STRIKE);
  assert.equal(s.mean[0], 62299, 'top-of-second tick carries the mean');
  assert.equal(s.mean[1], undefined, 'other ticks skip the mean so its line joins');
  assert.equal(m.brti.channel, '5hz');
});
test('model: the hero distance, BRTI value and bp come from the newest point of the 5 Hz line', () => {
  const m = modelOf(fullReply());
  const s = m.series.brti, last = s.price[s.price.length - 1];
  assert.equal(m.brti.value, last);
  assert.equal(m.brti.distance, last - STRIKE);
  assert.equal(m.brti.distance, s.dist[s.dist.length - 1], 'same as the line end');
  assert.ok(Math.abs(m.brti.distanceBps - (last - STRIKE) / STRIKE * 1e4) < 1e-9);
  assert.equal(m.brti.sourceMs, NOW - 200);
});
test('model: points more than 2 s apart are not joined', () => {
  const store = new A.Store().ingest(fullReply());
  store.ingest({contract: 1, session: 's1', now_ms: NOW + 40_000, full: false, sections: {}, series: {brti: {reset: false, last_seq: 351, columns: {seq: [351], ts: [NOW + 38_000], v: [62500], a: [62400]}}}, candles: null});
  const s = store.model().series.brti, n = s.t.length;
  assert.equal(n, 352, 'one break row before the new point');
  assert.equal(s.price[n - 2], null); assert.equal(s.mean[n - 2], null);
  assert.equal(s.price[n - 1], 62500);
});
test('model: increments append to the 5 Hz line and a strike change redraws distances', () => {
  const store = new A.Store().ingest(fullReply());
  store.ingest({contract: 1, session: 's1', now_ms: NOW + 200, full: false, sections: {}, series: {brti: {reset: false, last_seq: 351, columns: {seq: [351], ts: [NOW], v: [62500], a: [null]}}}, candles: null});
  let s = store.model().series.brti;
  assert.equal(s.t.length, 351);
  assert.equal(s.dist[350], 62500 - STRIKE);
  store.ingest({contract: 1, session: 's1', now_ms: NOW + 400, full: false, sections: {market: sec(market({strike: 62000}), 3)}, series: {}, candles: null});
  s = store.model().series.brti;
  assert.equal(s.dist[350], 500);
});
test('model: confirmed strike has no tag state, computed strike is marked computed', () => {
  assert.equal(modelOf(fullReply()).market.strikeState, 'confirmed');
  const m = modelOf(fullReply({market: market({strike_source: 'computed'})}));
  assert.equal(m.market.strikeState, 'computed');
  assert.equal(m.series.brti.dist[0], m.series.brti.price[0] - STRIKE, 'distance from the computed strike');
});
test('model: no strike keeps the absolute line; an expired market is not the target', () => {
  const m = modelOf(fullReply({market: market({strike: null})}));
  assert.equal(m.market.strikeState, 'missing');
  assert.equal(m.series.brti.dist[0], null);
  const e = modelOf(fullReply({market: market({selection_state: 'expired'})}));
  assert.equal(e.current, false);
  assert.equal(e.market.strikeState, 'missing');
});
test('model: quotes of every market with a break between markets; chart trades as one marker per second and taker side', () => {
  const m = modelOf(fullReply());
  assert.deepEqual(m.series.quotes.bid, [10, null, 48], 'the earlier contract, a break, the current one');
  assert.deepEqual(m.series.quotes.mid, [50, null, 48.5]);
  assert.ok(m.series.quotes.t[1] < m.series.quotes.t[2]);
  const tr = new A.Store().ingest(fullReply()).kalshi.get('KXBTC15M-T').cols;
  assert.deepEqual(tr.side, ['yes', 'no', 'yes'], 'YES before NO within a second, seconds ascending');
  assert.deepEqual(tr.qty, [2, 15, 100], 'the two NO prints in one second are one marker');
  assert.deepEqual(tr.count, [1, 2, 1]);
  assert.ok(Math.abs(tr.t[0] - (Math.floor((NOW - 2100) / 1000) + 0.5)) < 1e-9, 'marker at the middle of its second');
});
test('model: a second with many prints at several prices is one marker per side at the quantity-weighted price', () => {
  const store = new A.Store().ingest(fullReply());
  const rows = [], base = Math.floor(NOW / 1000) * 1000 + 1000;
  // 45 prints in one second, like the busy windows: YES takers at 40, 41 and 42c, NO takers at 39c.
  for (let i = 0; i < 45; i++) {
    const yes = i % 4 === 3;
    rows.push({seq: 10 + i, ts: base + i * 20, ticker: 'KXBTC15M-T', id: 'z' + i, yes: yes ? 39 : 40 + (i % 3), qty: yes ? 10 : 1 + (i % 3), taker: yes ? 'no' : 'yes', block: false});
  }
  store.ingest({contract: 1, session: 's1', now_ms: base + 1000, full: false, sections: {}, series: {kalshi_trades: {reset: false, last_seq: 54, columns: cols(rows, ['seq', 'ts', 'ticker', 'id', 'yes', 'qty', 'taker', 'block'])}}, candles: null});
  const tr = store.kalshi.get('KXBTC15M-T').cols, n = tr.t.length;
  assert.deepEqual(tr.side.slice(n - 2), ['yes', 'no']);
  let q = 0, pq = 0, lo = Infinity, hi = -Infinity;
  for (const r of rows) if (r.taker === 'yes') { q += r.qty; pq += r.qty * r.yes; lo = Math.min(lo, r.yes); hi = Math.max(hi, r.yes); }
  assert.equal(tr.qty[n - 2], q);
  assert.ok(Math.abs(tr.price[n - 2] - pq / q) < 1e-9, 'quantity-weighted price');
  assert.deepEqual([tr.low[n - 2], tr.high[n - 2]], [lo, hi]);
  assert.equal(tr.count[n - 2] + tr.count[n - 1], 45);
  assert.equal(tr.price[n - 1], 39);
});
test('model: Kalshi tape grouped per second from the trade series, with paid amounts', () => {
  const k = modelOf(fullReply()).tape.kalshi;
  assert.equal(k.to - k.from, 3);
  const newest = k.rows[k.to - 1];
  assert.equal(newest.side, 'yes'); assert.equal(newest.size, 100); assert.equal(newest.block, true);
  assert.ok(Math.abs(newest.notional - 49) < 1e-9);
  const no = k.rows.find(g => g.side === 'no');
  assert.equal(no.count, 2); assert.equal(no.size, 15);
  assert.ok(Math.abs(no.notional - 15 * 0.52) < 1e-9, 'NO taker pays 100 − YES');
  assert.equal(k.totals.trades, 4, 'trades of other tickers stay out');
  assert.equal(k.totals.yes, 102);
});
test('model: Kalshi tape keeps a whole window across increments', () => {
  const store = new A.Store().ingest(fullReply());
  const rows = [];
  for (let i = 0; i < 900; i++) rows.push({seq: 6 + i, ts: OPEN + i * 1000, ticker: 'KXBTC15M-T', id: 'n' + i, yes: 50, qty: 1, taker: i % 2 ? 'yes' : 'no', block: false});
  store.ingest({contract: 1, session: 's1', now_ms: NOW, full: false, sections: {}, series: {kalshi_trades: {reset: false, last_seq: 905, columns: cols(rows, ['seq', 'ts', 'ticker', 'id', 'yes', 'qty', 'taker', 'block'])}}, candles: null});
  const k = store.model().tape.kalshi;
  assert.equal(k.totals.trades, 904);
  assert.equal(k.rows[k.from].second, OPEN, 'oldest row is the window open');
  for (let i = 1; i < k.rows.length; i++) assert.ok(k.rows[i].order >= k.rows[i - 1].order, 'rows stay in time order');
});
test('model: Coinbase tape, venues from the Coinbase book, Bitstamp mid − BRTI', () => {
  const m = modelOf(fullReply());
  const c = m.tape.coinbase;
  assert.equal(c.to - c.from, 2);
  const buy = c.rows.find(g => g.side === 'buy');
  assert.equal(buy.size, 0.75); assert.equal(buy.count, 2);
  assert.ok(Math.abs(buy.notional - (0.5 * 62400 + 0.25 * 62402)) < 1e-6);
  const cbv = m.venues.find(v => v.id === 'coinbase');
  assert.deepEqual([cbv.bid, cbv.ask, cbv.bidSize, cbv.askSize, cbv.diff], [62399.99, 62400.01, 0.12, 0.3, 0.5]);
  const bs = m.venues.find(v => v.id === 'bitstamp');
  assert.equal(bs.diff, 62391 - m.brti.value, 'mid − the newest BRTI point');
  assert.equal(m.coinbase.windows[0].total_btc, 1.75);
});
test('candle parts: BRTI and Coinbase use the same reducer as candles, the cursor carries each revision, absent parts stay off', () => {
  const bar = (start, close) => ({interval_seconds: 60, start_ms: start, open: 1, high: 2, low: 0.5, close, volume_btc: 1, complete: true});
  const st = A.apply(A.emptyState(), fullReply());
  let store = new A.Store(); store.ingest(fullReply());
  assert.deepEqual(store.candleSources(), {kraken: true, brti: false, coinbase: false}, 'before B2c only Kraken is offered');
  assert.equal(A.cursor(st).candles_brti, null);
  const part = {reset: true, revision: 3, oldest: {60: NOW - 180000}, bars: [bar(NOW - 240000, 9), bar(NOW - 120000, 10), bar(NOW - 60000, 11)], removed: []};
  A.apply(st, {session: 's1', now_ms: NOW, full: false, sections: {}, series: {}, candles: null, candles_brti: part});
  assert.equal(st.parts.candles_brti.bars.size, 2, 'bar older than oldest[60] dropped');
  assert.equal(A.cursor(st).candles_brti, 3);
  assert.equal(A.cursor(st).candles_coinbase, null);
  A.apply(st, {session: 's1', now_ms: NOW, full: false, sections: {}, series: {}, candles: null,
    candles_brti: {reset: false, revision: 4, oldest: {}, bars: [bar(NOW - 60000, 12)], removed: [[60, NOW - 120000]]}});
  assert.deepEqual([...st.parts.candles_brti.bars.values()].map(b => b.close), [12]);
  // Same structure and result as the Kraken part fed the same bars.
  const k = A.applyCandles(new Map(), part);
  assert.deepEqual([...k.keys()], [`60:${NOW - 120000}`, `60:${NOW - 60000}`]);
  const r = fullReply(); r.candles_coinbase = {reset: true, revision: 1, oldest: {}, bars: [bar(NOW - 60000, 5)], removed: []};
  store = new A.Store(); store.ingest(r);
  assert.deepEqual(store.candleSources(), {kraken: true, brti: false, coinbase: true});
  assert.deepEqual(store.model().candlesOf('coinbase').sets[60].map(b => b.close), [5]);
  assert.equal(store.model().candlesOf('kraken').sets[60].length, 1);
  store.ingest({contract: 1, session: 's2', now_ms: NOW, full: true, sections: {}, series: {}, candles: null});
  assert.deepEqual(store.candleSources(), {kraken: true, brti: false, coinbase: false}, 'a full reply without the part turns it off');
});
test('feed clocks from source_clocks when sent, else from the rows; every feed has a status-bar group', () => {
  const rows = [{id: 'kalshi', label: 'K', state: 'live', reconnects: 0, gaps: 0, time_semantics: null, comparison_state: 'unavailable', last_error: null},
    {id: 'gemini', label: 'G', state: 'stale', reconnects: 2, gaps: 0, last_error: 'no data for 30 s', source_ms: 1, received_ms: 2},
    {id: 'okx', label: 'O', state: 'live', reconnects: 0, gaps: 0}, {id: 'kraken_fx', label: 'F', state: 'live', reconnects: 0, gaps: 0},
    {id: 'binance_spot', label: 'B', state: 'live', reconnects: 0, gaps: 0}, {id: 'something_new', label: 'N', state: 'live', reconnects: 0, gaps: 0}];
  let m = modelOf(fullReply({sources: rows, source_clocks: {kalshi: [NOW - 50, NOW - 20], gemini: [null, NOW - 12000]}}));
  const f = id => m.feeds.find(x => x.id === id);
  assert.deepEqual([f('kalshi').sourceMs, f('kalshi').receivedMs], [NOW - 50, NOW - 20]);
  assert.deepEqual([f('gemini').sourceMs, f('gemini').receivedMs], [null, NOW - 12000], 'clocks section wins over row fields');
  assert.equal(f('gemini').detail, undefined, 'popups list name, state and age only');
  assert.equal(f('gemini').label, 'G');
  assert.deepEqual(['kalshi', 'gemini', 'okx', 'kraken_fx', 'binance_spot', 'something_new'].map(id => f(id).group), ['kalshi', 'brti', 'derivs', 'macro', 'spot', 'other']);
  m = modelOf(fullReply({sources: rows}));
  assert.deepEqual([m.feeds.find(x => x.id === 'gemini').sourceMs, m.feeds.find(x => x.id === 'gemini').receivedMs], [1, 2], 'old shape: clocks on the rows');
  for (const x of m.feeds) assert.ok(['kalshi', 'brti', 'spot', 'derivs', 'macro', 'other'].includes(x.group), x.id);
});
test('venues: the seven constituents from the constituents section; deviations in bp per second; Binance and premium', () => {
  const venues = A.VENUES.map((id, i) => ({venue: id, label: id, state: i === 6 ? 'stale' : 'live', bid: 62400 + i, ask: 62401 + i, mid: 62400.5 + i, spread_bp: 0.16,
    mid_minus_brti_usd: 0.5 + i, mid_minus_brti_bp: (0.5 + i) / 62400 * 1e4, from_median_pct: i / 1000, in_median: i !== 6, source_age_ms: 10, receipt_age_ms: 5}));
  const r = fullReply({constituents: {brti: 62400, median_count: 6, median_mid: 62403, mid_range_usd: 5, mid_range_bp: 0.8, venues}});
  // One-second venue rows: all seven at the same time, BRTI at 62,400 + elapsed seconds.
  const vr = [];
  for (let k = 0; k < 3; k++) for (const [i, id] of A.VENUES.entries()) {
    const ts = NOW - 3000 + k * 1000;
    vr.push({seq: vr.length + 1, ts, venue: id, bid: i === 3 && k === 1 ? null : 62300 + (ts - (NOW - 70000)) / 1000 + i, ask: i === 3 && k === 1 ? null : 62300 + (ts - (NOW - 70000)) / 1000 + i});
  }
  r.series.venues = {reset: true, last_seq: vr.length, columns: cols(vr, ['seq', 'ts', 'venue', 'bid', 'ask'])};
  const pr = [{seq: 1, ts: NOW - 2000, bp: -0.5, coinbase: 62401, binance_usd: 62367, usdt_usd: 0.9988}];
  r.series.premium = {reset: true, last_seq: 1, columns: cols(pr, ['seq', 'ts', 'bp', 'coinbase', 'binance_usd', 'usdt_usd'])};
  const m = modelOf(r);
  assert.equal(m.venues.length, 7);
  assert.deepEqual(m.venues.map(v => v.id), A.VENUES);
  assert.equal(m.venues[6].bid, null, 'a stale venue shows no quote');
  assert.equal(m.venues[6].inMedian, false);
  const d = m.deviations();
  assert.equal(d.t.length, 3);
  const brti = A.brtiAt(new A.Store().ingest(r).state.series.brti, NOW - 3000);
  assert.ok(Math.abs(d.byVenue.kraken[0] - (62300 + 67 + 1 - brti) / brti * 1e4) < 1e-9);
  assert.equal(d.byVenue.gemini[1], null, 'a venue with no quote that second is a gap');
  assert.ok(Math.abs(d.spread[0] - 6 / brti * 1e4) < 1e-9, 'max − min of the seven mids');
  assert.equal(d.premium.bp[0], -0.5);
  const b2 = A.brtiAt(new A.Store().ingest(r).state.series.brti, NOW - 2000);
  assert.ok(Math.abs(d.premium.binance[0] - (62367 - b2) / b2 * 1e4) < 1e-9);
  assert.equal(m.deviations(), d, 'cached until the one-second series advance');
});
test('the three sds of the 15-minute move and the distance in sd over the time left', () => {
  const r = fullReply({
    time_of_day: {utc_hour: 1, utc_block: '00-04', day_type: 'weekday', typical_block: {n: 768, median_bp: 10.06}, typical_hour: {n: 192, median_bp: 12.08},
      sd_15m: {sd_bp: 17.2, n: 784, utc_block: '00-04', day_type: 'weekday'}},
    volatility: {rv_15m: {bp_15m: 31.691, coverage: 1}, rv_60m: {bp_15m: 30.48, coverage: 0.4},
      distance: {distance_bp: -5.3735, seconds_left: 706.4, time_factor: 0.885956, static_sd: {typical_bp: 17.2, normalized: -0.3526}, rv_15m: {typical_bp: 31.691, normalized: -0.1914}, rv_60m: {normalized: -0.199}}},
    implied_vol: {state: 'live', dvol: 46.04, dvol_implied_15m_bp: 24.5954, atm: {implied_15m_bp: 29.08}}
  });
  const t = modelOf(r).typical;
  assert.equal(t.sdBp, 17.2); assert.equal(t.sdBlock, '00-04'); assert.equal(t.sdDayType, 'weekday'); assert.equal(t.sdN, 784);
  assert.equal(t.rv15Bp, 31.691); assert.equal(t.impliedBp, 24.5954);
  assert.equal(t.normStatic, -0.3526); assert.equal(t.normRv15, -0.1914);
  // The row's printed move is sd × time factor, and distance ÷ that move is the multiplier.
  assert.ok(Math.abs(t.distanceBp / (t.sdBp * t.timeFactor) - -0.3526) < 1e-4);
  assert.ok(Math.abs(t.normImplied - -5.3735 / (24.5954 * 0.885956)) < 1e-12, 'same formula as the backend, implied basis');
  assert.ok(Math.abs(t.usdPerBp - STRIKE / 1e4) < 1e-9);
  const off = modelOf(fullReply({market: market({selection_state: 'expired'}), volatility: r.sections.volatility.data})).typical;
  assert.equal(off.normStatic, null, 'no normalized distance without a current market');
});
test('settlement from one-second ticks: 60 ticks in [close − 60 s, close), half-up', () => {
  const ts = [], v = [];
  for (let t = 1_000_000 - 61_000; t < 1_000_000 + 1000; t += 200) { ts.push(t); v.push(t % 1000 === 0 ? 100.005 : 999); }
  assert.equal(A.settlementFrom({ts, v}, 1_000_000), 100.01);
  assert.equal(A.settlementFrom({ts: ts.slice(10), v: v.slice(10)}, 1_000_000), null, 'fewer than 60 ticks');
  assert.equal(A.resultOf(100.01, 100.01, 'greater_or_equal'), 'yes');
  assert.equal(A.resultOf(100, 100.01, 'greater_or_equal'), 'no');
});
test('previous window at launch: settled from the bound strike, target and result from saved ticks', () => {
  const r = fullReply();
  // Saved history: one-second ticks around the previous window's open (OPEN − 900 s).
  const prevOpen = OPEN - 900_000, rows = [];
  for (let ts = prevOpen - 60_000; ts < prevOpen; ts += 1000) rows.push({seq: rows.length + 1, ts, v: 62200, a: null});
  for (let ts = prevOpen; ts < NOW; ts += 1000) rows.push({seq: rows.length + 1, ts, v: 62300, a: null});
  r.series.brti = {reset: true, last_seq: rows.length, columns: cols(rows, ['seq', 'ts', 'v', 'a'])};
  // Its recorded quotes, read back from disk, show Kalshi listed it.
  const p = modelOf(quoteIn(r, prevOpen)).previous;
  assert.deepEqual(p.window, [prevOpen, OPEN]);
  assert.equal(p.settled, STRIKE); assert.equal(p.settledComputed, false);
  assert.equal(p.target, 62200); assert.equal(p.targetComputed, true);
  assert.equal(p.result, 'yes'); assert.equal(p.resultComputed, true);
  const q = modelOf(fullReply({previous_market: {ticker: 'P', close_ms: OPEN, strike: 62300, expiration_value: null, result: null, status: 'closed', computed_expiration_value: 62364.9}}));
  assert.equal(q.previous.settled, STRIKE, 'the bound strike stands for the settlement until Kalshi posts it');
  assert.equal(q.previous.target, 62300); assert.equal(q.previous.result, 'yes');
});
test('previous window from Kalshi\'s settled list when previous_market is not there yet', () => {
  const w = {ticker: 'KXBTC15M-P', open_ms: OPEN - 900_000, close_ms: OPEN, strike: 62300, settlement: 62365, result: 'yes', status: 'finalized', move_bp: 10.4};
  const p = modelOf(fullReply({previous_windows: {count: 1, windows: [w]}})).previous;
  assert.deepEqual(p.window, [OPEN - 900_000, OPEN]);
  assert.deepEqual([p.ticker, p.target, p.settled, p.result, p.status], ['KXBTC15M-P', 62300, 62365, 'yes', 'finalized']);
  assert.equal(p.targetComputed, false); assert.equal(p.settledComputed, false); assert.equal(p.resultComputed, false);
});
test('snapshot fallback becomes one full reply', () => {
  const raw = {schema_version: 1, now_ms: NOW, market: {...market(), remaining_ms: 1, elapsed_fraction: 0.5}, benchmark: {state: 'live', value: 1, horizons: [], target_path: {}},
    quotes: {}, book: {bids: [], asks: [], synced: true}, flow: {}, microstructure: {}, sources: [], context: {candles: [], horizons: [], deviation: null},
    trades: [{id: 'b', ts_ms: NOW - 1, yes_price_cents: 50, no_price_cents: 50, quantity: 2, taker_side: 'yes', is_block: false}, {id: 'a', ts_ms: NOW - 2, yes_price_cents: 49, no_price_cents: 51, quantity: 1, taker_side: 'no', is_block: false}],
    history: {benchmark: [{ts_ms: NOW - 1000, value: 62390, avg60: 62380}], quotes: []}, previous_market: null, diagnostics: {}, coinbase: null};
  const r = A.snapshotAsDelta(raw);
  assert.equal(r.full, true); assert.equal(r.session, null);
  assert.equal(r.sections.market.data.remaining_ms, undefined);
  assert.deepEqual(r.series.kalshi_trades.columns.id, ['a', 'b'], 'oldest first');
  const m = modelOf(r);
  assert.equal(m.series.brti.t.length, 1);
  assert.equal(m.tape.kalshi.totals.trades, 2);
});
test('transfer meter: bytes per second over the last 60 s, first reply reported apart', () => {
  const mt = A.meter(60000);
  mt.add(0, 1_000_000);
  for (let t = 200; t <= 60_000; t += 200) mt.add(t, 1000);
  const r = mt.read(60_000);
  assert.equal(r.firstReplyBytes, 1_000_000);
  assert.equal(r.replies, 300);
  assert.equal(r.bytesPerSecond, Math.round(300 * 1000 / 59.8));
});

test('release markers: releases in the window and the next ones, once each, with plain names', () => {
  global.window = {KSD: {format: F, scale: S, derive: D}};
  require('../js/charts.js');
  const CH = global.window.KSD.charts;
  const cpi = {name: 'Consumer Price Index', type: 'CPI', time_ms: OPEN + 300_000, in_current_window: true};
  const claims = {name: 'Unemployment Insurance Weekly Claims', type: 'Claims', time_ms: CLOSE + 120_000};
  const other = {name: 'Advance Services Report', type: null, time_ms: CLOSE + 3_600_000};
  const list = CH.releases({calendar: {window_releases: [cpi], next_releases: [cpi, claims, other]}});
  assert.deepEqual(list.map(r => r.name), [cpi.name, claims.name, other.name]);
  assert.equal(CH.releaseName(claims), 'Jobless claims');
  assert.equal(CH.releaseName(other), 'Advance Services Report');
  assert.match(CH.releaseLabel(cpi), /^CPI \d\d:\d\d$/);
  assert.deepEqual(CH.releases({calendar: null}), []);
});
test('countdowns, ladder rung labels and the series resample used by the venue chart', () => {
  global.window = global.window || {KSD: {format: F, scale: S, derive: D}};
  global.window.KSD.adapter = A;
  require('../js/charts.js');
  require('../js/views.js');
  const V = global.window.KSD.views;
  assert.equal(V.hms(45), '0:45'); assert.equal(V.hms(3725), '1:02:05'); assert.equal(V.hms(-30), '−0:30'); assert.equal(V.hms(200000), '2d 7h');
  assert.equal(V.rungText({strike_type: 'greater', floor_strike: 62099.99}), '> 62,099.99');
  assert.equal(V.rungText({strike_type: 'between', floor_strike: 62000, cap_strike: 62099.99}), '62,000–62,099.99');
  assert.equal(V.rungLevel({strike_type: 'between', floor_strike: 62000, cap_strike: 62100}), 62050);
  assert.deepEqual(V.resample([10, 11, 12, 20], [9.9, 11.2, 15], [1, 2, 3]), [1, 2, 2, null], 'nearest point within 1.5 s');
});
test('colour tokens meet their contrast minimums on black', () => {
  const css = fs.readFileSync(path.join(__dirname, '..', 'style.css'), 'utf8');
  const result = contrast.check(css);
  assert.deepEqual(result.failures, []);
  assert.ok(css.includes('--bg: #000000'));
  const bg = result.tokens.find(t => t.name === '--bg');
  assert.equal(bg.hex, '#000000');
  assert.ok(result.rows.filter(r => r.role === 'text').length >= 8);
});

/* The backend folds a reset of the trade series to one row per second and side; the adapter must
 * give the same groups, dots and totals as for the raw rows. */
test('adapter: aggregated reset rows of the trade series fold like the raw rows', () => {
  const raw = [
    {ts: NOW - 5100, ticker: 'KXBTC15M-T', yes: 48, qty: 10, taker: 'no', block: false},
    {ts: NOW - 5050, ticker: 'KXBTC15M-T', yes: 47, qty: 5, taker: 'no', block: true},
    {ts: NOW - 5010, ticker: 'KXBTC15M-T', yes: 49, qty: 2, taker: 'yes', block: false},
    {ts: NOW - 5000, ticker: 'KXBTC15M-T', yes: 51, qty: 3, taker: 'yes', block: false},
    {ts: NOW - 4990, ticker: 'KXBTC15M-T', yes: 50, qty: 4, taker: 'yes', block: false},
    {ts: NOW - 4900, ticker: 'KXBTC15M-U', yes: 30, qty: 7, taker: 'yes', block: false}
  ].map((r, i) => ({seq: i + 1, id: 'x' + i, ...r}));
  const cb = [
    {ts: NOW - 3100, price: 62400, size: 0.5, taker: 'buy'}, {ts: NOW - 3050, price: 62402, size: 0.25, taker: 'buy'},
    {ts: NOW - 3000, price: 62401, size: 1, taker: 'sell'}, {ts: NOW - 2990, price: 62399, size: 0.5, taker: 'sell'}
  ].map((r, i) => ({seq: i + 1, id: i, ...r}));
  const group = (rows, key, f) => {
    const m = new Map();
    for (const r of rows) { const k = key(r); (m.get(k) || m.set(k, []).get(k)).push(r); }
    return [...m.values()].map(f);
  };
  const kalshiAgg = group(raw, r => Math.floor(r.ts / 1000) + r.ticker + r.taker, g => {
    const q = g.reduce((a, r) => a + r.qty, 0);
    return {seq: g[g.length - 1].seq, ts: Math.floor(g[0].ts / 1000) * 1000, ticker: g[0].ticker, id: null, yes: g.reduce((a, r) => a + r.qty * r.yes, 0) / q, qty: q,
      taker: g[0].taker, block: g.some(r => r.block), count: g.length, low: Math.min(...g.map(r => r.yes)), high: Math.max(...g.map(r => r.yes))};
  });
  const cbAgg = group(cb, r => Math.floor(r.ts / 1000) + r.taker, g => {
    const q = g.reduce((a, r) => a + r.size, 0);
    return {seq: g[g.length - 1].seq, ts: Math.floor(g[0].ts / 1000) * 1000, id: null, price: g.reduce((a, r) => a + r.size * r.price, 0) / q, size: q, taker: g[0].taker,
      count: g.length, low: Math.min(...g.map(r => r.price)), high: Math.max(...g.map(r => r.price))};
  });
  const make = (k, c) => {
    const r = fullReply();
    r.series.kalshi_trades = {reset: true, last_seq: 6, columns: cols(k, Object.keys(k[0]))};
    r.series.coinbase_trades = {reset: true, last_seq: 4, columns: cols(c, Object.keys(c[0]))};
    return new A.Store().ingest(r);
  };
  const a = make(raw, cb), b = make(kalshiAgg, cbAgg);
  assert.ok(kalshiAgg.length < raw.length && cbAgg.length < cb.length);
  const close = (x, y, what) => {
    if (typeof x === 'number' && typeof y === 'number') return assert.ok(Math.abs(x - y) <= 1e-9 * Math.max(1, Math.abs(x)), `${what}: ${x} vs ${y}`);
    if (Array.isArray(x)) { assert.equal(x.length, y.length, what); return x.forEach((v, i) => close(v, y[i], `${what}[${i}]`)); }
    if (x && typeof x === 'object') { assert.deepEqual(Object.keys(x), Object.keys(y), what); return Object.keys(x).forEach(k => close(x[k], y[k], `${what}.${k}`)); }
    assert.equal(x, y, what);
  };
  assert.deepEqual([...a.kalshi.keys()], [...b.kalshi.keys()]);
  for (const [t, ka] of a.kalshi) {
    const kb = b.kalshi.get(t);
    close(ka.tape.rows, kb.tape.rows, t + ' tape'); close(ka.dots.rows, kb.dots.rows, t + ' dots'); close(ka.cols, kb.cols, t + ' cols'); close(ka.totals, kb.totals, t + ' totals');
  }
  close(a.spot.tape.rows, b.spot.tape.rows, 'spot tape'); close(a.spot.totals, b.spot.totals, 'spot totals');
  assert.equal(b.kalshi.get('KXBTC15M-T').totals.trades, 5);
  assert.equal(b.spot.tape.rows.reduce((n, g) => n + g.count, 0), 4);
  // A raw delta after the aggregated reset adds one trade each.
  const next = {contract: 1, session: 's1', now_ms: NOW, full: false, sections: {}, candles: null, series: {kalshi_trades: {reset: false, last_seq: 7, columns: cols([{seq: 7, ts: NOW - 100, ticker: 'KXBTC15M-T', id: 'z', yes: 50, qty: 1, taker: 'yes', block: false}], ['seq', 'ts', 'ticker', 'id', 'yes', 'qty', 'taker', 'block'])}}};
  b.ingest(next);
  assert.equal(b.kalshi.get('KXBTC15M-T').totals.trades, 6);
});

/* Every point of the 5 Hz line is measured against the target of its own window. */
test('model: earlier windows keep their own target; the distance line breaks at each close, the price line joins', () => {
  const r = fullReply({previous_market: {ticker: 'P', close_ms: OPEN, strike: 62200, expiration_value: STRIKE, result: 'yes', status: 'determined'}});
  const rows = [];
  for (let ts = OPEN - 20_000; ts < OPEN + 10_000; ts += 200) rows.push({seq: rows.length + 1, ts, v: 62300, a: null});
  r.series.brti = {reset: true, last_seq: rows.length, columns: cols(rows, ['seq', 'ts', 'v', 'a'])};
  const m = modelOf(r), s = m.series.brti;
  const before = s.t.findIndex(t => t >= (OPEN - 10_000) / 1000), after = s.t.findIndex(t => t >= (OPEN + 5000) / 1000);
  assert.equal(s.dist[before], 62300 - 62200, 'previous window against its own target');
  assert.equal(s.dist[after], 62300 - STRIKE, 'current window against the current target');
  const edge = s.t.findIndex((t, i) => i > 0 && s.dist[i] === null && s.price[i] === undefined);
  assert.ok(edge > 0 && s.t[edge] < OPEN / 1000 && s.t[edge + 1] >= OPEN / 1000, 'one boundary row at the close');
  assert.equal(s.t.length, rows.length + 1);
  // The two windows are drawn as separate series (even and odd window index), each null in the other's span.
  const own = i => (s.distA[i] !== null ? 'A' : s.distB[i] !== null ? 'B' : null);
  assert.ok(own(before) && own(after) && own(before) !== own(after));
  assert.equal(s[own(before) === 'A' ? 'distA' : 'distB'][before], s.dist[before]);
  assert.equal(s.distA[edge], null); assert.equal(s.distB[edge], null);
  const q = m.series.quotes;
  assert.deepEqual([q.bidA[0], q.bidB[0], q.bidA[2], q.bidB[2]], [10, null, null, 48], 'each contract in its own quote series');
  const w = m.windows.find(x => x.open === OPEN - 900_000), c = m.windows[m.windows.length - 1];
  assert.deepEqual([w.strike, w.strikeFrom, w.settled], [62200, 'kalshi', STRIKE], 'settled = the next window\'s target');
  assert.deepEqual([c.open, c.strike, c.settled], [OPEN, STRIKE, null]);
});
test('model: a window without a Kalshi target gets the settlement computed from the saved one-second ticks', () => {
  const r = fullReply();
  const prevOpen = OPEN - 900_000, rows = [];
  for (let ts = prevOpen - 60_000; ts < prevOpen; ts += 1000) rows.push({seq: rows.length + 1, ts, v: 62100.004, a: null});
  for (let ts = prevOpen; ts < NOW; ts += 1000) rows.push({seq: rows.length + 1, ts, v: 62300, a: null});
  r.series.brti = {reset: true, last_seq: rows.length, columns: cols(rows, ['seq', 'ts', 'v', 'a'])};
  const store = new A.Store().ingest(quoteIn(r, prevOpen)), m = store.model();
  const w = m.windows.find(x => x.open === prevOpen);
  assert.deepEqual([w.listed, w.strike, w.strikeFrom], [true, 62100, 'computed']);
  const i = m.series.brti.t.findIndex(t => t >= (prevOpen + 100_000) / 1000);
  assert.ok(Math.abs(m.series.brti.dist[i] - 200) < 1e-9);
  assert.equal(w.halfway.brti, 62300, 'halfway tick from the series when the landmarks do not cover the window');
  // Kalshi's settled list arriving later replaces the computed target and redraws the window.
  store.ingest({contract: 1, session: 's1', now_ms: NOW, full: false, series: {}, candles: null,
    sections: {previous_windows: sec({count: 1, windows: [{ticker: 'P', open_ms: prevOpen, close_ms: OPEN, strike: 62150, settlement: STRIKE, result: 'yes'}]}, 5)}});
  const m2 = store.model();
  assert.ok(Math.abs(m2.series.brti.dist[i] - 150) < 1e-9);
  assert.equal(m2.windows.find(x => x.open === prevOpen).strikeFrom, 'kalshi');
});
test('model: Kalshi contracts per bucket and taker side, every market held, buckets on multiples of the width', () => {
  const m = modelOf(fullReply());
  const x1 = NOW / 1000, b = m.tradeBuckets(x1 - 10, x1, 5);
  assert.equal(b.start % 5, 0);
  let yes = 0, no = 0;
  for (let i = 0; i < b.n; i++) { yes += b.yes[i]; no += b.no[i]; }
  assert.equal(yes, 2 + 100 + 1, 'YES takers of both markets');
  assert.equal(no, 15);
  const k = Math.floor((Math.floor((NOW - 900) / 1000) + 0.5 - b.start) / 5);
  assert.ok(b.yes[k] >= 100, 'the block trade sits in its bucket');
});

/* One second after a close the Strip trend line does not stretch a few dollars over its whole height. */
test('Strip trend line spans at least a quarter of the window\'s 1 sd move', () => {
  global.window = global.window || {KSD: {format: F, scale: S, derive: D}};
  require('../js/charts.js');
  const CH = global.window.KSD.charts;
  const ys = [];
  const ctx = new Proxy({}, {get: (o, k) => (k in o ? o[k] : ['moveTo', 'lineTo', 'arc'].includes(k) ? (x, y) => ys.push(y) : () => {}), set: (o, k, v) => { o[k] = v; return true; }});
  const canvas = {clientWidth: 400, clientHeight: 120, width: 0, height: 0, getContext: () => ctx};
  const open = 1_800_000_000_000, strike = 63406.83;
  // BRTI 63,406.83 → 63,414.17 in the first 0.6 s, window sd 15.8 bp.
  const brti = {t: [open / 1000, open / 1000 + 0.6], dist: [0, 7.34], price: [strike, strike + 7.34]};
  const model = {market: {strikeState: 'confirmed', openMs: open, closeMs: open + 900_000}, series: {brti}, nowMs: open + 1000,
    typical: {sdBp: 15.8, usdPerBp: strike / 1e4}};
  ys.length = 0;
  CH.drawSparkline(canvas, model, {fg: '#fff', target: '#fa0', label: '#888', up: '#0f0', down: '#f00'}, true);
  const line = ys.slice(2, 4), span = Math.abs(line[1] - line[0]);   // the target rule, then the BRTI line
  assert.ok(span / (120 - 18) < 0.35, `a $7.34 move spans ${(span / 102 * 100).toFixed(0)}% of the height`);
  assert.ok(span > 5, 'and still shows');
});

/* A window Kalshi never listed (the weekly pause, an outage) has no target, shading, halfway, settlement or
 * result, however complete the one-second ticks are. */
test('model: a window with no sign that Kalshi listed it gets no target, settlement or halfway', () => {
  const r = fullReply();
  const prevOpen = OPEN - 900_000, rows = [];
  for (let ts = prevOpen - 60_000; ts < NOW; ts += 1000) rows.push({seq: rows.length + 1, ts, v: 62300, a: null});
  r.series.brti = {reset: true, last_seq: rows.length, columns: cols(rows, ['seq', 'ts', 'v', 'a'])};
  const m = modelOf(r), w = m.windows.find(x => x.open === prevOpen), c = m.windows[m.windows.length - 1];
  assert.deepEqual([w.listed, w.strike, w.strikeFrom, w.settled, w.halfway], [false, null, null, null, null]);
  assert.deepEqual([c.listed, c.strike], [true, STRIKE], 'the bound market is listed');
  const i = m.series.brti.t.findIndex(t => t >= (prevOpen + 100_000) / 1000);
  assert.equal(m.series.brti.dist[i], null, 'no distance without a target');
  assert.equal(m.series.brti.price[i], 62300, 'the BRTI line itself is there');
  assert.equal(m.previous, null, 'no listed window has closed');
});

/* The weekly Thursday pause, 03:00-05:00 ET, with made-up prices. */
const PAUSE = JSON.parse(fs.readFileSync(path.join(__dirname, '../../tests/fixtures/pause.json'), 'utf8'));
const PAUSE_END = 1_795_082_400_000; // 05:00 ET
function pauseReply(nowMs, over = {}) {
  const b = PAUSE.brti, rows = [];
  for (let i = 0; i < b.value_e8.length; i++) {
    const ts = b.start_ms + i * b.step_ms;
    if (ts > nowMs) break;
    rows.push({seq: rows.length + 1, ts, v: b.value_e8[i] / 1e8, a: null});
  }
  const q = PAUSE.quotes.filter(x => x[0] <= nowMs).map((x, i) => ({seq: i + 1, ts: x[0], ticker: x[1], bid: x[2], ask: x[3], bid_size: 1, ask_size: 1}));
  const sections = {
    clock: sec({now_ms: nowMs}), market: sec(null), benchmark: sec({state: 'live', value: rows.length ? rows[rows.length - 1].v : null, channel: '5hz'}),
    benchmark_horizons: sec({horizons: [], target_path: null}), quotes: sec({valid: false}), book: sec({bids: [], asks: [], synced: false}),
    flow: sec({}), microstructure: sec({}), sources: sec([]), previous_market: sec(null), rollover: sec(null), diagnostics: sec({}),
    context: sec({}), context_horizons: sec({horizons: [], deviation: null}),
    previous_windows: sec({count: PAUSE.settled_before_pause.length, windows: PAUSE.settled_before_pause}),
    calendar: sec({kalshi_pause: {active: nowMs >= PAUSE_END - 7_200_000 && nowMs < PAUSE_END, start_ms: PAUSE_END - 7_200_000, end_ms: PAUSE_END}})
  };
  for (const [k, v] of Object.entries(over)) sections[k] = sec(v, 2);
  return {contract: 1, session: 'p', now_ms: nowMs, full: true, sections, candles: null,
    series: {brti: {reset: true, last_seq: rows.length, columns: cols(rows, ['seq', 'ts', 'v', 'a'])},
      quotes: {reset: true, last_seq: q.length, columns: cols(q, ['seq', 'ts', 'ticker', 'bid', 'ask', 'bid_size', 'ask_size'])}}};
}
const LAST_BEFORE = PAUSE.settled_before_pause[0];
test('pause: at 04:50 ET no window of the chart has a target, and Previous shows the last window Kalshi listed', () => {
  assert.equal(LAST_BEFORE.ticker, 'KXBTC15M-26NOV190300-00');
  const m = modelOf(pauseReply(PAUSE_END - 600_000));
  assert.equal(m.market, null);
  assert.deepEqual(m.windows.map(w => w.open), [PAUSE_END - 2_700_000, PAUSE_END - 1_800_000, PAUSE_END - 900_000], '04:15, 04:30, 04:45');
  for (const w of m.windows) assert.deepEqual([w.listed, w.strike, w.settled, w.halfway], [false, null, null, null], 'window ' + w.open);
  const s = m.series.brti;
  assert.ok(s.price.filter(Number.isFinite).length > 2000, 'the BRTI line draws through the pause');
  assert.ok(s.dist.every(v => v === null || v === undefined), 'no distance from an invented target');
  const p = m.previous;
  assert.deepEqual(p.window, [LAST_BEFORE.open_ms, LAST_BEFORE.close_ms], '02:45-03:00 ET');
  assert.deepEqual([p.ticker, p.target, p.settled, p.result], ['KXBTC15M-26NOV190300-00', 59767.38, 59789.71, 'yes']);
  assert.deepEqual([p.targetComputed, p.settledComputed, p.resultComputed], [false, false, false]);
});
test('pause: the first market after it binds without a strike; the hero and the chart take the computed target', () => {
  const fm = PAUSE.first_market, now = PAUSE_END + 4_000;
  const mk = {ticker: fm.ticker, event_ticker: 'KXBTC15M-26NOV190515', title: 'BTC', open_ms: fm.open_ms, close_ms: fm.close_ms, strike: null,
    strike_type: 'greater_or_equal', status: 'active', selection_state: 'current', strike_source: null, strike_decimals: 2};
  const m = modelOf(pauseReply(now, {market: mk}));
  assert.deepEqual([m.market.strike, m.market.strikeState], [fm.floor_strike, 'computed']);
  const last = m.series.brti.price.filter(Number.isFinite).pop();
  assert.ok(Math.abs(m.brti.distance - (last - fm.floor_strike)) < 1e-9);
  const byOpen = Object.fromEntries(m.windows.map(w => [w.open, w]));
  assert.deepEqual([byOpen[fm.open_ms].listed, byOpen[fm.open_ms].strike, byOpen[fm.open_ms].strikeFrom], [true, fm.floor_strike, 'computed']);
  for (const open of [PAUSE_END - 1_800_000, PAUSE_END - 900_000]) assert.deepEqual([byOpen[open].listed, byOpen[open].strike, byOpen[open].settled], [false, null, null]);
  const p = m.previous;
  assert.deepEqual([p.window, p.ticker, p.result, p.resultComputed], [[LAST_BEFORE.open_ms, LAST_BEFORE.close_ms], LAST_BEFORE.ticker, 'yes', false]);
  // Its recorded quotes are listing evidence too.
  assert.ok(m.series.quotes.t.length > 0);
});
test('pause: running through it, the expired market\'s own window is the previous one, and later windows have no target', () => {
  const now = LAST_BEFORE.close_ms + 20 * 60_000; // 03:20 ET
  const mk = {ticker: LAST_BEFORE.ticker, event_ticker: 'KXBTC15M-26NOV190300', title: 'BTC', open_ms: LAST_BEFORE.open_ms, close_ms: LAST_BEFORE.close_ms,
    strike: LAST_BEFORE.strike, strike_type: 'greater_or_equal', status: 'closed', selection_state: 'expired', strike_source: 'confirmed', strike_decimals: 2};
  const before = PAUSE.settled_before_pause[1];
  const pm = {ticker: before.ticker, close_ms: before.close_ms, strike: before.strike, expiration_value: before.settlement, result: before.result, status: 'finalized'};
  const m = modelOf(pauseReply(now, {market: mk, previous_market: pm}));
  assert.deepEqual(m.previous.window, [LAST_BEFORE.open_ms, LAST_BEFORE.close_ms]);
  assert.deepEqual([m.previous.settled, m.previous.result], [59789.71, 'yes']);
  const byOpen = Object.fromEntries(m.windows.map(w => [w.open, w]));
  assert.deepEqual([byOpen[LAST_BEFORE.open_ms].strike, byOpen[LAST_BEFORE.open_ms].settled], [59767.38, 59789.71]);
  for (const open of [LAST_BEFORE.close_ms, LAST_BEFORE.close_ms + 900_000]) assert.deepEqual([byOpen[open].listed, byOpen[open].strike], [false, null]);
});
test('exchange state while no market is current: no market listed, the next open during the weekly pause', () => {
  const clock = ms => F.clock(ms, false);
  assert.equal(D.exchangeText({current: true, calendar: null}, clock), null);
  assert.equal(D.exchangeText({current: false, calendar: {kalshi_pause: {active: false, start_ms: 1, end_ms: 2}}}, clock), 'No market listed');
  const t = D.exchangeText(modelOf(pauseReply(PAUSE_END - 600_000)), clock);
  assert.equal(t, 'No market listed · opens ' + F.clock(PAUSE_END, false));
});
test('a Coinbase window states what was measured: unseen seconds and trade-id gaps apart', () => {
  // A sub-second restart gap with continuous ids: "of … seen", no missed ids.
  assert.equal(D.windowSeen({observed_ms: 899111, unobserved_ms: 889, gap_count: 0}), '14:59 of 15:00 seen');
  // Both ends never read the same: 14:58.1 seen of 14:58.9 is "14:58 of 14:59".
  assert.equal(D.windowSeen({observed_ms: 898100, unobserved_ms: 800, gap_count: 0}), '14:58 of 14:59 seen');
  // A seen-throughout window says nothing.
  assert.equal(D.windowSeen({observed_ms: 900000, unobserved_ms: 0, gap_count: 0}), '');
  // A real id gap names the missed ids; with unseen time both are stated.
  assert.equal(D.windowSeen({observed_ms: 900000, unobserved_ms: 0, gap_count: 2}), 'trade ids missed');
  assert.equal(D.windowSeen({observed_ms: 504000, unobserved_ms: 396000, gap_count: 1}), '8:24 of 15:00 seen · trade ids missed');
});
test('YES price tags stack above the contracts strip, never on its key', () => {
  global.window = {KSD: {format: F, scale: S, derive: D}};
  delete require.cache[require.resolve('../js/charts.js')];
  require('../js/charts.js');
  const CH = global.window.KSD.charts, top = 0, lineBottom = 300, h = 18;
  // Ask 8.1 and bid 8 both near the bottom of the price area: both tags end above the strip.
  let t = CH.stackTags([296, 298], top, lineBottom, h);
  assert.ok(t.every(v => v >= top && v + h <= lineBottom), JSON.stringify(t));
  assert.ok(t[1] >= t[0] + h, 'the tags do not overlap');
  // Apart, each tag stays centred on its price.
  assert.deepEqual(CH.stackTags([100, 200], top, lineBottom, h), [91, 191]);
  // Close together in the middle, they stack downward from the first one's place.
  t = CH.stackTags([150, 152], top, lineBottom, h);
  assert.equal(t[1] - t[0], h);
  // One tag at the very bottom is lifted clear of the strip.
  assert.deepEqual(CH.stackTags([310], top, lineBottom, h), [282]);
});
