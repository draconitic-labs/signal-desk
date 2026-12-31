#!/usr/bin/env python3
"""Offline companion checks: launcher URLs and reuse, extension policy and
manifest, KWin rules plus dock-script install, and dock geometry."""
import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
EXTENSION = ROOT / "browser/companion-extension"


def load(name, filename):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


launcher = load("launcher", "kalshi-trading.py")
kwin = load("kwin", "configure-kwin.py")
dashboard = load("dashboard", "signal-desk-launcher.py")


def node(script):
    """Run JavaScript with policy.js loaded as `P` (the same file the extension loads)."""
    prelude = (
        "const vm=require('vm'),fs=require('fs');const ctx={URL};vm.createContext(ctx);"
        f"vm.runInContext(fs.readFileSync({json.dumps(str(EXTENSION / 'policy.js'))},'utf8'),ctx);"
        "const P=ctx.KalshiPolicy;const out=(v)=>console.log(JSON.stringify(v));"
    )
    result = subprocess.run(["node", "-e", prelude + script], check=True, capture_output=True, text=True)
    return json.loads(result.stdout)


class LauncherTests(unittest.TestCase):
    def test_only_exact_official_market_urls(self):
        for url in ["https://kalshi.com.evil/markets/kxbtc15m/btc-15-min", "https://kalshi.com@evil/markets/kxbtc15m/btc-15-min", "file:///etc/passwd", launcher.SERIES + "?next=evil", "https://kalshi.com/portfolio", launcher.SERIES + "/kxbtc15m-26nov181800/extra"]:
            with self.assertRaises(ValueError):
                launcher.launch_args(Path("/tmp/test home"), url)
        for url in ["https://kalshi.com/markets/kx/m/kxbtc15m-26nov171800", launcher.SERIES + "/kxbtc15m-26nov181800"]:
            args = launcher.launch_args(Path("/tmp/test home"), url)
            self.assertIn("--user-data-dir=/tmp/test home/.config/kalshi-trading-chromium", args)
            # Dark browser preference for Kalshi's own dark palette; never the colour-inverting auto-dark.
            self.assertIn("--force-dark-mode", args)
            self.assertFalse(any("ForceDark" in a for a in args))

    def test_dashboard_restore_matches_exact_native_class(self):
        self.assertEqual(dashboard.matching_window("0x5 0 signal-desk.Signal-desk host Any title"), "0x5")
        self.assertIsNone(dashboard.matching_window("0x5 0 other.Other host Signal Desk"))
        self.assertIsNone(dashboard.matching_window("0x5 0 other.Signal-desk-copy host Other"))

    def test_dashboard_restore_does_not_start_another_engine(self):
        windows = subprocess.CompletedProcess([], 0, "0x5 0 signal-desk.Signal-desk host Desk")
        with patch.object(dashboard.subprocess, "run", side_effect=[windows, subprocess.CompletedProcess([], 0)]) as run, patch.object(dashboard.os, "execv") as execute:
            dashboard.main()
            execute.assert_not_called()
            self.assertEqual(run.call_args_list[1].args[0], ["wmctrl", "-ia", "0x5"])

    def test_new_window_uses_active_work_area_right_edge(self):
        text = "0 * DG:1920x1080 VP:0,0 WA:0,0 1920x1034 Desktop1"
        self.assertEqual(launcher.initial_geometry(text), ["--window-size=400,820", "--window-position=1504,72"])
        self.assertEqual(launcher.initial_geometry("1 * DG:800x600 VP:0,0 WA:-800,20 800x500 Other"), ["--window-size=400,500", "--window-position=-416,20"])
        for bad in ["garbage", "0 - DG:1920x1080 VP:0,0 WA:0,0 1920x1034 Desktop1", "0 * DG:1x1 VP:0,0 WA:0,0 0x0 Broken"]:
            self.assertEqual(launcher.initial_geometry(bad), [])

    def test_reuse_matches_class_not_title_or_neighbor(self):
        self.assertIsNone(launcher.matching_window("0x1 0 chromium.Chromium host Kalshi Trading\n0x2 0 x.not-kalshi-trading host Other"))
        self.assertEqual(launcher.matching_window("0x3 0 kalshi.com__markets.kalshi-trading host Official page"), "0x3")


