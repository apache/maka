#!/usr/bin/env python3
"""The gallery's frames, start time and memory on an Android device, page by page.

This reads what Android itself records (`dumpsys gfxinfo`) for the packaged
gallery, a release build (`nsh test --target android --fps` measures the
development host). For each demo of the
index it opens the page (the push and its first frames), lets it idle, scrolls
it and goes back; each phase resets the window's frame statistics and reads
them back: frames drawn, janky frames (frames Android counts as late), missed
vsyncs, frame-time percentiles and the slowest frames of `framestats`. Rows are
found by their text in the accessibility tree, so no coordinate is hard-coded.

Build a non-debuggable APK first; a debuggable one is several times slower:

    nsh package examples/gallery --target android --abi arm64-v8a -o out
    adb install -r out/Gallery.apk
    python3 examples/gallery/tools/android_perf.py --out main.json [--only Shader,Styles]
    python3 examples/gallery/tools/android_perf.py --report main.json [other.json]

`--startup N` also cold-starts the app N times (`am start -W`, the time until
the window's first frame) and `--memory` reads `dumpsys meminfo` on the index
before and after the tour.
"""

import argparse
import json
import re
import statistics
import subprocess
import sys
import time
import xml.etree.ElementTree as ET
from pathlib import Path

GALLERY = Path(__file__).resolve().parent.parent
PKG = "com.longbridge.nsh.gallery"
ACTIVITY = f"{PKG}/com.longbridge.nsh.AppActivity"


def index_order(src):
    """The demos in the order the index lists them.

    `App.tsx` defines the components alphabetically and lists them under the
    subheadings of `purposes`, so its source order is not the index's. Finding
    a row scrolls by that order, so it must be the index's.
    """
    def names(text):
        return re.findall(r'\{ name: "([^"]+)", detail:', text)

    primitives = names(src[src.index("const primitives"):src.index("const components")])
    purposes = src[src.index("const purposes"):src.index("const byName")]
    by_purpose = [n for p in re.findall(r'\["[^"]+", \[([^\]]*)\]\]', purposes) for n in re.findall(r'"([^"]+)"', p)]
    groups = src[src.index("const allGroups"):]
    elements = groups.index('title: "Elements"')
    return names(groups[:elements]) + primitives + by_purpose + names(groups[elements:])


# A demo a phone hides is skipped when the index ends without it.
DEMOS = index_order((GALLERY / "App.tsx").read_text())
PHASES = ("open", "idle", "scroll", "back")
GFXINFO = {
    "Total frames rendered": "frames",
    "Janky frames": "janky",
    "50th percentile": "p50",
    "90th percentile": "p90",
    "95th percentile": "p95",
    "99th percentile": "p99",
    "Number Missed Vsync": "missed_vsync",
    "Number Slow UI thread": "slow_ui",
    "Number Frame deadline missed": "deadline_missed",
}


class Device:
    def __init__(self, serial):
        self.serial = serial
        self.width, self.height = map(int, self.sh("wm size").split()[-1].split("x"))

    def adb(self, *args, check=True):
        cmd = ["adb", *(["-s", self.serial] if self.serial else []), *args]
        r = subprocess.run(cmd, capture_output=True, text=True, errors="replace")
        if r.returncode != 0 and re.search(r"not found|offline|no devices", r.stderr):
            # A USB link that drops for a moment: wait for the device to come back.
            print("waiting for the device", file=sys.stderr)
            subprocess.run(["adb", *cmd[1:-len(args)], "wait-for-device"], timeout=120)
            r = subprocess.run(cmd, capture_output=True, text=True, errors="replace")
        if check and r.returncode != 0:
            raise RuntimeError(f"adb {' '.join(args)}: {r.stderr.strip()}")
        return r.stdout

    def sh(self, cmd, check=True):
        return self.adb("shell", cmd, check=check)

    def in_app(self):
        m = re.search(r"mCurrentFocus=Window\{\S+ \S+ ([^}]+)\}", self.sh("dumpsys window"))
        return bool(m) and m.group(1).startswith(PKG)

    def nodes(self):
        """(text, (x1, y1, x2, y2)) of every node with a text or a description."""
        for _ in range(3):
            self.sh("uiautomator dump /data/local/tmp/nsh-perf.xml", check=False)
            xml = self.adb("exec-out", "cat", "/data/local/tmp/nsh-perf.xml", check=False)
            try:
                root = ET.fromstring(xml)
                break
            except ET.ParseError:
                time.sleep(0.5)
        else:
            return []
        out = []
        for n in root.iter("node"):
            # Ellipsized descriptions carry zero-width no-break spaces.
            text = (n.get("text") or n.get("content-desc") or "").replace("﻿", "").strip()
            b = re.findall(r"\d+", n.get("bounds", ""))
            if text and len(b) == 4:
                out.append((text, tuple(map(int, b))))
        return out

    def tap(self, x, y):
        self.sh(f"input tap {x} {y}")

    def swipe(self, y1, y2, ms):
        x = self.width // 2
        self.sh(f"input swipe {x} {int(y1)} {x} {int(y2)} {ms}")

    def back(self):
        self.sh("input keyevent 4")

    def frames(self):
        return parse_gfxinfo(self.sh(f"dumpsys gfxinfo {PKG} framestats", check=False))

    def pss_mb(self):
        m = re.search(r"TOTAL PSS:\s+(\d+)", self.sh(f"dumpsys meminfo {PKG}", check=False))
        return round(int(m.group(1)) / 1024, 1) if m else None


