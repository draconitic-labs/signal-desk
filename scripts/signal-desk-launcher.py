#!/usr/bin/env python3
"""Restore one native dashboard, or start its installed binary."""
import os
from pathlib import Path
import subprocess

CLASS = "Signal-desk"


def matching_window(text):
    for line in text.splitlines():
        fields = line.split(None, 4)
        if len(fields) >= 4 and fields[2].split(".")[-1] == CLASS:
            return fields[0]
    return None


def main():
    # The native XWayland class, rather than title, identifies our dashboard.
    windows = subprocess.run(["wmctrl", "-lx"], check=True, capture_output=True, text=True)
    window = matching_window(windows.stdout)
    if window:
        subprocess.run(["wmctrl", "-ia", window], check=True)
        return
    os.environ["GDK_BACKEND"] = "x11"
    os.environ["WEBKIT_DISABLE_DMABUF_RENDERER"] = "1"
    binary = str(Path.home() / ".local/share/signal-desk/signal-desk")
    import sys
    os.execv(binary, [binary, *sys.argv[1:]])


if __name__ == "__main__":
    main()
