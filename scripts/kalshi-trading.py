#!/usr/bin/env python3
"""Open or restore the dedicated official Kalshi Chromium window."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from urllib.parse import urlparse

SERIES = "https://kalshi.com/markets/kxbtc15m/btc-15-min"
CLASS = "kalshi-trading"


def launch_args(home, url):
    parsed = urlparse(url)
    if (parsed.scheme != "https" or parsed.netloc != "kalshi.com"
            or not re.fullmatch(r"/markets/(?:kx/m/kxbtc15m-[a-z0-9-]+|kxbtc15m/btc-15-min(?:/kxbtc15m-[a-z0-9]+)?)", parsed.path)
            or parsed.query or parsed.fragment):
        raise ValueError("Expected an official Bitcoin 15-minute market URL")
    return ["/usr/bin/chromium-browser", "--user-data-dir=" + str(home / ".config/kalshi-trading-chromium"),
            "--app=" + url, "--class=" + CLASS, "--window-size=400,820", "--ozone-platform=x11",
            # Dark browser preference (prefers-color-scheme: dark), which Kalshi's own
            # theme follows. Not the auto-darkening feature, which inverts colours.
            "--force-dark-mode",
            "--load-extension=" + str(home / ".local/share/signal-desk/companion-extension")]



def initial_geometry(text):
    """Use the active desktop work area; unknown output leaves Chromium defaults."""
    for line in text.splitlines():
        match = re.fullmatch(r"\d+\s+\*\s+DG:\s*\d+x\d+\s+VP:\s*-?\d+,-?\d+\s+WA:\s*(-?\d+),(-?\d+)\s+(\d+)x(\d+)(?:\s+.*)?", line.strip())
        if not match:
            continue
        x, y, width, height = map(int, match.groups())
        if not (320 <= width <= 100000 and 400 <= height <= 100000 and abs(x) <= 100000 and abs(y) <= 100000):
            return []
        window_width, window_height = min(400, width), min(820, height)
        left = max(x, x + width - window_width - 16)
        # 72 px down: KWin's 28 px title bar then starts below the fullscreen
        # dashboard's 36 px header, whose controls (Companion space, fullscreen,
        # close) a window kept above would otherwise cover.
        top = min(y + 72, y + height - window_height)
        return [f"--window-size={window_width},{window_height}", f"--window-position={left},{top}"]
    return []


def matching_window(text):
    for line in text.splitlines():
        fields = line.split(None, 4)
        if len(fields) >= 4 and fields[2].split(".")[-1].lower() == CLASS:
            return fields[0]
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("url", nargs="?", default=SERIES)
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    try:
        command = launch_args(Path.home(), args.url)
        if args.dry_run:
            print(json.dumps(command))
            return
        windows = subprocess.run(["wmctrl", "-lx"], check=True, capture_output=True, text=True)
        window = matching_window(windows.stdout)
        if window:
            # Activation restores a minimized window. Never replace the official page/draft.
            subprocess.run(["wmctrl", "-ia", window], check=True)
            return
        # Placement applies only to a new window; restore never disturbs its geometry.
        try:
            desktops = subprocess.run(["wmctrl", "-d"], check=True, capture_output=True, text=True)
            geometry = initial_geometry(desktops.stdout)
            if geometry:
                command = [argument for argument in command if not argument.startswith("--window-size=")] + geometry
        except (OSError, subprocess.CalledProcessError):
            pass
        os.execv(command[0], command)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        print("Kalshi Trading unavailable: " + str(error), file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