class ExtensionPolicyTests(unittest.TestCase):
    def test_top_level_classification(self):
        cases = {
            "https://kalshi.com/markets/kxbtc15m/btc-15-min": "allowed",
            "https://help.kalshi.com/en/": "allowed",
            "https://kalshi-public-docs.s3.amazonaws.com/kalshi_finance_faq.pdf": "allowed",
            "https://accounts.google.com/v3/signin/identifier": "allowed",
            "https://appleid.apple.com/auth/authorize": "allowed",
            "https://kalshi.com.evil.example/": "blocked",
            "https://evilkalshi.com/": "blocked",
            "https://twitter.com/kalshi": "blocked",
            "https://www.google.com/": "blocked",
            "https://kalshi-public-docs.s3.amazonaws.com.evil.example/": "blocked",
            "file:///etc/passwd": "blocked",
            "chrome://newtab/": "newtab",
            "chrome://new-tab-page/": "newtab",
            "chrome://settings/": "internal",
            "about:blank": "blank",
        }
        got = node(f"out(Object.fromEntries({json.dumps(list(cases))}.map(u => [u, P.classifyTop(u)])))")
        self.assertEqual(got, cases)
        self.assertEqual(node("out(P.classifyTop('https://bank.example/oauth', ['bank.example']))"), "allowed")

    def test_only_top_level_pages_are_blocked(self):
        rules, top = node("out([P.buildRules(), P.TOP_LEVEL])")
        # One rule: foreign top-level pages. Requests Kalshi's pages make are never filtered.
        self.assertEqual(rules, [{"id": 1, "priority": 1, "action": {"type": "block"},
                                  "condition": {"resourceTypes": ["main_frame"], "excludedRequestDomains": top}}])

    def test_market_helpers(self):
        page = "https://kalshi.com/markets/kxbtc15m/btc-15-min/kxbtc15m-26nov181800"
        api = {"markets": [
            {"ticker": "KXBTC15M-26NOV181815-15", "event_ticker": "KXBTC15M-26NOV181815", "open_time": "2026-11-18T23:00:00Z", "close_time": "2026-11-18T23:15:00Z"},
            {"ticker": "KXBTC15M-26NOV181800-00", "event_ticker": "KXBTC15M-26NOV181800", "open_time": "2026-11-18T22:45:00Z", "close_time": "2026-11-18T23:00:00Z"},
        ]}
        got = node(
            f"const api={json.dumps(api)};"
            f"out([P.pageEventTicker({json.dumps(page)}), P.marketUrl('KXBTC15M-26NOV181815', {json.dumps(page)}),"
            "P.currentMarket(api, Date.parse('2026-11-18T22:59:59Z')).eventTicker, P.currentMarket(api, Date.parse('2026-11-18T23:00:01Z')).eventTicker,"
            "P.currentMarket({markets: []}, 0), P.msToNextClose(Date.parse('2026-11-18T22:59:30Z')), P.isBtc15mPage('https://kalshi.com/portfolio')])"
        )
        self.assertEqual(got, ["KXBTC15M-26NOV181800", "https://kalshi.com/markets/kxbtc15m/btc-15-min/kxbtc15m-26nov181815",
                               "KXBTC15M-26NOV181800", "KXBTC15M-26NOV181815", None, 30000, False])

    def test_quote_target_only_between_to_beat_and_now(self):
        # Kalshi's strip as observed 2026-11-19: live, 10 s after a close (target
        # not yet published), and closed.
        cases = [
            ["TO BEAT", "$61,952.15", "6:30pm ET", "NOW", "$61,989.31", "+$37.16", "(+0.060%)"],
            ["TO BEAT", "--", "6:30pm ET", "NOW", "$61,961.94"],
            ["TO BEAT", "$62,121.07", "6:15pm ET", "FINAL", "$61,952.15", "-$168.92 (-0.272%)"],
            ["TO BEAT", "$61,952.15", "6:30pm ET", "FINAL", "Pending"],
            ["TO BEAT", "$61,952.15", "NOW", "TO BEAT"],
            [],
        ]
        got = node(f"out({json.dumps(cases)}.map(P.quoteFromLines))")
        self.assertEqual(got, [
            {"target": "$61,952.15", "priced": True, "nowLabel": "Now", "now": "$61,989.31", "change": "+$37.16"},
            {"target": None, "priced": True, "nowLabel": "Now", "now": "$61,961.94", "change": ""},
            {"target": "$62,121.07", "priced": True, "nowLabel": "Final", "now": "$61,952.15", "change": "-$168.92 (-0.272%)"},
            {"target": "$61,952.15", "priced": False, "nowLabel": "Final", "now": "Pending", "change": ""},
            {"target": "$61,952.15", "priced": False, "nowLabel": "Now", "now": None, "change": ""},
            {"target": None, "priced": False, "nowLabel": "Now", "now": None, "change": ""},
        ])

    def test_worker_file_named_for_version(self):
        # Chromium re-registers a --load-extension service worker only when its
        # script URL changes, so the worker file name carries the version.
        manifest = json.loads((EXTENSION / "manifest.json").read_text())
        worker = manifest["background"]["service_worker"]
        self.assertEqual(worker, "worker-" + manifest["version"] + ".js")
        self.assertIn("importScripts('background.js');", (EXTENSION / worker).read_text())
        stale = sorted(p.name for p in EXTENSION.glob("worker-*.js") if p.name != worker)
        self.assertEqual(stale, [])

    def test_manifest_permissions_and_load_order(self):
        manifest = json.loads((EXTENSION / "manifest.json").read_text())
        self.assertEqual(sorted(manifest["permissions"]), ["declarativeNetRequest", "storage", "tabs"])
        self.assertEqual(manifest["host_permissions"], ["https://kalshi.com/*", "https://*.kalshi.com/*"])
        self.assertEqual(manifest["content_scripts"][0]["js"], ["policy.js", "content.js"])
        kalshi = ["https://kalshi.com/*", "https://www.kalshi.com/*"]
        self.assertIn({"matches": kalshi, "js": ["theme.js"], "run_at": "document_start"}, manifest["content_scripts"])
        self.assertIn({"matches": kalshi, "js": ["page-hold.js"], "run_at": "document_start", "world": "MAIN"}, manifest["content_scripts"])
        for name in ["background.js", "content.js", "policy.js", "page-hold.js", "theme.js", "blocked.js", "blocked.html", "blocked.css", "content.css"]:
            self.assertTrue((EXTENSION / name).is_file(), name)

    def test_content_script_clicks_only_side_toggles(self):
        source = (EXTENSION / "content.js").read_text()
        # The two programmatic clicks: a side toggle chosen by findTicket() (requires
        # aria-pressed) and the market's own Yes/Up or No/Down price button that opens
        # the narrow-layout ticket. Both reject submit buttons and order-button labels.
        self.assertEqual(source.count(".click()"), 2)
        self.assertIn("if (target.getAttribute('aria-pressed') !== 'true') target.click();", source)
        self.assertIn("opener.click();", source)
        self.assertIn("b.hasAttribute('aria-pressed') && b.type !== 'submit'", source)
        self.assertEqual(source.count("!/^\\s*(buy|sell|submit|place|review|confirm|sign)/i.test(b.innerText)"), 2)
        self.assertNotIn("requestSubmit", source)
        self.assertNotIn(".submit(", source)


