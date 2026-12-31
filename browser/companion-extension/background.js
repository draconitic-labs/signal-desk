/* Navigation lock, window guards, window controls and the open-market lookup. */
'use strict';
importScripts('policy.js');
const P = self.KalshiPolicy;
const BLOCKED_PAGE = chrome.runtime.getURL('blocked.html');

async function installRules() {
  const existing = await chrome.declarativeNetRequest.getDynamicRules();
  await chrome.declarativeNetRequest.updateDynamicRules({
    removeRuleIds: existing.map(rule => rule.id), addRules: P.buildRules(),
  });
}
chrome.runtime.onInstalled.addListener(() => { installRules().catch(console.error); });
chrome.runtime.onStartup.addListener(() => { installRules().catch(console.error); });

async function sessionHosts() {
  const rules = await chrome.declarativeNetRequest.getSessionRules();
  return rules.flatMap(rule => rule.condition.requestDomains || []);
}

async function record(url, how) {
  const entry = {utc: new Date().toISOString(), url, how};
  console.info('[ksd] blocked', JSON.stringify(entry));
  const saved = await chrome.storage.session.get('blocked');
  await chrome.storage.session.set({blocked: [...(saved.blocked || []), entry].slice(-20)});
}

function hostOf(url) {
  try { return new URL(url).hostname; } catch (_) { return url; }
}

// Tabs never stay on a foreign page or in a tabbed browser window.
const handled = new Set(); // tabs already being closed or moved (onCreated and onUpdated both fire)
async function guard(tab, url) {
  if (!url || !Number.isInteger(tab.id) || handled.has(tab.id)) return;
  const kind = P.classifyTop(url, await sessionHosts());
  let windowType = 'normal';
  try { windowType = (await chrome.windows.get(tab.windowId)).type; } catch (_) { return; }
  if (handled.has(tab.id)) return; // checked again after the awaits; no await until handled.add
  if (kind === 'newtab') {
    handled.add(tab.id);
    await chrome.tabs.remove(tab.id);
    return;
  }
  if (kind === 'blocked') {
    const closing = windowType === 'normal' && Number.isInteger(tab.openerTabId);
    if (closing) handled.add(tab.id);
    await record(url, closing ? 'closed-new-window' : 'blocked-page');
    if (closing) {
      // A link opened a foreign site in a new window: close it, tell the opener.
      chrome.tabs.sendMessage(tab.openerTabId, {type: 'blocked', host: hostOf(url)}).catch(() => {});
      await chrome.tabs.remove(tab.id);
    } else {
      await chrome.tabs.update(tab.id, {url: BLOCKED_PAGE + '#' + encodeURIComponent(url)});
    }
    return;
  }
  if (windowType === 'normal' && (kind === 'allowed' || kind === 'extension')) {
    // Kalshi pages opened with target=_blank move into a chromeless popup window.
    handled.add(tab.id);
    let source = {};
    try { source = await chrome.windows.get(tab.windowId); } catch (_) { /* window already gone */ }
    await chrome.windows.create({url, type: 'popup', width: Math.max(320, source.width || 400),
      height: Math.max(400, source.height || 820), left: source.left, top: source.top});
    await chrome.tabs.remove(tab.id);
  }
}

chrome.tabs.onCreated.addListener(tab => { guard(tab, tab.pendingUrl || tab.url).catch(console.error); });
chrome.tabs.onRemoved.addListener(tabId => handled.delete(tabId));
chrome.tabs.onUpdated.addListener((tabId, change, tab) => {
  if (change.url) guard(tab, change.url).catch(console.error);
});

async function openMarket() {
  const response = await fetch(P.OPEN_MARKETS_API, {cache: 'no-store', credentials: 'omit'});
  if (!response.ok) throw new Error('HTTP ' + response.status);
  return P.currentMarket(await response.json(), Date.now());
}

async function windowAction(message, windowId) {
  const current = await chrome.windows.get(windowId);
  if (message.action === 'minimize') {
    await chrome.windows.update(windowId, {state: 'minimized'});
  } else if (message.action === 'maximize' || message.action === 'fullscreen') {
    const next = message.action === 'maximize' ? 'maximized' : 'fullscreen';
    await chrome.windows.update(windowId, {state: current.state === next ? 'normal' : next});
  } else if (message.action === 'width' && P.WIDTHS.includes(message.width)) {
    if (current.state !== 'normal') await chrome.windows.update(windowId, {state: 'normal'});
    await chrome.windows.update(windowId, {width: message.width, height: Math.max(300, Math.min(current.height || 820, 900))});
  } else {
    throw new Error('unsupported');
  }
}

async function allowHost(host) {
  if (typeof host !== 'string' || !/^[a-z0-9.-]+$/i.test(host)) throw new Error('host');
  const rules = await chrome.declarativeNetRequest.getSessionRules();
  const id = rules.reduce((max, rule) => Math.max(max, rule.id), 100) + 1;
  await chrome.declarativeNetRequest.updateSessionRules({addRules: [P.sessionAllowRule(id, host.toLowerCase())]});
}

chrome.runtime.onMessage.addListener((message, sender, respond) => {
  const fromKalshi = P.isKalshi(sender.url) && Number.isInteger(sender.tab?.windowId);
  const fromBlockedPage = typeof sender.url === 'string' && sender.url.startsWith(BLOCKED_PAGE);
  let work = null;
  if (fromKalshi && message?.action === 'market') {
    work = openMarket().then(market => ({ok: true, market}));
  } else if (fromKalshi && ['minimize', 'maximize', 'fullscreen', 'width'].includes(message?.action)) {
    work = windowAction(message, sender.tab.windowId).then(() => ({ok: true}));
  } else if (fromBlockedPage && message?.action === 'allow-host') {
    work = allowHost(message.host).then(() => ({ok: true}));
  }
  if (!work) return;
  work.then(respond, error => respond({ok: false, error: String(error?.message || error)}));
  return true;
});