def parse_gfxinfo(text):
    """The summary of the first window in `dumpsys gfxinfo` and its three slowest frames."""
    s = {}
    for line in text.splitlines():
        line = line.strip()
        for key, name in GFXINFO.items():
            if line.startswith(key + ":") and name not in s:
                m = re.search(r"(\d+(?:\.\d+)?)", line[len(key) + 1:])
                if m:
                    s[name] = float(m.group(1))
    rows, header, inside = [], None, False
    for line in text.splitlines():
        if line.startswith("---PROFILEDATA---"):
            inside = not inside
            continue
        if inside:
            p = line.rstrip(",").split(",")
            if p[0] == "Flags":
                header = p
            elif header and len(p) == len(header) and p[0] == "0":
                r = dict(zip(header, map(int, p)))
                rows.append((
                    (r["FrameCompleted"] - r["IntendedVsync"]) / 1e6,  # the whole frame
                    (r["SyncStart"] - r["HandleInputStart"]) / 1e6,  # the UI thread
                    (r["FrameCompleted"] - r["SyncStart"]) / 1e6,  # the render thread and GPU
                ))
    rows.sort(reverse=True)
    s["worst"] = [[round(t, 1), round(u, 1), round(g, 1)] for t, u, g in rows[:3]]
    if s.get("frames"):
        s["janky_pct"] = round(100 * s.get("janky", 0) / s["frames"], 1)
    return s


def to_index(dev):
    """Back to the gallery's index, launching the app if it is not in front."""
    for _ in range(6):
        if not dev.in_app():
            dev.sh(f"am start -W -n {ACTIVITY}", check=False)
            time.sleep(2.5)
            continue
        texts = {t for t, _ in dev.nodes()}
        if "Gallery" in texts and texts & set(DEMOS):
            return True
        dev.back()
        time.sleep(1.2)
    return False


def find_row(dev, name):
    """Scrolls the index until `name`'s row is in reach of a tap; its center, or None."""
    top, bottom = dev.height * 0.16, dev.height * 0.89  # below the title, above the gesture bar
    last = None
    for _ in range(25):
        nodes = dev.nodes()
        rows = [b for t, b in nodes if t == name]
        if rows:
            x1, y1, x2, y2 = max(rows, key=lambda b: b[2] - b[0])  # the row, not its label
            cy = (y1 + y2) // 2
            if top <= cy <= bottom:
                return dev.width // 2, cy
            down = cy > bottom
        else:
            seen = [DEMOS.index(t) for t, _ in nodes if t in DEMOS]
            down = not seen or max(seen) < DEMOS.index(name)
        shown = tuple(t for t, _ in nodes)
        if shown == last and down:  # the index did not move: its end
            return None
        last = shown
        # Slow drags: no fling, and no tap on a row.
        if down:
            dev.swipe(dev.height * 0.7, dev.height * 0.37, 700)
        else:
            dev.swipe(dev.height * 0.37, dev.height * 0.7, 700)
        time.sleep(0.8)
    return None


def measure(dev, seconds, action=None):
    dev.sh(f"dumpsys gfxinfo {PKG} reset", check=False)
    if action:
        action()
    time.sleep(seconds)
    return dev.frames()


def startup(dev, runs):
    """`am start -W`'s TotalTime of `runs` cold starts, in ms."""
    times = []
    for _ in range(runs):
        dev.sh(f"am force-stop {PKG}", check=False)
        time.sleep(1.5)
        m = re.search(r"TotalTime:\s+(\d+)", dev.sh(f"am start -W -n {ACTIVITY}", check=False))
        if m:
            times.append(int(m.group(1)))
        time.sleep(2)
    return times