class PageHoldTests(unittest.TestCase):
    """page-hold.js in a simulated page: Kalshi's own pushState switch and its
    location.assign fallback are refused only while <html data-ksd-hold> is set."""

    def test_hold_refuses_kalshi_switch_and_fallback(self):
        script = r"""
const vm = require('vm'), fs = require('fs');
const attrs = new Set(); const listeners = {}; const navListeners = []; const intervals = []; const reports = [];
let now = 100000; let url = 'https://kalshi.com/markets/kxbtc15m/btc-15-min/kxbtc15m-26nov181830?op_side=BUY';
const calls = [];
const nativePush = function (state, title, u) { calls.push(['native', u]); url = new URL(u, url).href; };
const win = {
  history: {pushState: nativePush},
  get location() { return {href: url, origin: 'https://kalshi.com'}; },
  document: {documentElement: {hasAttribute: n => attrs.has(n)}, dispatchEvent: e => reports.push(e.detail)},
  addEventListener: (type, fn) => { listeners[type] = fn; },
  performance: {now: () => now},
  navigation: {addEventListener: (type, fn) => navListeners.push(fn)},
  setInterval: fn => intervals.push(fn),
  CustomEvent: function (type, init) { this.type = type; this.detail = init.detail; },
  DOMException, URL,
};
win.window = win;
vm.createContext(win);
vm.runInContext(fs.readFileSync(process.argv[1], 'utf8'), win);
// Next.js wraps pushState after load; the guard re-wraps on its next interval.
const nextInner = win.history.pushState;
win.history.pushState = function (s, t, u) { calls.push(['next', u]); return nextInner.call(this, s, t, u); };
intervals.forEach(fn => fn());
const next = '/markets/kxbtc15m/btc-15-min/kxbtc15m-26nov181845';
const out = {};
const tryPush = (state, u) => { try { win.history.pushState(state, '', u); return 'moved'; } catch (e) { return e.name; } };
out.free = tryPush(null, next); url = 'https://kalshi.com/markets/kxbtc15m/btc-15-min/kxbtc15m-26nov181830';
attrs.add('data-ksd-hold'); calls.length = 0;
out.held = tryPush(null, next); out.heldCalls = calls.slice();
out.sameEvent = tryPush(null, '/markets/kxbtc15m/btc-15-min/kxbtc15m-26nov181830?op_side=SELL');
out.nextInternal = tryPush({__NA: true}, next); url = 'https://kalshi.com/markets/kxbtc15m/btc-15-min/kxbtc15m-26nov181830';
const target = inTicket => ({closest: sel => sel.startsWith('a,button') ? {} : (inTicket ? {} : null)});
listeners.pointerdown({isTrusted: true, target: target(true)}); now += 1000; out.afterTicketClick = tryPush(null, next); url = 'https://kalshi.com/markets/kxbtc15m/btc-15-min/kxbtc15m-26nov181830';
listeners.pointerdown({isTrusted: true, target: target(false)}); now += 1000; out.afterClick = tryPush(null, next); url = 'https://kalshi.com/markets/kxbtc15m/btc-15-min/kxbtc15m-26nov181830';
now += 5000;
let prevented = false;
navListeners[0]({cancelable: true, userInitiated: false, hashChange: false, navigationType: 'push', canIntercept: true,
  destination: {sameDocument: false, url: 'https://kalshi.com' + next}, preventDefault: () => { prevented = true; }});
out.fallbackCancelled = prevented;
let userPrevented = false;
navListeners[0]({cancelable: true, userInitiated: true, hashChange: false, navigationType: 'push', canIntercept: true,
  destination: {sameDocument: false, url: 'https://kalshi.com' + next}, preventDefault: () => { userPrevented = true; }});
out.userNavigationCancelled = userPrevented;
out.reports = reports;
console.log(JSON.stringify(out));
"""
        result = subprocess.run(["node", "-e", script, str(EXTENSION / "page-hold.js")], check=True, capture_output=True, text=True)
        out = json.loads(result.stdout)
        self.assertEqual(out["free"], "moved")
        self.assertEqual(out["held"], "SecurityError")
        self.assertEqual(out["heldCalls"], [])  # neither Next.js nor the native pushState ran
        self.assertEqual(out["sameEvent"], "moved")
        self.assertEqual(out["nextInternal"], "moved")
        self.assertEqual(out["afterTicketClick"], "SecurityError")  # a click into the ticket does not release the hold
        self.assertEqual(out["afterClick"], "moved")
        self.assertTrue(out["fallbackCancelled"])
        self.assertFalse(out["userNavigationCancelled"])
        self.assertEqual(out["reports"], ["https://kalshi.com/markets/kxbtc15m/btc-15-min/kxbtc15m-26nov181845"] * 3)


