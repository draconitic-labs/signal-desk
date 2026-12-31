#!/usr/bin/env node
/* Runs the KWin dock script against a simulated KWin workspace and prints the
   Kalshi window geometry after each event, plus the registered shortcuts.
   Nothing touches the real KWin.
   Usage: node scripts/kwin/dock-dry-run.js [--json] [WIDTHxHEIGHT[+X+Y] ...] */
'use strict';
const path = require('path');
const dock = require(path.join(__dirname, 'kalshi-trading-dock/contents/code/main.js'));

const OFF = 'Signal Desk';
const ON = 'Signal Desk — companion space';

function signal() {
  const handlers = [];
  const s = (...args) => handlers.forEach(h => h(...args));
  s.connect = h => handlers.push(h);
  return s;
}

function fakeWindow(resourceClass, geometry, caption) {
  return {
    resourceClass, caption, deleted: false, minimized: false, fullScreen: false, frameGeometry: {...geometry}, output: null,
    fullScreenChanged: signal(), captionChanged: signal(), outputChanged: signal(), frameGeometryChanged: signal(),
    maximizedAboutToChange: signal(), closed: signal(),
  };
}

function simulate(output) {
  const KWin = {MaximizeArea: 'MaximizeArea', FullScreenArea: 'FullScreenArea'};
  const panel = 44;
  const dashboard = fakeWindow('Signal-desk', {x: output.x + 40, y: output.y + 40, width: 1180, height: 850}, OFF);
  // The dock script must never move or resize the dashboard: only this simulation may.
  let dashboardGeometry = {...dashboard.frameGeometry};
  let simulating = false;
  Object.defineProperty(dashboard, 'frameGeometry', {
    get: () => dashboardGeometry,
    set: value => { if (!simulating) throw new Error('dock script wrote the dashboard geometry'); dashboardGeometry = value; },
  });
  const setDashboard = value => { simulating = true; dashboard.frameGeometry = value; simulating = false; };
  const start = {x: output.x + output.width - 416, y: output.y + 40, width: 400, height: 820};
  const kalshi = fakeWindow('kalshi-trading', start, 'BTC 15 min');
  const other = fakeWindow('chromium', {x: output.x, y: output.y, width: 800, height: 600}, 'Other');
  const list = [dashboard, other];
  const shortcuts = [];
  const workspace = {
    activeWindow: other,
    windowList: () => list.slice(),
    windowAdded: signal(), screensChanged: signal(), virtualScreenGeometryChanged: signal(),
    clientArea: (option, w) => option === KWin.FullScreenArea ? {...output}
      : {x: output.x, y: output.y, width: output.width, height: output.height - panel},
  };
  const events = [];
  const name = w => w === kalshi ? 'Kalshi Trading' : w === dashboard ? 'dashboard' : 'other';
  const record = label => events.push({event: label, kalshi: {...kalshi.frameGeometry}, dashboard: {...dashboard.frameGeometry},
    caption: dashboard.caption, active: name(workspace.activeWindow), kalshiMinimized: kalshi.minimized});
  const caption = text => { dashboard.caption = text; dashboard.captionChanged(); };
  dock.install(workspace, KWin, (key, fallback) => fallback,
    (title, text, key, callback) => shortcuts.push({title, key, callback}));
  const press = key => shortcuts.find(s => s.key === key).callback();

  list.push(kalshi); workspace.windowAdded(kalshi); record('Kalshi opens; dashboard windowed, Companion space off');
  dashboard.fullScreen = true; setDashboard({...output}); dashboard.fullScreenChanged(); record('dashboard fullscreen, Companion space off');
  caption(ON); record('Companion space on');
  const docked = {...kalshi.frameGeometry};
  kalshi.maximizedAboutToChange(3); kalshi.frameGeometry = workspace.clientArea(KWin.MaximizeArea, kalshi);
  dashboard.frameGeometryChanged(); record('Kalshi maximized, then a dashboard geometry event');
  kalshi.maximizedAboutToChange(0); kalshi.frameGeometry = docked; dashboard.frameGeometryChanged(); record('Kalshi restored');
  kalshi.minimized = true; caption(ON); record('Kalshi minimized, then a caption event (not moved)');
  kalshi.minimized = false; caption(ON); record('Kalshi unminimized');
  const bigger = {x: output.x, y: output.y, width: Math.round(output.width * 4 / 3), height: Math.round(output.height * 4 / 3)};
  Object.assign(output, bigger); setDashboard({...output}); dashboard.frameGeometryChanged(); record('output resized to ' + output.width + 'x' + output.height);
  caption(OFF); record('Companion space off: Kalshi back where it was');
  caption(ON); record('Companion space on again');
  kalshi.frameGeometry = {x: output.x + 200, y: output.y + 120, width: 400, height: 820}; dashboard.frameGeometryChanged(); record('user moves Kalshi, then a dashboard event (left there)');
  caption(OFF); caption(ON); record('Companion space off and on: docked again');
  dashboard.fullScreen = false; setDashboard({x: output.x + 40, y: output.y + 40, width: 1180, height: 850}); dashboard.fullScreenChanged();
  record('dashboard leaves fullscreen: Kalshi back where it was');
  kalshi.minimized = true; press('Meta+Alt+T'); record('Meta+Alt+T with Kalshi minimized');
  press('Meta+Alt+D'); record('Meta+Alt+D');
  return {events, shortcuts: shortcuts.map(s => ({title: s.title, key: s.key}))};
}

const json = process.argv.includes('--json');
const specs = process.argv.slice(2).filter(a => a !== '--json');
const outputs = (specs.length ? specs : ['1920x1080', '2560x1440', '1366x768', '1920x1080+1920+0']).map(spec => {
  const m = spec.match(/^(\d+)x(\d+)(?:\+(-?\d+)\+(-?\d+))?$/);
  if (!m) throw new Error('bad output ' + spec);
  return {x: Number(m[3] || 0), y: Number(m[4] || 0), width: Number(m[1]), height: Number(m[2])};
});
const results = outputs.map(output => ({output: {...output}, geometry: dock.dockGeometry(output, dock.DEFAULTS), ...simulate({...output})}));
if (json) {
  console.log(JSON.stringify(results, null, 1));
} else {
  const rect = r => r ? `${r.width}x${r.height}+${r.x}+${r.y}` : 'not docked (output narrower than ' + dock.DEFAULTS.minimumOutputWidth + ')';
  console.log('shortcuts: ' + results[0].shortcuts.map(s => `${s.key} = ${s.title}`).join('; '));
  for (const r of results) {
    console.log(`output ${rect(r.output)}: dock target ${rect(r.geometry)}`);
    for (const e of r.events) console.log(`  ${e.event.padEnd(58)} kalshi ${rect(e.kalshi).padEnd(20)} dashboard ${rect(e.dashboard).padEnd(18)} active ${e.active}`);
  }
}