def tour(dev, names, results, out):
    h = dev.height
    for name in names:
        if not to_index(dev):
            print(f"{name}: could not get back to the index", file=sys.stderr)
            continue
        at = find_row(dev, name)
        if at is None:
            print(f"{name}: not on this index", file=sys.stderr)
            continue
        page = {"open": measure(dev, 1.5, lambda: dev.tap(*at))}
        if not dev.in_app():
            print(f"{name}: left the app", file=sys.stderr)
            page["left_app"] = True
            results["pages"][name] = page
            continue
        page["idle"] = measure(dev, 3.0)

        def scroll():
            dev.swipe(h * 0.75, h * 0.3, 250)
            time.sleep(0.6)
            dev.swipe(h * 0.75, h * 0.3, 250)
            time.sleep(0.6)
            dev.swipe(h * 0.3, h * 0.75, 250)

        page["scroll"] = measure(dev, 2.0, scroll)
        page["back"] = measure(dev, 1.5, dev.back)
        results["pages"][name] = page
        out.write_text(json.dumps(results, indent=1))  # a run cut short keeps its pages
        print(f"{name}: " + "  ".join(f"{p} {fmt(page[p])}" for p in PHASES), file=sys.stderr)


def fmt(phase):
    """Janky % / missed vsyncs / p90 ms of a phase; "no frames" for one that drew none."""
    if not phase:
        return "–"
    if not phase.get("frames"):
        return "no frames"
    return f"{phase.get('janky_pct', '–')}% / {int(phase.get('missed_vsync', 0))} / {phase.get('p90', '–')}"


def missed(page):
    return sum(page.get(p, {}).get("missed_vsync", 0) for p in PHASES)


def report(paths):
    runs = [json.load(open(p)) for p in paths]
    base = runs[0]
    for run in runs:
        line = f"# {run.get('label', '')} ({run['time']}, {run.get('model', '')})"
        if run.get("startup_ms"):
            line += f" start {min(run['startup_ms'])}–{max(run['startup_ms'])} ms"
            line += f" (median {statistics.median(run['startup_ms'])})"
        if run.get("pss_mb"):
            line += f" PSS {run['pss_mb']}"
        print(line)
    print("| page | " + " | ".join(f"{p}: janky % / missed vsyncs / p90 ms" for p in PHASES)
          + " | slowest frame ms (UI / render) |")
    print("|" + "---|" * (len(PHASES) + 2))
    for name in sorted(base["pages"], key=lambda n: -missed(base["pages"][n])):
        page = base["pages"][name]
        cells = []
        for p in PHASES:
            cell = fmt(page.get(p, {}))
            if len(runs) > 1:
                cell += " → " + fmt(runs[1]["pages"].get(name, {}).get(p, {}))
            cells.append(cell)
        worst = max(((page.get(p, {}).get("worst") or [[0, 0, 0]])[0] for p in PHASES), key=lambda w: w[0])
        print(f"| {name} | " + " | ".join(cells) + f" | {worst[0]} ({worst[1]} / {worst[2]}) |")


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--serial", help="the device (default: adb's only device or ANDROID_SERIAL)")
    ap.add_argument("--out", help="where to write the readings as JSON")
    ap.add_argument("--only", help="comma-separated demos (default: every demo of the index)")
    ap.add_argument("--label", default="", help="a name for this run in reports")
    ap.add_argument("--startup", type=int, default=0, metavar="N", help="also time N cold starts")
    ap.add_argument("--memory", action="store_true", help="also read the PSS before and after the tour")
    ap.add_argument("--report", nargs="+", metavar="JSON", help="print a table of one run, or compare two")
    a = ap.parse_args()
    if a.report:
        report(a.report)
        return
    if not a.out:
        ap.error("--out is needed to measure")
    dev = Device(a.serial)
    results = {
        "label": a.label,
        "time": time.strftime("%Y-%m-%d %H:%M:%S"),
        "model": dev.sh("getprop ro.product.model").strip(),
        "android": dev.sh("getprop ro.build.version.release").strip(),
        "pages": {},
    }
    if a.startup:
        results["startup_ms"] = startup(dev, a.startup)
        print(f"start: {results['startup_ms']} ms", file=sys.stderr)
    dev.sh(f"am force-stop {PKG}", check=False)
    dev.sh(f"am start -W -n {ACTIVITY}", check=False)
    time.sleep(5)
    if a.memory:
        results["pss_mb"] = {"index": dev.pss_mb()}
    out = Path(a.out)
    tour(dev, a.only.split(",") if a.only else DEMOS, results, out)
    if a.memory and to_index(dev):
        time.sleep(3)
        results["pss_mb"]["after_tour"] = dev.pss_mb()
    out.write_text(json.dumps(results, indent=1))
    print(f"wrote {a.out}", file=sys.stderr)


if __name__ == "__main__":
    main()