class ThemeTests(unittest.TestCase):
    def test_kalshi_palette_key_set_to_dark_keeping_accessible_variant(self):
        script = r"""
const vm = require('vm'), fs = require('fs');
const out = {};
for (const start of [null, 'light', 'system', 'dark', 'accessible-system', 'accessible-dark']) {
  const store = new Map(start === null ? [] : [['kalshi-color-palette', start]]);
  const localStorage = {getItem: k => store.has(k) ? store.get(k) : null, setItem: (k, v) => store.set(k, String(v))};
  vm.runInNewContext(fs.readFileSync(process.argv[1], 'utf8'), {localStorage});
  out[String(start)] = store.get('kalshi-color-palette');
}
console.log(JSON.stringify(out));
"""
        result = subprocess.run(["node", "-e", script, str(EXTENSION / "theme.js")], check=True, capture_output=True, text=True)
        self.assertEqual(json.loads(result.stdout), {"null": "dark", "light": "dark", "system": "dark", "dark": "dark",
                                                     "accessible-system": "accessible-dark", "accessible-dark": "accessible-dark"})

    def test_true_black_overrides_only_kalshi_dark_tokens(self):
        css = (EXTENSION / "content.css").read_text()
        block = css[css.index("html.dark {"):]
        block = block[:block.index("}") + 1]
        self.assertIn("--surface-x10: #000 !important;", block)
        for token in ["--green", "--red", "filter", "invert"]:
            self.assertNotIn(token, block)


