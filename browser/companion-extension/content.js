/* Kalshi Trading toolbar: layout, rollover follow, ticket hotkeys, quantity
   presets and optional per-side memory. It fills fields only; the order is
   sent exclusively with Kalshi's own button, which this script never clicks. */
(() => {
  'use strict';
  if (document.getElementById('ksd-window-controls')) return;
  const P = globalThis.KalshiPolicy;
  // State lives in data attributes on <html>: Kalshi's React tree rewrites the
  // html className, and may drop foreign nodes, so both are re-applied when lost.
  const root = document.documentElement;
  const flag = (name, on) => { if (on) root.setAttribute('data-ksd-' + name, ''); else root.removeAttribute('data-ksd-' + name); };
  flag('companion', true);

  const PRESETS = [1, 5, 10, 25, 100];
  const WIDTHS = P.WIDTHS;
  const prefs = {compact: true, chart: false, follow: true, remember: false};
  let memory = {yes: {}, no: {}};

  // ---------- toolbar ----------
  const bar = document.createElement('div');
  bar.id = 'ksd-window-controls';
  bar.setAttribute('role', 'toolbar');
  bar.setAttribute('aria-label', 'Kalshi window');
  const row1 = document.createElement('div');
  const row2 = document.createElement('div');
  row1.className = row2.className = 'ksd-row';
  // Row 3: Kalshi's target and live price, read from Kalshi's page each second.
  const row3 = document.createElement('div');
  row3.className = 'ksd-row ksd-quote';
  row3.hidden = true;
  bar.append(row1, row2, row3);

  function el(tag, parent, props = {}) {
    const node = document.createElement(tag);
    Object.assign(node, props);
    parent.append(node);
    return node;
  }
  function button(parent, label, title, onClick, cls) {
    const b = el('button', parent, {type: 'button', textContent: label, title});
    b.setAttribute('aria-label', title);
    if (cls) b.className = cls;
    b.addEventListener('click', onClick);
    return b;
  }

  // Row 1: follow state, market clock, status, window controls.
  const followButton = button(row1, 'Follow', 'Follow the next BTC 15m market at each close', () => {
    prefs.follow = !prefs.follow; heldSticky = false; save(); apply(); updateHold(); if (prefs.follow) check('follow-on');
  });
  const nextButton = button(row1, 'Next ▸', 'Open the market that is open now', () => {}, 'ksd-next');
  nextButton.hidden = true;
  const clock = el('span', row1, {className: 'ksd-clock', title: 'Time left in the market on this page'});
  const status = el('span', row1, {className: 'ksd-status', role: 'status'});
  button(row1, '−', 'Minimize Kalshi', () => send({action: 'minimize'}));
  button(row1, '□', 'Maximize or restore Kalshi', () => send({action: 'maximize'}));
  button(row1, '⛶', 'Fullscreen or restore Kalshi', () => send({action: 'fullscreen'}));

  // Row 2: quantity presets and the menu (layout options, widths, memory, hotkeys).
  // The preset row shows the ticket's own unit: "$" (Dollars) or Shares/Contracts.
  const unitLabel = el('span', row2, {className: 'ksd-label', textContent: 'Qty'});
  const presetButtons = PRESETS.map(n => button(row2, String(n), '', () => preset(n), 'ksd-preset'));
  let unit = 'Qty';
  function showUnit(next) {
    if (next === unit && unitLabel.textContent) return;
    unit = next;
    unitLabel.textContent = unit;
    presetButtons.forEach((b, i) => {
      const n = PRESETS[i];
      b.textContent = unit === '$' ? '$' + n : String(n);
      b.title = unit === '$' ? 'Set Dollars to $' + n : unit === 'Qty' ? 'Set the ticket quantity to ' + n : 'Set ' + unit + ' to ' + n;
      b.setAttribute('aria-label', b.title);
    });
  }
  showUnit('Qty');
  el('span', row2, {className: 'ksd-spacer'});
  const HOTKEYS = [
    ['Alt+Y', 'Y', 'select Yes / Up'],
    ['Alt+N', 'N', 'select No / Down'],
    ['Alt+P', 'P', 'price field'],
    ['Alt+Q', 'Q', 'quantity field'],
  ];
  const helpText = 'Hotkeys\n' + HOTKEYS.map(([a, b, what]) => `${a} (or ${b} outside a field): ${what}`).join('\n');
  const menuButton = button(row2, '⋯', helpText, () => {
    panel.hidden = !panel.hidden;
    menuButton.setAttribute('aria-expanded', String(!panel.hidden));
  });
  menuButton.setAttribute('aria-label', 'Hotkeys and options');
  menuButton.setAttribute('aria-expanded', 'false');
  const panel = el('div', bar, {className: 'ksd-panel', hidden: true});
  const options = el('div', panel, {className: 'ksd-row'});
  const btc = el('a', options, {textContent: 'BTC 15m', title: 'Current Bitcoin 15-minute market', href: P.SERIES_URL});
  btc.setAttribute('aria-label', btc.title);
  const compact = button(options, 'Compact', 'Hide Kalshi\'s chart and bottom navigation', () => {
    prefs.compact = !prefs.compact; apply(); save();
  });
  const chart = button(options, 'Chart', 'Show or hide the Kalshi chart in compact layout', () => {
    prefs.chart = !prefs.chart; apply(); save();
  });
  const rememberButton = button(options, 'Mem', 'Remember the last quantity and price for each side', () => {
    prefs.remember = !prefs.remember; save(); apply(); if (prefs.remember) restore(true);
  });
  const widths = el('div', panel, {className: 'ksd-row'});
  el('span', widths, {className: 'ksd-label', textContent: 'Width'});
  const widthButtons = WIDTHS.map(width => button(widths, String(width), 'Window width ' + width + ' px', () => send({action: 'width', width})));
  const keys = el('div', panel, {className: 'ksd-keys'});
  for (const [a, b, what] of HOTKEYS) {
    const line = el('div', keys);
    el('kbd', line, {textContent: a});
    el('span', line, {textContent: ' or '});
    el('kbd', line, {textContent: b});
    el('span', line, {textContent: ' ' + what});
  }
  el('div', keys, {className: 'ksd-note', textContent: 'Single letters act when no text field is focused.'});
  const targetLabel = el('span', row3, {className: 'ksd-label', textContent: 'Target'});
  const targetValue = el('span', row3, {className: 'ksd-value'});
  const nowLabel = el('span', row3, {className: 'ksd-label', textContent: 'Now'});
  const nowValue = el('span', row3, {className: 'ksd-value'});
  const nowChange = el('span', row3, {className: 'ksd-change'});

  root.append(bar);
  // Kalshi's order sheet closes on a pointer press or focus outside it. Presses
  // on the toolbar stay here and keep focus where it was (e.g. in the ticket).
  bar.addEventListener('pointerdown', event => event.stopPropagation());
  bar.addEventListener('mousedown', event => { event.preventDefault(); event.stopPropagation(); });
  new ResizeObserver(() => root.style.setProperty('--ksd-bar-h', bar.offsetHeight + 'px')).observe(bar);

  let statusTimer;
  function say(text, title) {
    status.textContent = text;
    status.title = title || text;
    clearTimeout(statusTimer);
    statusTimer = setTimeout(() => { status.textContent = ''; status.title = ''; }, 4000);
  }
  async function send(message) {
    try {
      const result = await chrome.runtime.sendMessage(message);
      if (!result?.ok) throw new Error('window');
      return result;
    } catch (_) {
      say('Window control unavailable');
      return null;
    }
  }
  function reflectWidth() {
    widthButtons.forEach((b, i) => b.setAttribute('aria-pressed', String(Math.abs(innerWidth - WIDTHS[i]) < 8)));
  }
  reflectWidth();
  addEventListener('resize', reflectWidth);

  function save() {
    chrome.storage.local.set({display: {compact: prefs.compact, chart: prefs.chart}, follow: prefs.follow, remember: prefs.remember}).catch(() => {});
  }
  function apply() {
    flag('companion', true);
    flag('compact', prefs.compact);
    flag('hide-chart', !prefs.chart);
    compact.setAttribute('aria-pressed', String(prefs.compact));
    chart.setAttribute('aria-pressed', String(prefs.chart || !prefs.compact));
    chart.disabled = !prefs.compact;
    followButton.setAttribute('aria-pressed', String(prefs.follow));
    rememberButton.setAttribute('aria-pressed', String(prefs.remember));
  }

  // ---------- order ticket ----------
  function visible(node) {
    const r = node.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && getComputedStyle(node).visibility !== 'hidden';
  }
  function fieldInputs(scope) {
    return [...scope.querySelectorAll('input')].filter(i => visible(i) && i.name !== 'search' &&
      !['search', 'hidden', 'checkbox', 'radio', 'email', 'password', 'submit', 'button'].includes(i.type));
  }
  // Side toggles are buttons carrying aria-pressed. Kalshi's order button has no
  // pressed state, so it can never match here.
  function isSideToggle(b) {
    return b.hasAttribute('aria-pressed') && b.type !== 'submit' &&
      !/^\s*(buy|sell|submit|place|review|confirm|sign)/i.test(b.innerText);
  }
  function findTicket() {
    const toggles = [...document.querySelectorAll('button[aria-pressed]')].filter(b => visible(b) && isSideToggle(b));
    for (const yes of toggles.filter(b => /^\s*(yes|up)\b/i.test(b.innerText))) {
      let node = yes.parentElement;
      for (let depth = 0; node && node !== document.body && depth < 12; depth++, node = node.parentElement) {
        const inputs = fieldInputs(node);
        if (!inputs.length) continue;
        const no = [...node.querySelectorAll('button[aria-pressed]')].find(b => visible(b) && isSideToggle(b) && /^\s*(no|down)\b/i.test(b.innerText));
        if (!no) continue;
        return {root: node, yes, no, inputs};
      }
    }
    return null;
  }
  function labelOf(input) {
    const own = [input.getAttribute('aria-label'), input.labels?.[0]?.innerText, input.name, input.id].filter(Boolean).join(' ');
    if (/[a-z]/i.test(own)) return own;
    let node = input.parentElement;
    for (let depth = 0; node && depth < 4; depth++, node = node.parentElement) {
      const text = node.innerText.trim();
      if (/[a-z]/i.test(text)) return text.slice(0, 80);
    }
    return '';
  }
  const PRICE = /price|limit|¢|cents?/i;
  const QUANTITY = /contract|quantity|qty|shares|amount|dollar|cost|\$/i;
  function fields(ticket) {
    if (!ticket) return {price: null, quantity: null};
    const labelled = ticket.inputs.map(input => ({input, label: labelOf(input)}));
    const price = labelled.find(x => PRICE.test(x.label) && !/contract|quantity|shares/i.test(x.label))?.input || null;
    const rest = labelled.filter(x => x.input !== price);
    const quantity = rest.find(x => QUANTITY.test(x.label))?.input || (rest.length === 1 ? rest[0].input : null);
    return {price, quantity};
  }
  function side(ticket) {
    if (!ticket) return null;
    if (ticket.yes.getAttribute('aria-pressed') === 'true') return 'yes';
    if (ticket.no.getAttribute('aria-pressed') === 'true') return 'no';
    return null;
  }
  function hasValue(input) {
    const value = (input?.value || '').trim();
    return value !== '' && !/^0*([.,]0*)?$/.test(value);
  }
  // React keeps its own copy of the value; the prototype setter plus a bubbling
  // input event is the change React's onChange handler receives.
  function setValue(input, value) {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(input, String(value));
    input.dispatchEvent(new Event('input', {bubbles: true}));
    input.dispatchEvent(new Event('change', {bubbles: true}));
  }

  // Unsent input: a ticket field the user typed into (or filled with a preset)
  // that still holds a value. Restored memory values do not count.
  const dirty = {price: false, quantity: false};
  function unsentInput() {
    const f = fields(findTicket());
    return (dirty.price && hasValue(f.price)) || (dirty.quantity && hasValue(f.quantity));
  }
  function roleOf(input) {
    const f = fields(findTicket());
    return input === f.price ? 'price' : (input === f.quantity ? 'quantity' : null);
  }
  function remember(role, input) {
    const s = side(findTicket());
    if (!prefs.remember || !s || !role) return;
    memory[s] = {...memory[s], [role]: input.value};
    chrome.storage.local.set({memory}).catch(() => {});
  }
  document.addEventListener('input', event => {
    if (!event.isTrusted || !(event.target instanceof HTMLInputElement)) return;
    const role = roleOf(event.target);
    if (!role) return;
    dirty[role] = hasValue(event.target);
    remember(role, event.target);
    updateHold();
  }, true);

  function preset(n) {
    const ticket = findTicket();
    const f = fields(ticket);
    if (!f.quantity) { say(ticket ? 'No quantity field' : 'Open the ticket with Y or N'); return; }
    f.quantity.focus();
    setValue(f.quantity, n);
    dirty.quantity = true;
    remember('quantity', f.quantity);
    updateHold();
  }

  let restoredFor = '';
  function restore(force) {
    if (!prefs.remember) return;
    const ticket = findTicket();
    const s = side(ticket);
    if (!s) return;
    const f = fields(ticket);
    const key = location.pathname + '|' + s + '|' + Boolean(f.price) + Boolean(f.quantity);
    if ((!force && key === restoredFor) || (!f.price && !f.quantity)) return;
    restoredFor = key;
    for (const role of ['quantity', 'price']) {
      const value = memory[s]?.[role];
      // Replaces Kalshi's own prefill (e.g. the limit price), never a value typed on this page.
      if (f[role] && value && !dirty[role] && f[role].value !== value) setValue(f[role], value);
    }
  }

  // ---------- hotkeys ----------
  function editable(node) {
    return node instanceof HTMLElement && (node.isContentEditable ||
      /^(INPUT|TEXTAREA|SELECT)$/.test(node.tagName));
  }
  // A plain market button labelled "Up 93¢" / "No 7¢" (no pressed state, never an order button).
  function sideOpener(action) {
    const label = action === 'yes' ? /^\s*(yes|up)\b/i : /^\s*(no|down)\b/i;
    return [...document.querySelectorAll('button')].find(b => visible(b) && !b.hasAttribute('aria-pressed') &&
      b.type !== 'submit' && label.test(b.innerText) && /\d\s*¢|\$\d|--/.test(b.innerText) &&
      !/^\s*(buy|sell|submit|place|review|confirm|sign)/i.test(b.innerText)) || null;
  }
  const KEYS = {KeyY: 'yes', KeyN: 'no', KeyP: 'price', KeyQ: 'quantity'};
  addEventListener('keydown', event => {
    const action = KEYS[event.code];
    if (!action || event.ctrlKey || event.metaKey || event.shiftKey || event.repeat) return;
    if (!event.altKey && editable(event.target)) return;
    const ticket = findTicket();
    if (!ticket) {
      // Narrow layout: the ticket is a sheet that Kalshi's own Yes/Up or No/Down
      // market button opens. Y and N press that button; P and Q need the sheet open.
      const opener = (action === 'yes' || action === 'no') && sideOpener(action);
      if (!opener) { say(action === 'yes' || action === 'no' ? 'No order ticket on this page' : 'Open the ticket with Y or N'); return; }
      event.preventDefault();
      event.stopPropagation();
      opener.click();
      setTimeout(() => findTicket()?.[action]?.focus(), 400);
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    if (action === 'yes' || action === 'no') {
      const target = ticket[action];
      if (target.getAttribute('aria-pressed') !== 'true') target.click();
      target.focus();
      return;
    }
    const input = fields(ticket)[action];
    if (!input) { say(action === 'price' ? 'No price field in this order type' : 'No quantity field'); return; }
    input.focus();
    input.select();
  }, true);

  // ---------- rollover follow ----------
  // Kalshi's page moves itself to the next event at each close. page-hold.js
  // (MAIN world) refuses that move while <html data-ksd-hold> is set: Follow
  // off, or unsent order input. Here: keep that flag current, show "Next
  // market" when held, and move to the open market if Kalshi did not.
  let market = null;
  let heldUrl = null;
  let heldSticky = false; // once Kalshi's move was refused, stay until the user acts
  let leaving = false;
  let pollTimer = null;
  const closes = new Map(); // event ticker -> close time seen in the API
  async function refreshMarket() {
    try {
      const result = await chrome.runtime.sendMessage({action: 'market'});
      if (result?.ok && result.market) {
        market = result.market;
        closes.set(market.eventTicker, Date.parse(market.closeTime));
      }
      return !!result?.ok;
    } catch (_) {
      return false;
    }
  }
  function stale() {
    const page = P.pageEventTicker(location.href);
    return !!(market && page && page !== market.eventTicker && Date.parse(market.closeTime) > Date.now());
  }
  function updateHold() {
    flag('hold', !leaving && P.isBtc15mPage(location.href) && (!prefs.follow || heldSticky || unsentInput()));
  }
  function go(to, reason) {
    leaving = true;
    flag('hold', false);
    const entry = {utc: new Date().toISOString(), from: location.href, to, reason};
    console.info('[ksd] rollover', JSON.stringify(entry));
    chrome.storage.local.get('followLog').then(saved => {
      const log = [...(saved.followLog || []), entry].slice(-20);
      return chrome.storage.local.set({followLog: log});
    }).catch(() => {}).finally(() => location.assign(to));
  }
  function nextUrl() {
    return market && stale() ? P.marketUrl(market.eventTicker, location.href) : heldUrl;
  }
  function showNext() {
    nextButton.hidden = !nextUrl();
  }
  nextButton.addEventListener('click', () => { const to = nextUrl(); if (to) go(to, 'next-button'); });
  document.addEventListener('ksd-held', event => {
    if (typeof event.detail !== 'string' || !P.isKalshi(event.detail)) return;
    heldUrl = event.detail;
    heldSticky = true;
    showNext();
    say(prefs.follow ? 'Held: unsent input' : 'Held: Follow off',
      prefs.follow ? 'Staying on this market: the ticket has unsent input' : 'Staying on this market: Follow is off');
  });
  async function check(reason) {
    if (!P.isBtc15mPage(location.href) || leaving) { nextButton.hidden = true; return; }
    await refreshMarket();
    if (stale() && prefs.follow && !heldSticky && !unsentInput()) { go(P.marketUrl(market.eventTicker, location.href), reason); return; }
    // Back on the open market (the API can list the new window ~30 s late).
    if (market && Date.parse(market.closeTime) > Date.now() && P.pageEventTicker(location.href) === market.eventTicker) {
      heldUrl = null;
      heldSticky = false;
    }
    showNext();
  }
  // After each close, ask the API once (then every 2 s, up to 90 s, until it
  // lists the new window).
  function scheduleClose() {
    clearTimeout(pollTimer);
    const boundary = Date.now() + P.msToNextClose(Date.now());
    pollTimer = setTimeout(async function poll(tries = 0) {
      await check('close');
      const rolled = market && Date.parse(market.closeTime) > boundary;
      if (!rolled && tries < 45) pollTimer = setTimeout(() => poll(tries + 1), 2000);
      else scheduleClose();
    }, boundary - Date.now() + 1500);
  }
  document.addEventListener('visibilitychange', () => { if (!document.hidden) check('visible'); });

  function tick() {
    updateHold();
    showQuote();
    const quantity = fields(findTicket()).quantity;
    if (quantity) showUnit(unitOf(quantity));
    const page = P.pageEventTicker(location.href);
    if (!P.isBtc15mPage(location.href) || !page) { clock.textContent = ''; return; }
    const current = market && Date.parse(market.closeTime) > Date.now();
    if ((current && page !== market.eventTicker) || closes.get(page) <= Date.now() || heldSticky) { clock.textContent = 'closed'; return; }
    const left = current ? Date.parse(market.closeTime) - Date.now() : P.msToNextClose(Date.now());
    const seconds = Math.max(0, Math.floor(left / 1000));
    clock.textContent = String(Math.floor(seconds / 60)).padStart(2, '0') + ':' + String(seconds % 60).padStart(2, '0');
  }
  setInterval(tick, 1000);

  // Messages from the service worker (a link to a blocked host was closed).
  chrome.runtime.onMessage.addListener(message => {
    if (message?.type === 'blocked' && typeof message.host === 'string') say('Blocked ' + message.host);
  });

  // ---------- target, live price and ticket unit ----------
  function unitOf(input) {
    const label = labelOf(input);
    if (/dollar|amount|cost|\$/i.test(label)) return '$';
    if (/contract/i.test(label)) return 'Contracts';
    if (/share/i.test(label)) return 'Shares';
    return 'Qty';
  }
  // Kalshi's strip: "TO BEAT / $63,003.38 / 7:15pm ET / NOW / $62,664.62 / -$338.76 (-0.538%)",
  // with FINAL in place of NOW once the market has closed.
  let quoteStrip = null;
  function findQuoteStrip() {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (!/^\s*to beat\s*$/i.test(node.textContent)) continue;
      let el = node.parentElement;
      for (let depth = 0; el && depth < 5; depth++, el = el.parentElement) {
        if (bar.contains(el)) break;
        if (/(^|\n)\s*(now|final)\s*(\n|$)/i.test(el.innerText)) return el;
      }
    }
    return null;
  }
  function showQuote() {
    if (!quoteStrip?.isConnected) quoteStrip = P.isBtc15mPage(location.href) ? findQuoteStrip() : null;
    const lines = quoteStrip ? quoteStrip.innerText.split('\n').map(t => t.trim()).filter(Boolean) : [];
    const q = P.quoteFromLines(lines);
    row3.hidden = !q.target && !q.priced;
    if (row3.hidden) return;
    targetValue.textContent = q.target || '—';
    nowLabel.textContent = q.nowLabel;
    nowValue.textContent = q.now || '—';
    nowChange.textContent = q.change;
    // The live price in the colour Kalshi's page gives it.
    const source = q.priced && [...quoteStrip.querySelectorAll('*')].find(e => e.children.length === 0 && e.textContent.trim() === q.now);
    nowValue.style.color = source ? getComputedStyle(source).color : '';
    nowChange.style.color = nowValue.style.color;
  }

  // Narrow layout: Kalshi's market row (Up/Down price buttons that open the order
  // sheet, and the "Your position" line and its panel when signed in) is pinned
  // to the bottom of the window by content.css.
  let marketRow = null;
  const rowSize = new ResizeObserver(() => root.style.setProperty('--ksd-row-h', (marketRow?.offsetHeight || 0) + 'px'));
  function markMarketRow() {
    const pill = [...document.querySelectorAll('button[data-testid="price-pill"]')].find(b => visible(b) && /^\s*(up|yes)\b/i.test(b.innerText));
    const row = pill?.closest('.list-item-hover')?.parentElement || null;
    if (row === marketRow) return;
    if (marketRow) { marketRow.removeAttribute('data-ksd-market-row'); rowSize.unobserve(marketRow); }
    marketRow = row;
    if (row) { row.setAttribute('data-ksd-market-row', ''); rowSize.observe(row); }
    root.style.setProperty('--ksd-row-h', (row?.offsetHeight || 0) + 'px');
  }

  // ---------- compact layout markers ----------
  // The observed chart has several single-child layout shells. Never hide a
  // shell containing a form/control/dialog or anything other than that chart.
  const CONTROLS = 'input,button,select,textarea,form,[role="dialog"]';
  // Kalshi's chart: the svg with test id knockout-chart-ready, or, from a close
  // until Kalshi publishes the new target, the same svg without the test id and
  // with its other attributes unchanged (observed 2026-11-19; on the market page
  // only the chart matches PENDING_CHART).
  const CHART = 'svg[data-testid="knockout-chart-ready"]';
  const PENDING_CHART = 'svg[data-dd-excluded-activity-mutations][style*="touch-action"]';
  function chartShell() {
    const svg = document.querySelector(CHART) || (P.isBtc15mPage(location.href) ? document.querySelector(PENDING_CHART) : null);
    let shell = svg?.parentElement;
    if (!shell || shell.querySelector(CONTROLS)) return null;
    for (let depth = 0; depth < 4; depth++) {
      const parent = shell.parentElement;
      if (!parent || parent === document.body || parent === document.querySelector('main') ||
          parent.children.length !== 1 || parent.querySelector(CONTROLS)) break;
      shell = parent;
    }
    return shell;
  }
  function markPresentation() {
    for (const previous of document.querySelectorAll('[data-ksd-ticket]')) previous.removeAttribute('data-ksd-ticket');
    const nav = document.querySelector('[data-testid="navbar-top"]');
    if (nav?.parentElement) nav.parentElement.setAttribute('data-ksd-header', '');
    const ticket = findTicket();
    if (ticket) ticket.root.setAttribute('data-ksd-ticket', '');
    markMarketRow();
    const shell = chartShell();
    for (const previous of document.querySelectorAll('[data-ksd-chart-only]')) if (previous !== shell) previous.removeAttribute('data-ksd-chart-only');
    if (shell) shell.setAttribute('data-ksd-chart-only', '');
  }

  apply();
  markPresentation();
  chrome.storage.local.get(['display', 'follow', 'remember', 'memory']).then(saved => {
    if (typeof saved.display?.compact === 'boolean') prefs.compact = saved.display.compact;
    if (typeof saved.display?.chart === 'boolean') prefs.chart = saved.display.chart;
    if (typeof saved.follow === 'boolean') prefs.follow = saved.follow;
    if (typeof saved.remember === 'boolean') prefs.remember = saved.remember;
    if (saved.memory && typeof saved.memory === 'object') memory = {yes: {}, no: {}, ...saved.memory};
    apply();
    check('load');
    scheduleClose();
    restore(false);
  }).catch(() => { check('load'); scheduleClose(); });

  let scheduled = false;
  const observer = new MutationObserver(records => {
    if (scheduled || !records.some(record => !bar.contains(record.target) &&
        (record.addedNodes.length || record.removedNodes.length || record.type === 'attributes'))) return;
    scheduled = true;
    setTimeout(() => {
      scheduled = false;
      if (!bar.isConnected) root.append(bar);
      if (!root.hasAttribute('data-ksd-companion')) apply();
      markPresentation();
      restore(false);
    }, 250);
  });
  observer.observe(root, {childList: true, subtree: true, attributes: true, attributeFilter: ['aria-pressed', 'data-ksd-companion']});
  addEventListener('pagehide', () => { observer.disconnect(); clearTimeout(statusTimer); clearTimeout(pollTimer); }, {once: true});
})();
