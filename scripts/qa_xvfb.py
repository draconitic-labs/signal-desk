#!/usr/bin/env python3
"""Capture all actual app modes on isolated Xvfb. No compositor or private D-Bus."""
from __future__ import annotations
import argparse
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import tempfile
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, required=True)
parser.add_argument("--output", type=Path, required=True)
parser.add_argument("--warmup-seconds", type=int, default=15)
parser.add_argument("--observe-rollover", action="store_true")
parser.add_argument("--rollover-timeout", type=int, default=940)
args = parser.parse_args()
binary = args.binary.resolve(strict=True)
output = args.output.resolve()
output.mkdir(parents=True, exist_ok=True)
processes = []

def stop():
    for process in reversed(processes):
        if process.poll() is None:
            try:
                os.killpg(process.pid, signal.SIGTERM)
                process.wait(timeout=5)
            except ProcessLookupError:
                pass
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=5)

try:
    with tempfile.TemporaryDirectory(prefix="kalshi-desk-qa-") as temporary, (output / "app.log").open("w") as log:
        scratch = Path(temporary)
        read_fd, write_fd = os.pipe()
        xvfb = subprocess.Popen(["Xvfb", "-displayfd", str(write_fd), "-screen", "0", "1920x1080x24", "-nolisten", "tcp"], pass_fds=(write_fd,), stdout=log, stderr=log, start_new_session=True)
        processes.append(xvfb)
        os.close(write_fd)
        number = b""
        deadline = time.monotonic() + 15
        while not number.endswith(b"\n"):
            if not select.select([read_fd], [], [], max(0, deadline-time.monotonic()))[0]:
                raise RuntimeError("Xvfb did not start")
            chunk = os.read(read_fd, 100)
            if not chunk:
                raise RuntimeError("Xvfb exited")
            number += chunk
        os.close(read_fd)
        env = os.environ.copy()
        env.update(DISPLAY=":" + number.decode().strip(), GDK_BACKEND="x11",
                   DBUS_SESSION_BUS_ADDRESS="unix:path=/nonexistent", NO_AT_BRIDGE="1", GTK_A11Y="none",
                   WEBKIT_DISABLE_COMPOSITING_MODE="1", WEBKIT_DISABLE_DMABUF_RENDERER="1",
                   XDG_CONFIG_HOME=str(scratch / "config"), XDG_CACHE_HOME=str(scratch / "cache"),
                   TMPDIR=str(scratch), SIGNAL_DESK_QA_REPORT=str(output / "dom.json"))
        env.pop("WAYLAND_DISPLAY", None)
        # Existing external credential paths stay untouched; no fake seed data is injected.
        app = subprocess.Popen([str(binary)], env=env, stdout=log, stderr=log, start_new_session=True)
        processes.append(app)
        def xdo(*arguments, capture=False):
            return subprocess.run(["xdotool", *arguments], env=env, check=True, capture_output=capture, text=capture)
        deadline = time.monotonic() + 60
        window = None
        while time.monotonic() < deadline:
            found = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^Signal Desk$"], env=env, capture_output=True, text=True)
            if found.stdout.strip():
                window = found.stdout.split()[0]
                break
            if app.poll() is not None:
                raise RuntimeError(f"App exited {app.returncode}")
            time.sleep(0.25)
        if not window:
            raise RuntimeError("App window did not appear")
        trace = []
        def observe():
            try:
                report = json.loads((output / "dom.json").read_text())
                sample = {"observed_local_ms": int(time.time()*1000), "mode": report.get("mode"), "snapshot": report.get("snapshot"), "renderingError": report.get("renderingError"), "bodyOverflow": report.get("bodyOverflow")}
                if not trace or (sample.get("snapshot") or {}).get("now_ms") != (trace[-1].get("snapshot") or {}).get("now_ms"):
                    trace.append(sample)
                return report
            except (OSError, ValueError, TypeError):
                return None
        for _ in range(max(0,min(args.warmup_seconds,120))):
            observe()
            if app.poll() is not None: raise RuntimeError("App exited during live warm-up")
            time.sleep(1)
        first_report = observe()
        first_ticker = (first_report.get("snapshot") or {}).get("ticker") if first_report else None
        print("Live initial ticker: " + str(first_ticker), flush=True)
        records = []
        for mode, key in [("desk", "ctrl+1"), ("float", "ctrl+2"), ("strip", "ctrl+3")]:
            xdo("windowfocus", window)
            xdo("key", "--window", window, key)
            time.sleep(1.5)
            subprocess.run(["import", "-window", window, str(output / f"{mode}.png")], env=env, check=True)
            geometry = xdo("getwindowgeometry", "--shell", window, capture=True).stdout
            properties = subprocess.run(["xprop", "-id", window, "_NET_WM_STATE", "WM_CLASS"], env=env, capture_output=True, text=True, check=True).stdout
            report = json.loads((output / "dom.json").read_text()) if (output / "dom.json").exists() else None
            records.append({"mode": mode, "geometry": geometry, "properties": properties, "dom": report})
        (output / "window-report.json").write_text(json.dumps(records, indent=2) + "\n")
        for record in records:
            dom = record["dom"] or {}
            if dom.get("renderingError") or dom.get("bodyOverflow") or dom.get("overflows"):
                raise RuntimeError(f"Rendering/layout failure in {record['mode']}")
            expected = ["benchmark", "quotes"] if record["mode"] == "desk" else ["benchmark"]
            if not all(dom.get("chartInstances", {}).get(kind) for kind in expected):
                raise RuntimeError(f"Missing chart instance in {record['mode']}")
        if args.observe_rollover:
            if not first_ticker: raise RuntimeError("No initial live ticker for rollover observation")
            rollover_deadline = time.monotonic() + min(max(args.rollover_timeout,1),1000)
            transition = None
            while time.monotonic() < rollover_deadline:
                report = observe()
                current = (report.get("snapshot") or {}).get("ticker") if report else None
                if current and current != first_ticker:
                    transition = {"previous_ticker":first_ticker,"new_ticker":current,"observed_local_ms":int(time.time()*1000),"report":report}
                    for _ in range(5):
                        time.sleep(1)
                        observe()
                    subprocess.run(["import","-window",window,str(output/"rollover.png")],env=env,check=True)
                    break
                if app.poll() is not None: raise RuntimeError("App exited before rollover")
                time.sleep(1)
            (output/"rollover-report.json").write_text(json.dumps({"transition":transition,"trace":trace},indent=2))
            if not transition: raise RuntimeError("Live rollover was not observed before bounded deadline")
            print("Observed live rollover: "+first_ticker+" -> "+transition["new_ticker"],flush=True)
        if not report or report.get("mode") != "strip":
            raise RuntimeError("Final mode did not reach the bundled interface")
        # Exercise the real Close button; Alt+F4 needs a window manager, which QA excludes.
        xdo("mousemove", "--window", window, str(report["width"] - 21), "14")
        xdo("click", "1")
        app.wait(timeout=10)
        if app.returncode != 0:
            raise RuntimeError(f"Close exited {app.returncode}")
        print(f"Captured three modes and verified clean Close: {output}")
finally:
    stop()