class KWinTests(unittest.TestCase):
    def test_rules_preserve_unrelated_groups_and_back_up(self):
        self.check_rules("rules=keep-me")

    def test_canonical_order_wins_over_stale_legacy_list(self):
        self.check_rules("Order=keep-me\nrules=obsolete-id")

    def check_rules(self, ordering):
        real_run = subprocess.run
        calls = []
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "kwinrulesrc"
            kwinrc = Path(directory) / "kwinrc"
            kwinrc.write_text("[Plugins]\nkeep-pluginEnabled=true\n")
            scripts = Path(directory) / "data/kwin/scripts"
            original = "[General]\n" + ordering + "\n\n[keep-me]\nDescription=Unrelated rule\nabove=false\n"
            path.write_text(original)
            def run(command, **kwargs):
                if command[0] == "gdbus":
                    calls.append(command)
                    return subprocess.CompletedProcess(command, 0)
                return real_run(command, **kwargs)
            with patch.object(kwin.subprocess, "run", side_effect=run):
                kwin.configure(path, kwinrc, scripts)
                kwin.configure(path, kwinrc, scripts)
            content = path.read_text()
            self.assertIn("Description=Unrelated rule", content)
            self.assertIn("above=false", content)
            self.assertIn("rules=keep-me,kalshi-trading-companion,signal-desk-layer", content)
            self.assertIn("Order=keep-me,kalshi-trading-companion,signal-desk-layer", content)
            self.assertIn("wmclass=Signal-desk", content)
            self.assertIn("layer=normal", content)
            self.assertIn("layerrule=2", content)
            self.assertIn("minsize=240,300", content)
            backups = sorted(Path(directory).glob("kwinrulesrc.kalshi-backup-*"))
            self.assertEqual(backups[0].read_text(), original)
            self.assertEqual(len(backups), 2)
            plugins = kwinrc.read_text()
            self.assertIn("keep-pluginEnabled=true", plugins)
            self.assertIn("kalshi-trading-dockEnabled=true", plugins)
            installed = scripts / "kalshi-trading-dock"
            self.assertEqual((installed / "contents/code/main.js").read_text(), (kwin.DOCK_SOURCE / "contents/code/main.js").read_text())
            self.assertTrue((installed / "metadata.json").is_file())
            self.assertIn(["gdbus", "call", "--session", "--dest", "org.kde.KWin", "--object-path", "/Scripting", "--method", "org.kde.kwin.Scripting.start"], calls)
            with patch.object(kwin.subprocess, "run", side_effect=run):
                kwin.uninstall_dock(kwinrc, scripts)
            self.assertFalse(installed.exists())
            self.assertNotIn("kalshi-trading-dock", kwinrc.read_text())
            self.assertIn("keep-pluginEnabled=true", kwinrc.read_text())
            self.assertIn(["gdbus", "call", "--session", "--dest", "org.kde.KWin", "--object-path", "/Scripting", "--method", "org.kde.kwin.Scripting.unloadScript", "kalshi-trading-dock"], calls)

    def test_dock_follows_companion_space_and_shortcuts(self):
        result = subprocess.run(["node", str(ROOT / "scripts/kwin/dock-dry-run.js"), "--json", "1920x1080", "1366x768", "1920x1080+1920+0"],
                                check=True, capture_output=True, text=True)
        runs = json.loads(result.stdout)  # dock-dry-run.js throws if the script writes the dashboard's geometry
        main, narrow, second = runs
        self.assertEqual(main["geometry"], {"x": 1480, "y": 0, "width": 440, "height": 1080})
        self.assertIsNone(narrow["geometry"])
        self.assertEqual(second["geometry"], {"x": 3400, "y": 0, "width": 440, "height": 1080})
        start = {"x": 1504, "y": 40, "width": 400, "height": 820}
        e = {x["event"]: x for x in main["events"]}
        self.assertEqual(e["dashboard fullscreen, Companion space off"]["kalshi"], start)
        self.assertEqual(e["Companion space on"]["kalshi"], main["geometry"])
        self.assertEqual(e["Companion space on"]["caption"], "Signal Desk — companion space")
        self.assertEqual(e["Kalshi maximized, then a dashboard geometry event"]["kalshi"], {"x": 0, "y": 0, "width": 1920, "height": 1036})
        self.assertEqual(e["Kalshi restored"]["kalshi"], main["geometry"])
        self.assertEqual(e["output resized to 2560x1440"]["kalshi"], {"x": 2120, "y": 0, "width": 440, "height": 1440})
        self.assertEqual(e["Companion space off: Kalshi back where it was"]["kalshi"], start)
        moved = {"x": 200, "y": 120, "width": 400, "height": 820}
        self.assertEqual(e["user moves Kalshi, then a dashboard event (left there)"]["kalshi"], moved)
        self.assertEqual(e["Companion space off and on: docked again"]["kalshi"], {"x": 2120, "y": 0, "width": 440, "height": 1440})
        self.assertEqual(e["dashboard leaves fullscreen: Kalshi back where it was"]["kalshi"], moved)
        self.assertEqual(e["Meta+Alt+T with Kalshi minimized"]["active"], "Kalshi Trading")
        self.assertFalse(e["Meta+Alt+T with Kalshi minimized"]["kalshiMinimized"])
        self.assertEqual(e["Meta+Alt+D"]["active"], "dashboard")
        self.assertEqual(main["shortcuts"], [{"title": "Kalshi Trading: activate window", "key": "Meta+Alt+T"},
                                             {"title": "Signal Desk: activate window", "key": "Meta+Alt+D"}])
        for event in narrow["events"][:3]:
            self.assertEqual(event["kalshi"], {"x": 950, "y": 40, "width": 400, "height": 820})

    def test_kwin_script_parses(self):
        subprocess.run(["node", "--check", str(kwin.DOCK_SOURCE / "contents/code/main.js")], check=True)
        metadata = json.loads((kwin.DOCK_SOURCE / "metadata.json").read_text())
        self.assertEqual(metadata["KPlugin"]["Id"], kwin.DOCK_ID)
        self.assertEqual(metadata["KPackageStructure"], "KWin/Script")


if __name__ == "__main__":
    unittest.main()
