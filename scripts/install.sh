#!/usr/bin/env python3
"""Install a built signal-desk with its desktop and menu shortcuts."""
import argparse
import os
from pathlib import Path
import shutil
import sys
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, required=True, help="The built executable")
parser.add_argument("--companion", action="store_true", help="Also install the Kalshi window beside it (KDE Plasma and Chromium)")
parser.add_argument("--check-only", action="store_true", help="Validate launcher without installation")
args = parser.parse_args()
binary = args.binary.expanduser().resolve(strict=True)
if not binary.is_file() or not os.access(binary, os.X_OK):
    parser.error("--binary must name an executable file")
home = Path.home()
data = home / ".local/share/signal-desk"
launch = home / ".local/bin/signal-desk"
menu = home / ".local/share/applications/signal-desk.desktop"
# Exec is parsed by the Desktop Entry specification, rather than by a shell.
def desktop_quote(value):
    return '"' + str(value).replace('\\', '\\\\').replace('"', '\\"').replace('`', '\\`').replace('$', '\\$') + '"'

with tempfile.TemporaryDirectory(prefix="kalshi-launcher-") as temporary:
    entry = Path(temporary) / "signal-desk.desktop"
    entry.write_text("\n".join([
        "[Desktop Entry]", "Version=1.0", "Type=Application", "Name=Signal Desk",
        "Comment=Bitcoin 15-minute market observations", "Exec=" + desktop_quote(launch),
        "TryExec=" + str(launch), "Icon=" + str(data / "icon.svg"), "Terminal=false",
        "Categories=Office;Finance;", "StartupNotify=true", "StartupWMClass=Signal-desk", "",
    ]))
    subprocess.run(["desktop-file-validate", str(entry)], check=True)
    companion = Path(temporary) / "kalshi-trading.desktop"
    companion.write_text("\n".join([
        "[Desktop Entry]", "Version=1.0", "Type=Application", "Name=Kalshi Trading",
        "Comment=Official Kalshi in a compact dedicated Chromium window",
        "Exec=" + desktop_quote(home / ".local/bin/kalshi-trading"),
        "Icon=" + str(data / "icon.svg"), "Terminal=false", "Categories=Office;Finance;",
        "StartupNotify=true", "StartupWMClass=kalshi-trading", "",
    ]))
    subprocess.run(["desktop-file-validate", str(companion)], check=True)
    # The companion extension and the KWin dock package must be complete before anything is copied.
    import json
    manifest = json.loads((ROOT / "browser/companion-extension/manifest.json").read_text())
    for script in [manifest["background"]["service_worker"], *(js for entry in manifest["content_scripts"] for js in entry["js"])]:
        if not (ROOT / "browser/companion-extension" / script).is_file():
            parser.error("companion extension file missing: " + script)
    for part in ["metadata.json", "contents/code/main.js"]:
        if not (ROOT / "scripts/kwin/kalshi-trading-dock" / part).is_file():
            parser.error("KWin dock script file missing: " + part)
    if args.check_only:
        print("Desktop entries, companion extension and KWin dock package validated; no files installed")
        sys.exit(0)
    data.mkdir(parents=True, exist_ok=True)
    launch.parent.mkdir(parents=True, exist_ok=True)
    menu.parent.mkdir(parents=True, exist_ok=True)
    installed = data / "signal-desk"
    # Copied beside it, then renamed over it: a dashboard that is running keeps the
    # old file, where copying over it fails with "Text file busy".
    staged = data / ".signal-desk.new"
    shutil.copy2(binary, staged)
    staged.chmod(0o755)
    os.replace(staged, installed)
    shutil.copy2(ROOT / "desktop/signal-desk.svg", data / "icon.svg")
    # Argument arrays preserve paths without shell interpolation; reuse restores minimized windows.
    shutil.copy2(ROOT / "scripts/signal-desk-launcher.py", launch)
    launch.chmod(0o755)
    shutil.copy2(entry, menu)
    desktop_result = subprocess.run(["xdg-user-dir", "DESKTOP"], capture_output=True, text=True)
    desktop = Path(desktop_result.stdout.strip()) if desktop_result.returncode == 0 and desktop_result.stdout.strip() else home / "Desktop"
    desktop.mkdir(parents=True, exist_ok=True)
    shortcut = desktop / "signal-desk.desktop"
    shutil.copy2(entry, shortcut)
    shortcut.chmod(0o755)
    if args.companion:
        shutil.copy2(ROOT / "scripts/kalshi-trading.py", launch.parent / "kalshi-trading")
        (launch.parent / "kalshi-trading").chmod(0o755)
        shutil.copytree(ROOT / "browser/companion-extension", data / "companion-extension", dirs_exist_ok=True)
        shutil.copy2(companion, menu.parent / "kalshi-trading.desktop")
        trading_shortcut = desktop / "kalshi-trading.desktop"
        shutil.copy2(companion, trading_shortcut)
        trading_shortcut.chmod(0o755)
        subprocess.run([sys.executable, str(ROOT / "scripts/configure-kwin.py")], check=True)
    # KDE trusts executable Desktop entries. Other desktops may also honor this metadata.
    subprocess.run(["gio", "set", str(shortcut), "metadata::trusted", "true"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
    subprocess.run(["update-desktop-database", str(menu.parent)], check=False)
print(f"Installed {launch}\nDesktop: {shortcut}\nMenu: {menu}")
