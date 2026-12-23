#!/usr/bin/env python3
"""The falling-notes bench on an Android device: frames, CPU and memory per mode.

This reads what Android records for the packaged release build (`nsh test
--target android --fps` measures the development host):
for each mode (glow on/off × simple/dense) it resets the window's frame
statistics (`dumpsys gfxinfo <pkg> reset`), plays the mode for `--seconds`, and
reads back the frames drawn, the janky ones and the frame-time percentiles;
the CPU time the process spent in that window (`/proc/<pid>/stat` utime +
stime, as a percentage of one core); and its total PSS (`dumpsys meminfo`).

Build a non-debuggable APK first; a debuggable one is several times slower:

    nsh package examples/bench/falling-notes --target android --abi arm64-v8a -o out
    adb install -r "out/Falling notes bench.apk"
    python3 examples/bench/falling-notes/android_bench.py --out main.json
    python3 examples/bench/falling-notes/android_bench.py --report main.json other.json
"""

import argparse
import json
import re
import subprocess
import sys
import time
import xml.etree.ElementTree as ET

PKG = "com.example.falling_notes_bench"
ACTIVITY = "com.longbridge.nsh.AppActivity"
# Mode → the button to press from the previous mode (the app starts in glow, simple):
# the density button, then the glow button, then the density button again.
MODES = [("glow simple", None), ("glow dense", "dense"), ("flat dense", "glow"), ("flat simple", "dense")]


def adb(*args, check=True):
    return subprocess.run(["adb", *args], capture_output=True, text=True, check=check).stdout


def pid():
    out = adb("shell", "pidof", PKG, check=False).strip()
    return int(out.split()[0]) if out else None


def cpu_ticks(p):
    stat = adb("shell", "cat", f"/proc/{p}/stat")
    # Fields after the command name (which may hold spaces) start at ')'.
    fields = stat[stat.rindex(")") + 2 :].split()
    return int(fields[11]) + int(fields[12])  # utime + stime, fields 14 and 15


def clk_tck():
    out = adb("shell", "getconf", "CLK_TCK", check=False).strip()
    return int(out) if out.isdigit() else 100


def pss_mb():
    out = adb("shell", "dumpsys", "meminfo", PKG)
    m = re.search(r"TOTAL PSS:\s+(\d+)", out) or re.search(r"^\s*TOTAL\s+(\d+)", out, re.M)
    return int(m.group(1)) / 1024 if m else None


def gfx():
    out = adb("shell", "dumpsys", "gfxinfo", PKG)

    def num(label):
        m = re.search(label + r":\s+(\d+)", out)
        return int(m.group(1)) if m else None

    def pct(p):
        m = re.search(rf"{p}th percentile:\s+(\d+)ms", out)
        return int(m.group(1)) if m else None

    return {
        "frames": num("Total frames rendered"),
        "janky": num("Janky frames"),
        "p50": pct(50),
        "p90": pct(90),
        "p99": pct(99),
    }


def buttons():
    """Where the glow and density buttons are, found once by their first labels.

    `uiautomator dump` waits for the UI to idle, which an app drawing every
    frame never does, so later dumps can be stale: the buttons do not move, so
    their centers are read once at the start.
    """
    adb("shell", "uiautomator", "dump", "/sdcard/ui.xml")
    xml = adb("shell", "cat", "/sdcard/ui.xml")
    found = {}
    for node in ET.fromstring(xml).iter("node"):
        for key, label in (("glow", "Glow on"), ("dense", "Simple")):
            if label in (node.get("text"), node.get("content-desc")):
                x1, y1, x2, y2 = map(int, re.findall(r"\d+", node.get("bounds")))
                found[key] = ((x1 + x2) // 2, (y1 + y2) // 2)
    if len(found) != 2:
        sys.exit(f"buttons not found on screen: {found}")
    return found


def run(seconds, warmup):
    adb("shell", "am", "force-stop", PKG)
    adb("shell", "am", "start", "-W", "-n", f"{PKG}/{ACTIVITY}")
    time.sleep(warmup)
    p = pid()
    if p is None:
        sys.exit(f"{PKG} is not running")
    hz = clk_tck()
    at = buttons()
    results = {}
    for mode, press in MODES:
        if press:
            adb("shell", "input", "tap", *map(str, at[press]))
        time.sleep(1)
        adb("shell", "dumpsys", "gfxinfo", PKG, "reset")
        t0, c0 = time.monotonic(), cpu_ticks(p)
        time.sleep(seconds)
        t1, c1 = time.monotonic(), cpu_ticks(p)
        row = gfx()
        row["fps"] = round(row["frames"] / (t1 - t0), 1) if row["frames"] is not None else None
        row["cpu"] = round(100 * (c1 - c0) / hz / (t1 - t0))
        row["pss_mb"] = round(pss_mb() or 0)
        results[mode] = row
        print(f"{mode:12} {row}", flush=True)
    return results


def report(paths):
    runs = [(p, json.load(open(p))) for p in paths]
    keys = ["fps", "janky", "p50", "p90", "p99", "cpu", "pss_mb"]
    print("mode".ljust(12), *(f"{p}:{k}".rjust(10) for p, _ in runs for k in keys))
    for mode, _ in MODES:
        print(mode.ljust(12), *(str(r[mode].get(k)).rjust(10) for _, r in runs for k in keys))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seconds", type=float, default=10)
    ap.add_argument("--warmup", type=float, default=4)
    ap.add_argument("--out")
    ap.add_argument("--report", nargs="+")
    a = ap.parse_args()
    if a.report:
        return report(a.report)
    results = run(a.seconds, a.warmup)
    if a.out:
        json.dump(results, open(a.out, "w"), indent=1)


if __name__ == "__main__":
    main()
