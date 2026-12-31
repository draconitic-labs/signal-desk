/* Kalshi Trading dock and shortcuts.
   - While the Signal Desk dashboard is fullscreen with Companion space
     on (its title ends with "companion space"), the Kalshi Trading window is
     placed in the dashboard's right-hand 440 px and kept there when the
     output changes size. When Companion space goes off, the dashboard leaves
     fullscreen or closes, the Kalshi window returns to where it was, unless
     the user has moved it since.
   - A minimized, maximized or fullscreen Kalshi window is never moved, and
     the dashboard is never moved or resized.
   - Global shortcuts (rebindable in KDE's Shortcuts settings): Meta+Alt+T
     activates Kalshi Trading, Meta+Alt+D activates the dashboard. */
'use strict';

var DASHBOARD_CLASS = 'signal-desk';
var KALSHI_CLASS = 'kalshi-trading';
var MARKER = /companion space(\s*<\d+>)?$/; // KWin appends " <2>" to duplicate captions
var DEFAULTS = {reservedWidth: 440, minimumOutputWidth: 1440, minimumWidth: 320};
var SHORTCUTS = [
  {name: 'Kalshi Trading: activate window', key: 'Meta+Alt+T', target: KALSHI_CLASS},
  {name: 'Signal Desk: activate window', key: 'Meta+Alt+D', target: DASHBOARD_CLASS},
];

// Target frame for the Kalshi window on an output area {x, y, width, height}.
// The dashboard reserves its right-hand column only at 1440 px and wider.
function dockGeometry(area, cfg) {
  if (!area || !(area.width >= cfg.minimumOutputWidth) || !(area.height > 0)) return null;
  var width = Math.round(Math.min(Math.max(cfg.reservedWidth, cfg.minimumWidth), area.width));
  return {x: Math.round(area.x + area.width - width), y: Math.round(area.y), width: width, height: Math.round(area.height)};
}

function sameRect(a, b) {
  return !!a && !!b && Math.abs(a.x - b.x) < 1 && Math.abs(a.y - b.y) < 1 &&
    Math.abs(a.width - b.width) < 1 && Math.abs(a.height - b.height) < 1;
}

function copyRect(r) {
  return {x: r.x, y: r.y, width: r.width, height: r.height};
}

function companionSpaceOn(dashboard) {
  return !!dashboard && MARKER.test(String(dashboard.caption || '').trim());
}

function shouldDock(dashboard, kalshi, kalshiMaximized) {
  return !!dashboard && !!kalshi && dashboard.fullScreen === true && !dashboard.minimized &&
    companionSpaceOn(dashboard) && !kalshi.minimized && !kalshi.fullScreen && !kalshiMaximized;
}

function install(workspace, KWin, readConfig, registerShortcut) {
  var cfg = {
    reservedWidth: Number(readConfig('ReservedWidth', DEFAULTS.reservedWidth)),
    minimumOutputWidth: Number(readConfig('MinimumOutputWidth', DEFAULTS.minimumOutputWidth)),
    minimumWidth: Number(readConfig('MinimumWidth', DEFAULTS.minimumWidth)),
  };
  var maximized = new Map();
  var docked = new Map(); // Kalshi window -> {saved: geometry before docking, target: geometry set}
  var released = new Set(); // moved out of the dock by the user: left alone until the dock ends
  var watched = new Set();
  function cls(w) { return String(w.resourceClass || '').toLowerCase(); }
  function windows(name) { return workspace.windowList().filter(function (w) { return cls(w) === name && !w.deleted; }); }
  function isMaximized(w) {
    if (maximized.has(w)) return maximized.get(w);
    return sameRect(w.frameGeometry, workspace.clientArea(KWin.MaximizeArea, w));
  }
  function dashboardWindow() {
    return windows(DASHBOARD_CLASS).filter(function (w) { return w.fullScreen; })[0] || windows(DASHBOARD_CLASS)[0] || null;
  }
  function undock(k) {
    var state = docked.get(k);
    if (!state) return;
    docked.delete(k);
    // Only a window still where the dock put it goes back; a moved one stays.
    if (sameRect(k.frameGeometry, state.target) && !k.minimized && !k.fullScreen && !isMaximized(k)) k.frameGeometry = state.saved;
  }
  function update() {
    var dashboard = dashboardWindow();
    var target = dashboard && dashboard.fullScreen && companionSpaceOn(dashboard) ?
      dockGeometry(workspace.clientArea(KWin.FullScreenArea, dashboard), cfg) : null;
    windows(KALSHI_CLASS).forEach(function (k) {
      if (!target) {
        // Companion space off, dashboard not fullscreen or gone. A minimized
        // dashboard keeps the dock as it is.
        if (!(dashboard && dashboard.minimized)) { undock(k); released.delete(k); }
        return;
      }
      if (released.has(k) || !shouldDock(dashboard, k, isMaximized(k))) return;
      var state = docked.get(k);
      if (state && !sameRect(k.frameGeometry, state.target)) {
        // Moved by the user while docked: leave it there until the dock ends.
        docked.delete(k);
        released.add(k);
        return;
      }
      if (!state) docked.set(k, state = {saved: copyRect(k.frameGeometry), target: target});
      state.target = target;
      if (!sameRect(k.frameGeometry, target)) k.frameGeometry = target;
    });
    return target;
  }
  function activate(name) {
    var w = windows(name)[0];
    if (!w) return null;
    if (w.minimized) w.minimized = false;
    workspace.activeWindow = w;
    return w;
  }
  function watch(w) {
    if (watched.has(w)) return;
    var name = cls(w);
    if (name === DASHBOARD_CLASS) {
      watched.add(w);
      w.fullScreenChanged.connect(update);
      w.captionChanged.connect(update);
      w.outputChanged.connect(update);
      w.frameGeometryChanged.connect(function () { if (w.fullScreen) update(); });
      w.closed.connect(function () { watched.delete(w); update(); });
    } else if (name === KALSHI_CLASS) {
      watched.add(w);
      w.maximizedAboutToChange.connect(function (mode) { maximized.set(w, mode !== 0); });
      w.closed.connect(function () { watched.delete(w); maximized.delete(w); docked.delete(w); released.delete(w); });
      update();
    }
  }
  workspace.windowAdded.connect(watch);
  workspace.windowList().forEach(watch);
  workspace.screensChanged.connect(update);
  workspace.virtualScreenGeometryChanged.connect(update);
  SHORTCUTS.forEach(function (s) {
    registerShortcut(s.name, s.name, s.key, function () { activate(s.target); });
  });
  update();
  return {update: update, activate: activate, cfg: cfg, docked: docked};
}

if (typeof workspace !== 'undefined' && typeof KWin !== 'undefined') install(workspace, KWin, readConfig, registerShortcut);
if (typeof module !== 'undefined') {
  module.exports = {DEFAULTS: DEFAULTS, SHORTCUTS: SHORTCUTS, dockGeometry: dockGeometry, sameRect: sameRect,
    companionSpaceOn: companionSpaceOn, shouldDock: shouldDock, install: install};
}
