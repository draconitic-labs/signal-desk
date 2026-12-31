#!/usr/bin/env python3
"""Apply the two Kalshi per-window rules and the Kalshi Trading dock script.

Other KConfig groups are preserved. `--dry-run` prints the steps without
changing anything; `--uninstall-dock` reverses only the dock script.
"""
import argparse
from datetime import datetime, timezone
import os
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]
DOCK_ID = "kalshi-trading-dock"
DOCK_SOURCE = ROOT / "scripts/kwin" / DOCK_ID
# Chromium's app window sets no minimum size (measured 100x100 on 2026-11-18);
# Kalshi's narrow layout has no horizontal overflow down to 240 px.
MIN_SIZE = "240,300"
RULES = {
    "kalshi-trading-companion": {
        "Description": "Kalshi Trading compact companion", "wmclass": "kalshi-trading", "wmclassmatch": 1,
        "wmclasscomplete": "false", "above": "true", "aboverule": 3,
        "minsize": MIN_SIZE, "minsizerule": 2,
    },
    "signal-desk-layer": {
        "Description": "Kalshi dashboard below companion during fullscreen", "wmclass": "Signal-desk",
        "wmclassmatch": 1, "wmclasscomplete": "false", "layer": "normal", "layerrule": 2,
    },
}
KWIN_DBUS = ["gdbus", "call", "--session", "--dest", "org.kde.KWin"]


def data_home():
    return Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")


def config_home():
    return Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")


def steps(rules_path, kwinrc, scripts_dir):
    """The exact commands configure() runs, for --dry-run and the report."""
    return [
        f"backup {rules_path} -> {rules_path}.kalshi-backup-<UTC timestamp>",
        f"kwriteconfig6 --file {rules_path}: groups {', '.join(RULES)} + General Order/rules",
        f"copy {DOCK_SOURCE} -> {scripts_dir / DOCK_ID}",
        f"kwriteconfig6 --file {kwinrc} --group Plugins --key {DOCK_ID}Enabled true",
        " ".join(KWIN_DBUS + ["--object-path", "/KWin", "--method", "org.kde.KWin.reconfigure"]),
        " ".join(KWIN_DBUS + ["--object-path", "/Scripting", "--method", "org.kde.kwin.Scripting.start"]),
    ]


def write(path, group, key, value):
    subprocess.run(["kwriteconfig6", "--file", str(path), "--group", group, "--key", key, str(value)], check=True)


def configure_rules(path):
    original = path.read_text() if path.exists() else ""
    if path.exists():
        backup = path.with_name(path.name + ".kalshi-backup-" + datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ"))
        shutil.copy2(path, backup)
    groups = []
    canonical_order = None
    current = None
    count = None
    for line in original.splitlines():
        if line.startswith("[") and line.endswith("]"):
            current = line[1:-1]
        elif current == "General" and line.startswith("rules="):
            groups = [part for part in line[6:].split(",") if part]
        elif current == "General" and line.startswith("Order="):
            canonical_order = [part for part in line[6:].split(",") if part]
        elif current == "General" and line.startswith("count="):
            count = line[6:]
    if canonical_order is not None:
        groups = canonical_order
    for group in RULES:
        if group not in groups:
            groups.append(group)
    # KWin 6.8 migrates legacy rules to Order when reconfigured. Keep both
    # synchronized so an upgrade or repeat install cannot hide unrelated rules.
    write(path, "General", "Order", ",".join(groups))
    write(path, "General", "rules", ",".join(groups))
    if count is not None:
        write(path, "General", "count", len(groups))
    for group, values in RULES.items():
        for key, value in values.items():
            write(path, group, key, value)


def install_dock(kwinrc, scripts_dir):
    target = scripts_dir / DOCK_ID
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copytree(DOCK_SOURCE, target, dirs_exist_ok=True)
    write(kwinrc, "Plugins", DOCK_ID + "Enabled", "true")


def reload_kwin():
    subprocess.run(KWIN_DBUS + ["--object-path", "/KWin", "--method", "org.kde.KWin.reconfigure"], check=True)
    subprocess.run(KWIN_DBUS + ["--object-path", "/Scripting", "--method", "org.kde.kwin.Scripting.start"], check=True)


def configure(rules_path, kwinrc, scripts_dir):
    configure_rules(rules_path)
    install_dock(kwinrc, scripts_dir)
    reload_kwin()


def uninstall_dock(kwinrc, scripts_dir):
    subprocess.run(KWIN_DBUS + ["--object-path", "/Scripting", "--method", "org.kde.kwin.Scripting.unloadScript", DOCK_ID], check=False)
    subprocess.run(["kwriteconfig6", "--file", str(kwinrc), "--group", "Plugins", "--key", DOCK_ID + "Enabled", "--delete"], check=True)
    target = scripts_dir / DOCK_ID
    if target.is_dir():
        # Only the two files this script installed, then their now-empty folders.
        for name in ["contents/code/main.js", "metadata.json"]:
            (target / name).unlink(missing_ok=True)
        for folder in [target / "contents/code", target / "contents", target]:
            if folder.is_dir() and not any(folder.iterdir()):
                folder.rmdir()
    subprocess.run(KWIN_DBUS + ["--object-path", "/KWin", "--method", "org.kde.KWin.reconfigure"], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--dry-run", action="store_true", help="print the steps and change nothing")
    parser.add_argument("--uninstall-dock", action="store_true", help="unload and remove only the dock script")
    args = parser.parse_args()
    rules_path = config_home() / "kwinrulesrc"
    kwinrc = config_home() / "kwinrc"
    scripts_dir = data_home() / "kwin/scripts"
    if args.dry_run:
        print("\n".join(steps(rules_path, kwinrc, scripts_dir)))
    elif args.uninstall_dock:
        uninstall_dock(kwinrc, scripts_dir)
    else:
        configure(rules_path, kwinrc, scripts_dir)


if __name__ == "__main__":
    main()
