---
title: Performance report
description: Measured numbers of NSH apps - commit and frame costs from NSH's baselines, start time, memory and size against a native AppKit window, engine benchmarks on macOS and Linux, the gallery's frame rate, CPU and memory page by page on Linux, macOS, Windows and iOS, and its frames, start time and memory on Android - with how to reproduce them.
order: 60
group: tools
---

# Performance report

What NSH apps cost, measured. How NSH keeps them fast and how to measure your own app is in [Performance](./performance.md).
How NSH compares with other GUI frameworks (Slint, Qt, Flutter, Tauri and the Rust GUI frameworks) on the same app,
under real input, is in [GUI Bench](https://huacnlee.github.io/gui-bench/).

## Baselines

From NSH's own baselines (Apple silicon unless noted):

| Scenario | Numbers |
|---|---|
| Counter app, headless (debug) | First frame ~0.5–0.65 ms (58 ops / 49 mount items); one tap ~0.15 ms |
| Counter app, Mac Catalyst (release) | First frame ~1.05–1.15 ms (about 0.7 ms of it lays out 10 texts with CoreText for the first time); one tap ~0.12 ms |
| Gallery photo list, headless (debug) | First frame 653 ops / 224 nodes, ~2.7 ms |
| Scrolling the photo list, Catalyst (release) | Rebinding one row while scrolling slowly ~0.4 ms; a whole screen of ~32 rows on a fast fling 0.9–1.6 ms |
| Scrolling the photo list, Android emulator (arm64, release) | Rebinding one row ~0.3–0.4 ms (JS ~60 µs) |
| Engine startup (release) | ~75–155 µs; the global APIs (`fetch`, `URL`, ...) cost nothing until first used, then ~90 µs |
| Hot reload | ~120 ms from saving a file to the new version running; applying the update 0.2–0.5 ms |

## Startup, memory and CPU against a native window

How close an NSH app comes to a window written directly in AppKit. Measured on a Mac mini (Apple M6, 12 cores, 32 GB,
screen locked) with NSH 0.8.1: `examples/counter` from the `v0.8.1` tag is built with `nsh build --release` and loaded
by the release's prebuilt runtime. The reference is a counter window written in Swift with AppKit alone.

*Window on screen* is the time from starting the process to its first window on screen, with the files in the disk
cache. *Footprint* is the memory macOS charges the process (what Activity Monitor shows).

<div class="data-table">

| Measurement | NSH counter, full runtime | NSH counter, runtime with only `js` and `svg` | AppKit window, for reference |
|---|---|---|---|
| Window on screen | 146–165 ms | — | 132–139 ms |
| First start of a new copy of the executable | 0.63–0.91 s | — | 0.34–0.68 s |
| Footprint at rest | 26.4–26.5 MB | — | 18.7–18.8 MB |
| Resident (RSS) at rest | 108 MB | — | 80 MB |
| CPU at rest | 0% | — | 0% |
| Executable, stripped | 43.7 MB | — | 0.06 MB |

</div>

Six starts each; the first start of each process (772 ms for NSH, 624 ms for AppKit) reads the files from disk and is
left out. *First start of a new copy* copies the executable to a new file before each of three starts, so macOS checks
it as new. The runtime with only `js` and `svg` was not built again for 0.8.1; with the nightly of 2026-12-01 on a
MacBook Air (Apple M3) it took 178–217 ms to the window, held 22–23 MB and was 25.4 MB, against 180–193 ms, 23–24 MB
and 54.6 MB for the full runtime then.

- **Start**: an NSH app is on screen 10–30 ms after an AppKit window. About 100 ms goes to AppKit itself: `NSApplication`,
  the menus and the window. NSH's own work takes about 5 ms of it: evaluating the app's bytecode (~0.5 ms) and the
  first commit (~1 ms headless), the rest laying out text and creating views.
- **First start of a new copy**: macOS checks a new executable the first time it runs, as after a download.
  A larger executable takes longer, so this time follows the size.
- **Memory**: an NSH app at rest holds about 8 MB more than the AppKit window with 0.8.1 (4–5 MB with the nightly of
  2026-12-01 on the MacBook Air).
- **CPU**: an app at rest draws no frame and runs no JS.
- **Size**: the full runtime carries every module, for apps that run without packaging. `nsh package` builds only the
  modules an app uses, so a packaged app is smaller ([App size](#app-size-1)).

## Engine benchmarks on macOS and Linux

The same benchmarks from `examples/bench`, run on two machines, release builds:

- **macOS**: a Mac mini (Apple M6, 12 cores, 32 GB), measured again with NSH 0.8.1 (the released `nsh` and its
  prebuilt runtime, the `v0.8.1` examples), three runs each. Its screen was locked, so the display ran at about
  39–46 Hz.
- **Linux**: a desktop (Intel Core Ultra 7 270K Plus, 24 threads, Hyprland on Wayland) with a 4K display at 60 Hz. The
  headless column was measured again with NSH 0.8.1 (the released `nsh` and the `v0.8.1` examples), three runs each.

### Headless

`nsh test --trace` without a window measures the engine, the reactive graph and layout, the code all platforms share.
A *commit* applies one JS turn's changes. A *mount item* is one change sent to the platform's views.

<div class="data-table">

| Benchmark | Measurement | macOS | Linux |
|---|---|---|---|
| Counter (`examples/counter`) | First commit | 0.07 ms (50 mount items) | 0.12–0.13 ms |
| | One tap | 0.04–0.10 ms | 0.02–0.07 ms |
| `RichEditor`, 1,000 paragraphs | First commit | 2.1–2.4 ms (1,658 mount items) | 4.2–5.6 ms |
| | One edit, whole turn | 0.15–0.31 ms | 0.09–0.13 ms |
| `RichEditorNodeViews`, 300 inline node views | One edit, whole turn | 1.0–2.1 ms (305 mount items) | 1.2–1.4 ms |
| `RichEditorLongDocument`, 5,000 lines | First commit | 9.1–9.3 ms | 19.1–21.4 ms |
| `MarkdownDefinitions`, a 40 KB document | First commit | 25.9–27.1 ms | 53.8–57.9 ms |
| | One replacement | 0.69–1.8 ms | 0.40–0.67 ms |
| `TextViewStream` | First commit | 7.2 ms | 17.1–17.6 ms |
| | One streamed chunk | 0.19–0.95 ms | 0.19–0.29 ms |
| `link-hints`, 2,000 links (21,008 nodes) | First commit | 43.2–44.4 ms | 84.9–86.2 ms |
| | One update | 0.02–0.03 ms | 0.05–0.11 ms |
| `Inputs`, a `Select` of 10,000 items | One keystroke in its search | 0.30–0.64 ms | 0.54–0.94 ms |
| `data-table`, 100,000 rows × 20 columns | First commit | 2.9–3.1 ms | 8.8–9.1 ms |
| | One scroll step | 0.09–0.12 ms | 0.13–0.21 ms |

</div>

One replacement in `MarkdownDefinitions` now reads only the blocks around the change and the document's definitions
([#3833](https://github.com/longbridge/nsh/pull/3833)). On macOS it went from 6.7–8.5 ms to 0.55–1.4 ms; the first
of six replacements takes 5.0–5.8 ms (26–32 ms before). Both columns, from 0.8.1, include it; with 0.8.1 on macOS the
first replacement takes 4.3–4.4 ms and the other five 0.69–1.8 ms.

An edit in `RichEditor` now walks only the top-level blocks it changed, and an edit before inline node views keeps
those views instead of making them again ([#3826](https://github.com/longbridge/nsh/pull/3826)). Against `c1e362b`,
on the same machine, the last four of eight edits: `RichEditor` went from 0.71–0.92 ms to 0.39–0.65 ms a turn;
`RichEditorNodeViews` from 2,105 mount items and 1.8–2.5 ms a turn to 305 items and 1.3–2.4 ms (the commit alone
from 1.3–1.9 ms to 0.69–1.1 ms). First commits went from 4.6–4.7 ms to 2.5–3.9 ms for `RichEditor` and from
17.1–17.6 ms to 11.8–12.0 ms for `RichEditorLongDocument`. Both columns, from 0.8.1, include it.

First commits take 70–210% longer on the Linux machine. Its x86_64 cores are slower than Apple silicon on one thread,
and this code is the same on both. Single steps such as a tap, an edit or an update stay within about a factor of three either way.

Against the earlier macOS column (the nightly of 2026-12-01 and `main` builds of that week, on the same Mac mini),
0.8.1 is faster or on par in most rows. Three rows are slower: `link-hints`' first commit (40.0 → 43.2–44.4 ms), a
`MarkdownDefinitions` replacement (0.55–1.4 → 0.69–1.8 ms) and a streamed chunk in `TextViewStream` (0.16–0.29 →
0.19–0.95 ms). The chunk row
is the p5–p95 of 40 chunks; the first chunks take 1.9–2.4 ms and the cost settles at about 0.2 ms after twenty. Steps
are the last four of eight (counter, `RichEditor`, `RichEditorNodeViews`, `link-hints`), the last five of six
replacements, both keystrokes, and the p5–p95 of every scroll step and chunk. The counter's tap and the `link-hints`
update are the commit alone; the other steps are whole turns.

### In a window

`examples/bench/jank/jank.py` starts a real window, animates and scrolls it, and reads every frame. Three runs each:

<div class="data-table">

| Scenario | macOS | Linux |
|---|---|---|
| Animation, frame p95 / max | 0.17 / 0.24 ms | 1.54 / 1.89 ms |
| Scrolling a 10,000-row `List`, frame p95 / max | 1.26 / 2.44 ms | 2.11 / 2.83 ms |
| Test start to first screen | 580 ms (568–1,322 ms) | 559 ms |

</div>

On macOS the display ran at 39–46 Hz (the screen was locked), and no frame of either scenario took longer than a
refresh. The first of the three starts, 1,322 ms, is the first run of the freshly unpacked host; the table gives the
median. *Test start to first screen* includes starting the test host and packaging the app. It is not the start time a user
sees; that is in [Startup, memory and CPU](#startup-memory-and-cpu-against-a-native-window).

`examples/bench/data-table` scrolled in a window (`nsh test --target macos --fps`, `--target linux`), 100,000 rows of
20 columns:

<div class="data-table">

| Measurement | macOS | Linux |
|---|---|---|
| Frame p95 | 2.7–4.4 ms (6.4–7.3 ms in the first second) | 2.0–2.6 ms |
| Frames over 8.3 ms | one, in the first second, in one of three runs | none |
| CPU | 17–24% | 13–18% |
| Commits per scroll wheel event | 2 (the nightly of 2026-12-01, not read again) | 2 |

</div>

On macOS, text painted off the main thread now reuses surfaces of the same size instead of creating one for every
recycled cell ([#3829](https://github.com/longbridge/nsh/pull/3829)). With the nightly before it, frame p95 was
5.8–6.5 ms and CPU 40–50%. The macOS column is 0.8.1 at the locked screen's 24–34 frames a second; a faster display
draws more frames and costs more CPU.

Over two minutes of scrolling up and down on macOS (the nightly of 2026-12-01), the process grows from 65 MB to about
90 MB in the first 45 seconds as it fills its glyph, text and layer caches. Over the next 75 seconds it adds 1.7 MB.
With 0.8.1, the test's eleven seconds of scrolling take it from 65 MB to 128 MB, flat over the last four seconds. The JS heap stays at
0.6 MB and the table keeps 1,014 nodes the whole time.

Reproduce:

```sh
echo 'for (let i = 0; i < 8; i++) await app.press("+1");' | nsh test examples/counter/App.tsx --trace
echo 'for (let i = 0; i < 8; i++) await app.press("id:edit");' | nsh test examples/bench/RichEditor.tsx --trace
echo 'for (let i = 0; i < 8; i++) await app.press("id:edit");' | nsh test examples/bench/RichEditorNodeViews.tsx --trace
nsh test examples/bench/RichEditorLongDocument.tsx --trace
echo 'await app.wait(100); for (let i = 0; i < 6; i++) await app.press("id:replace"); await app.wait(100);' | nsh test examples/bench/MarkdownDefinitions.tsx --trace
nsh test examples/bench/data-table/scroll.test.tsx --trace
nsh test examples/bench/data-table/scroll.test.tsx --target macos --fps -v
python3 examples/bench/jank/jank.py
```

## Linux (GTK 4)

Measured on a Linux desktop (x86_64, 24 threads, NVIDIA GPU), release builds, the gallery in a 1896 × 1030 window on a
120 Hz display, every reading taken automatically by `examples/gallery/tools/perf.py` (`nsh test --target linux --fps`,
one line a second; CPU is the whole process, in percent of one core). *Frame p95* is the main thread's time per drawn
frame at the 95th percentile: under 8.3 ms, a frame fits a 120 Hz refresh.

### Animated demos

<div class="data-table">

| Demo | FPS | Frame p95 | CPU |
|---|---|---|---|
| Stocks: 22 live sparklines, an intraday chart, order book, tape | 117–120 | 5–6 ms | 25–29% (1200 × 800), 28–32% (1896 × 1030) |
| Stocks, the window filling a 4K 144 Hz display at 1.6× | 143–145 | 4.1–4.4 ms | 26–29% |
| Canvas: a gauge, a clock, a dot matrix | 120 | 2.6–4.4 ms | 5–10% |
| Animations: three native loops, springs, sequences | 120 | 2.0 ms | 12–13% |

</div>

### Every page

Every page of the gallery, as it opens and while the test scrolls it, in a 1200 × 800 window on a 144 Hz display (the
same machine). NSH draws a frame only when something on screen changes, so *FPS* here is the rate while something
moves: one frame per median gap between drawn frames (`perf.py`'s `moving`); at the display's 144, every frame of an
animation or a scroll comes one refresh after the last. *Over one refresh* is the share of frames that took longer
than a refresh (6.9 ms). Images' GIF and WebP play at their own frame rates (about 50 FPS here), as does video. Physics, Overlays and Menus are short: in 1200 × 800 a scroll reaches their end within a few frames, so they are measured in a 900 × 500 window, where they have room to scroll.

<div class="data-table">

| Page | Frames come from | FPS | Frame p95 | Over one refresh | CPU |
|---|---|---|---|---|---|
| Stocks | Live data, native loops | 144 | 4.1 ms | 0% | 26% |
| Stocks, scrolling | Live data, scroll | 144 | 4.1 ms | 0% | 25% |
| Photos, scrolling | Scroll | 144 | 2.8 ms | 2% | 9% |
| Lists, scrolling | Scroll | 143 | 1.7 ms | 0% | 7% |
| Scrolling, scrolling | Scroll | 144 | 1.6 ms | 1% | 4% |
| Navigation, scrolling | Scroll | 143 | 1.7 ms | 0% | 2% |
| Form, scrolling | Scroll | 144 | 1.3 ms | 0% | 4% |
| Resizable, scrolling | Scroll | 143 | 0.6 ms | 0% | 1% |
| Dock, scrolling | Scroll | 142 | 0.5 ms | 1% | 1% |
| Gestures | Springs, a pulsing ring | 144 | 1.6 ms | 0% | 1–5% |
| Physics, scrolling | Scroll (a 900 × 500 window) | 144 | 1.6 ms | 1% | 1% |
| Animations | Native loops | 144 | 2.6 ms | 0–1% | 5% |
| Canvas, scrolling | Scroll, native loops | 144 | 4.2 ms | 0% | 1–4% |
| Styles, scrolling | Scroll | 144 | 2.3 ms | 2% | 3% |
| Tailwind | `animate-*` utilities | 144 | 1.7 ms | 0% | 3–8% |
| Text, scrolling | Scroll | 144 | 1.9 ms | 0% | 4% |
| Text View, scrolling | Scroll | 141 | 1.8 ms | 2% | 7% |
| Images, scrolling | Scroll, GIF and WebP frames | 143 | 2.9 ms | 2% | 8% |
| Components, scrolling | Scroll | 144 | 1.4 ms | 0% | 3% |
| Overlays, scrolling | Scroll (a 900 × 500 window) | 144 | 1.7 ms | 0% | 2% |
| Menus, scrolling | Scroll (a 900 × 500 window) | 144 | 1.9 ms | 0% | 2% |
| Controls | Transitions | 144 | 0.9 ms | 0% | 1–4% |
| Web and video | Video frames, the page | 135–142 | 1.0 ms | 0% | 7–8% |

</div>

### Memory

At rest, 8 s after the window was sized to 480 × 640 points: release builds on the machine of the investigation below
(Intel i7-13700KF, NVIDIA RTX 3060 Ti, GTK 4.24.1, Wayland at 1.6×), the three apps one after another in one batch,
in **MiB**. *Private dirty* is what the process wrote and alone holds, the measure closest to macOS's footprint and
Windows' private working set; *USS* adds its private clean pages, mostly the executable's own code (about 16 MiB for
the Rust app, 20 MiB for the TSX app with QuickJS); *PSS* adds its share of the shared libraries' pages; *RSS* counts
them whole, mostly GTK's and the GPU driver's, which every GTK app maps:

<div class="data-table">

| App | Renderer | Private dirty | USS | PSS | RSS | Over the GTK window |
|---|---|---|---|---|---|---|
| GTK 4 window with one label, for reference | GL (`ngl`) | 36.7 | 37.0 | 48.8 | 129.4 | |
| Rust app (`nsh init --template rust`) | GL | 41.6 | 57.4 | 69.2 | 150.3 | +4.9 |
| TSX app (`nsh init --template ts`) | GL | 45.4 | 65.9 | 78.6 | 162.9 | +8.7 |
| GTK 4 window with one label | Cairo (`GSK_RENDERER=cairo`) | 15.2 | 15.3 | 24.7 | 81.8 | |
| Rust app | Cairo | 19.1 | 34.4 | 43.9 | 101.5 | +3.9 |
| TSX app | Cairo | 24.3 | 44.2 | 54.5 | 115.4 | +9.1 |

</div>

*Over the GTK window* compares private dirty memory: what NSH adds to a bare GTK window, its engine, layout, renderer
and modules, and for TSX QuickJS with the app's code. The rest of each figure is GTK's and the driver's. With GL, one of
the two launches of the GTK window and of the Rust app held about 60 MiB more (99.4 and 98.6 MiB private dirty); the bare
GTK window does it too, so it is the driver's, and the table gives the other launch. The samples are in
[the record](https://github.com/longbridge/nsh/blob/main/docs/benchmarks/linux-memory-baseline-2026-11-05.json).

#### Linux startup memory investigation (2026-11-05)

A separate run on revision `e4cc287dd`: Intel i7-13700KF, 31 GiB RAM, NVIDIA RTX 3060 Ti GDDR6X
(driver 615.78.08), GTK 4.24.1, Hyprland/Wayland at 1.6×. These are **MiB** (1,048,576 bytes).
Each row spans two fresh processes, sampled 8 s after the window was floated and resized to 480 × 640 points.
The record also contains the 3 s samples. Filesystem and driver caches stayed in place between launches.
The release runner uses the workspace's fat LTO and one codegen unit; the CLI/build processes are excluded.
Minimal TSX mounts one `Text`; the TSX template is `nsh init --template ts`; gallery starts on its phone-layout
index with a dedicated app id and fresh storage. All three use bytecode bundles built with `--release`.

| App / renderer | RSS (MiB) | PSS (MiB) | USS (MiB) |
|---|---|---|---|
| GTK label / GL | 129.2–129.4 | 48.8–49.1 | 37.0–37.2 |
| GTK label / Cairo | 81.5–81.5 | 24.7–24.7 | 15.3–15.3 |
| Minimal TSX / GL | 161.8–162.1 | 78.2–78.5 | 65.5–65.8 |
| Minimal TSX / Cairo | 114.2–114.9 | 54.1–54.6 | 43.7–44.2 |
| TSX template / GL | 164.4–164.5 | 80.4–80.5 | 67.6–67.7 |
| TSX template / Cairo | 115.6–115.9 | 54.9–55.4 | 44.4–44.9 |
| Gallery index / GL | 256.5–257.4 | 162.9–163.9 | 147.3–148.3 |
| Gallery index / Cairo | 207.4–207.8 | 141.6–141.9 | 128.7–129.0 |

RSS counts resident pages; PSS apportions pages shared with other processes; USS sums `Private_Clean` and
`Private_Dirty`. These are separate measures: macOS footprint and Windows private working set have their own
accounting rules. The numbers here cover the runner process; GPU-only allocations, the compositor and WebKit child
processes are separate. A resident snapshot also differs from a startup peak.

#### Smaller runtime configurations

The js-only runner is built with `--no-default-features --features js`. It retains the basic UI and QuickJS,
with optional shader, editor, highlighting, math, plot, rich-editor, compression, crypto and WebView features
selected by the full runner replaced by their off-feature behavior. Use it for apps whose imports and behavior fit
that feature set. The complete gallery exercises those optional features and uses the full runner.

| Configuration | RSS (MiB) | PSS (MiB) | USS (MiB) |
|---|---|---|---|
| Minimal TSX, js-only / GL | 145.7–211.4 | 65.4–124.2 | 53.5–110.8 |
| Minimal TSX, js-only / Cairo | 96.9–97.2 | 40.1–40.1 | 30.6–30.6 |
| TSX template, js-only / Cairo | 97.6–97.6 | 40.2–40.3 | 30.6–30.8 |
| Minimal TSX, js-only / Cairo + GDK_DISABLE | 96.8–97.3 | 39.4–39.8 | 30.2–30.7 |

Cairo reduces the minimal app's RSS from about 162 to 114 MiB with the full runner. The js-only Cairo runner
measures about 97 MiB RSS and 31 MiB USS. These configurations remain above **50 MB RSS** (50,000,000 bytes,
47.7 MiB); reporting their USS separately preserves that target's meaning. Cairo's memory result is a static-screen
measurement; use the animated and scrolling scenarios above to evaluate its CPU/frame-time tradeoff.
`GDK_DISABLE=gl,vulkan,dmabuf` adds essentially no saving on this host for the js-only Cairo app. GTK describes
these switches as debugging controls ([GTK environment variables](https://docs.gtk.org/gtk4/running.html)).

Launch variation matters. The full minimal app with an unset `GSK_RENDERER` measured 164–229 MiB RSS; the
js-only app with explicit GL measured 146–211 MiB. Both endpoints were still present at 8 s in different launches.
The table keeps those ranges in the raw record rather than treating the lowest launch as a guaranteed baseline.
With a 1200 × 800 window, the full gallery's desktop layout opens its initial Text demo and measured
307–337 MiB RSS, 189–219 MiB USS. Window size and the mounted page belong in every comparison.

#### What the experiments establish

- Renderer choice and runtime features reduce the measured starting cost. Linked binary size alone does not
  establish resident memory savings: compare the process measurements above.
- Gallery bundles include about 1.3 MiB of bytecode and a 4 MiB source map. A split build produced a 77 KiB entry
  and 53 chunks, but the Linux release runner failed to resolve the shared `ui.js` module. Every split reading is
  excluded: a failed application is not a valid low-memory result. A working native split flow must supply static
  chunks and load dynamic chunks, then pass navigation tests before it can establish a memory improvement.
- The engine reads an adjacent `bundle.js.map` at startup (`Bundle::read_trusted`). On-demand symbolication is an
  optimization candidate. The exploratory no-map runs changed restored gallery state or launch overrides, so they
  establish no controlled saving and are excluded from these tables.
- Image decode costs belong to the framework/app pipeline too. Compare source sizes, target pixel dimensions,
  cache entries and their CPU/GPU copies when testing image-heavy pages; the image budget is a ceiling, not a
  preallocation. The desktop default is RAM / 16, capped at 256 MiB, with entries leased by visible views retained.

#### Reproduce

Run on an interactive Linux desktop. Keep scratch files under the checkout's `target/` and test temporary
files outside the checkout. Capture the GPU/driver, GTK version, window size, scale, appearance, app id and page
alongside the measurements. `--size` below uses Hyprland's Lua dispatchers; on another compositor, size the window
there and omit that option. Give gallery a fresh dedicated app id in the benchmark copy of `app.json` so its saved
page remains separate from everyday use.

```sh
mkdir -p target/agents/memory "$HOME/.cache/nsh-test-tmp"
export TMPDIR="$HOME/.cache/nsh-test-tmp"
cargo build --release -p nsh-cli -p nsh-linux-app
cp target/release/nsh-linux-app target/agents/memory/runner-full

target/release/nsh init target/agents/memory/hello --template ts
target/release/nsh build target/agents/memory/hello --release --out target/agents/memory/hello-bundle
target/release/nsh build examples/gallery --release --out target/agents/memory/gallery-bundle
python3 examples/gallery/tools/memory.py --bundle target/agents/memory/hello-bundle --out target/agents/memory/hello.json --size 480x640 -- target/agents/memory/runner-full
python3 examples/gallery/tools/memory.py --bundle target/agents/memory/gallery-bundle --out target/agents/memory/gallery.json --size 480x640 -- target/agents/memory/runner-full

cargo build --release -p nsh-linux-app --no-default-features --features js
cp target/release/nsh-linux-app target/agents/memory/runner-lean
python3 examples/gallery/tools/memory.py --bundle target/agents/memory/hello-bundle --out target/agents/memory/hello-lean.json --size 480x640 -- target/agents/memory/runner-lean

cc -O2 examples/gallery/tools/memory-gtk.c -o target/agents/memory/gtk $(pkg-config --cflags --libs gtk4)
python3 examples/gallery/tools/memory.py --out target/agents/memory/gtk.json --size 480x640 -- target/agents/memory/gtk
```

The script defaults to three processes per renderer, at 3 and 10 s; this investigation used `--repeats 2
--seconds 3,8`. It writes totals, per-mapping residency and window metadata, and rejects early exits and logged
JS startup errors. [The recorded readings](https://github.com/longbridge/nsh/blob/main/docs/benchmarks/linux-memory-2026-11-05.json) retain the
individual samples, selected file mappings and excluded experiments.


### App size

A hello world app made by `nsh init` with each template, and two apps people use, as `nsh package --target linux`
builds them for x86_64. The runner is the app's one executable; the archive is the `.tar.gz` it ships as. The hello
worlds are built with link-time optimization and stripped (`CARGO_PROFILE_RELEASE_LTO=fat`,
`CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1`, `CARGO_PROFILE_RELEASE_STRIP=true`), measured on 2026-12-07 at main `968b7abd7`:

<div class="data-table">

| App | Written in | Runner | Archive |
|---|---|---|---|
| Hello world (`--template rust`) | Rust | 24.3 MB | 11.1 MB |
| Hello world (`--template ts`) | TSX, on QuickJS | 23.1 MB | 10.8 MB |
| Hello world (`--template mixed`) | TSX and a Rust crate | 43.6 MB | 19.7 MB |
| [sysmon](https://github.com/huacnlee/sysmon) 0.1.3 | Rust | 20.9 MB stripped | 9.7 MB |
| [Omasend](https://github.com/huacnlee/omasend) 0.2.0 | Rust | 22.3 MB | 9.8 MB |

</div>

The TSX runners hold the QuickJS runtime, the native modules and the renderer; an app's own code is its bundle beside
the runner, under 1 KB for a hello world.

What makes these numbers:

- **The renderer**: under NVIDIA's driver NSH draws with GSK's GL renderer, whose frames cost a fraction of the Vulkan
  renderer's there (the Animations demo: ~1 ms of drawing per frame instead of ~9.5 ms). `GSK_RENDERER` still chooses.
- **Canvas rasters**: each canvas is rasterized once into 256 px tiles kept on the GPU. An animated value redraws only
  the area the operations reading it cover, over the kept pixels of the drawing's static part; a canvas out of sight
  waits until it scrolls into view.
- **Paths set aside once**: `fillRect` and `fillText` after a long path leave it in place until it is used again (a
  400-point line then 240 bars: 0.63 ms).

## macOS (AppKit)

Measured with NSH 0.8.1 (the released `nsh` and its prebuilt runtime, the `v0.8.1` gallery) on a Mac mini (Apple M6,
12 cores, 32 GB) whose screen was locked, so the display ran at about 52 Hz. The gallery runs in a 1200 × 800 window,
every reading taken automatically by `examples/gallery/tools/perf.py` (`nsh test --target macos --fps`, one line a
second; CPU is the whole process, in percent of one core, GPU its share of the GPU). The phases are the main thread's
per frame: *tick* (the display link's native animations) and *canvas* (replaying drawings). The earlier numbers in
this section came from a MacBook Pro (Apple M3) on its 120 Hz ProMotion display with an older gallery; at 52 Hz the
FPS columns show the locked display's rate, not what NSH can draw.

### Animated demos

<div class="data-table">

| Demo | FPS | Frame p95 | CPU | GPU |
|---|---|---|---|---|
| Stocks: 22 live sparklines, an intraday chart, order book, tape | 36–38 | 15.0–15.7 ms | 57–60% | 0% |
| Canvas: a gauge, a clock, a dot matrix | 51 | 12.2 ms | 6% | 0% |
| Animations: three native loops, springs, sequences | 51 | 0.7–1.3 ms | 6–7% | 0% |

</div>

Stocks is slower than before. On the MacBook Pro it drew all 120 frames a second at a p95 of 2.7–3.7 ms and 33–36%
CPU; here it draws 36–38 of the display's 52, its main thread spends 8.0–8.7 ms a frame in ticks (2.5 ms of them
replaying the canvases) and the GPU column reads 0%. The gallery's first page, which shows the same kind of live data,
reads the same (31–33 frames a second, a p95 of 14.9–15.8 ms, 53–54% CPU).

Read again on the MacBook Pro (Apple M3, its 120 Hz display awake and unlocked, released 0.8.1 and the `v0.8.1`
gallery), Stocks draws 116–119 of 120 frames a second at a p95 of 6.7–6.8 ms, 2% of the frames over one refresh, and
67–71% CPU, the main thread spending 2.9 ms a frame in ticks; Canvas draws 111–119 at 3.8–5.0 ms and 12–17%,
Animations 119 at 1.0–2.8 ms and 14–18%. The 36–38 frames on the Mac mini most likely came from its locked screen. The same machine ran released 0.8.0
(whose gallery has the same Stocks page) in turns with 0.8.1: in the quieter rounds 0.8.0 read 6.8–6.9 ms at 67–73% and
0.8.1 9.0 ms at 73%, against 6.7–6.8 ms for 0.8.1's first run above, and in the busier rounds both read 8.3–36 ms. The
machine was busy with other work while it measured (a load of 10–16 on 8 cores, more than 100 in the last rounds), so
these differences are within its noise and no clear regression of 0.8.1 shows; the numbers are upper bounds. Why Stocks
takes about twice the time and CPU of the earlier MacBook Pro numbers has to be read on an idle machine.

### Every page

Every page of the `v0.8.1` gallery, as it opens and while the test scrolls it, in the same 1200 × 800 window. As on
Linux, *FPS* is the rate while something moves (one frame per median gap between drawn frames); at this display's 52,
every frame of a scroll comes one refresh after the last. *Over one refresh* is the share of frames that took longer
than 8.3 ms. A page with nothing moving draws no frame and uses 1–2% CPU; its row is left out. Three pages were not
measured: the test cannot tell the Command page's link from a control on it with the same name (`label:Command`
matches two views), and it stopped on the Keyboard page, so Keyboard and Standard APIs have no readings. The DataTable
page drew no frame the test could read while it scrolled (404 s at 25–41% CPU), so it has no row either.

<div class="data-table">

| Page | Frames come from | FPS | Frame p95 | Over one refresh | CPU |
|---|---|---|---|---|---|
| Home | Moves at rest | 31 | 14.9 ms | 0% | 53% |
| Home, scrolling | Scroll | 33 | 14.9 ms | 0% | 54% |
| Text, scrolling | Scroll | 52 | 0.8 ms | 0% | 4% |
| Image, scrolling | Scroll | 53 | 0.4 ms | 0% | 5% |
| Scroll, scrolling | Scroll | 52 | 0.7 ms | 1% | 6% |
| List, scrolling | Scroll | 52 | 5.4 ms | 1% | 7% |
| Canvas | Moves at rest | 51 | 12.2 ms | 0% | 6% |
| Canvas, scrolling | Scroll | 52 | 0.8 ms | 0% | 6% |
| Shader | Moves at rest | 52 | 0.6 ms | 0% | 12% |
| Shader, scrolling | Scroll | 52 | 0.8 ms | 0% | 13% |
| WebView, scrolling | Scroll | 52 | 0.6 ms | 1% | 4% |
| Video, scrolling | Scroll | 52 | 0.3 ms | 0% | 5% |
| Accordion, scrolling | Scroll | 53 | 0.2 ms | 0% | 4% |
| Avatar, scrolling | Scroll | 53 | 0.2 ms | 0% | 4% |
| Button, scrolling | Scroll | 53 | 0.3 ms | 0% | 4% |
| Carousel | Moves at rest | 52 | 0.3 ms | 1% | 2% |
| Carousel, scrolling | Scroll | 54 | 0.3 ms | 0% | 3% |
| Checkbox, scrolling | Scroll | 53 | 0.2 ms | 1% | 4% |
| Collapsible, scrolling | Scroll | 53 | 0.2 ms | 0% | 3% |
| ColorPicker, scrolling | Scroll | 52 | 2.5 ms | 1% | 4% |
| Combobox, scrolling | Scroll | 52 | 2.4 ms | 1% | 4% |
| DatePicker, scrolling | Scroll | 52 | 2.0 ms | 2% | 5% |
| DiffView, scrolling | Scroll | 52 | 0.2 ms | 0% | 5% |
| Dock, scrolling | Scroll | 52 | 0.3 ms | 1% | 5% |
| Editor, scrolling | Scroll | 52 | 0.3 ms | 1% | 5% |
| EmojiPicker, scrolling | Scroll | 53 | 0.6 ms | 0% | 4% |
| HoverCard, scrolling | Scroll | 52 | 0.2 ms | 0% | 4% |
| Input, scrolling | Scroll | 51 | 3.1 ms | 0% | 7% |
| Link, scrolling | Scroll | 52 | 0.4 ms | 0% | 4% |
| Menu, scrolling | Scroll | 52 | 0.2 ms | 0% | 4% |
| NavStack, scrolling | Scroll | 52 | 0.2 ms | 0% | 4% |
| NumberInput, scrolling | Scroll | 52 | 3.2 ms | 0% | 5% |
| OtpInput, scrolling | Scroll | 52 | 0.3 ms | 0% | 4% |
| Pagination, scrolling | Scroll | 52 | 0.2 ms | 0% | 4% |
| Plot | Moves at rest | 52 | 0.2 ms | 0% | 4% |
| Plot, scrolling | Scroll | 52 | 0.5 ms | 0% | 6% |
| Popover, scrolling | Scroll | 52 | 0.2 ms | 0% | 4% |
| Progress | Moves at rest | 52 | 0.2 ms | 0% | 3% |
| Progress, scrolling | Scroll | 52 | 0.4 ms | 0% | 4% |
| Radio, scrolling | Scroll | 53 | 0.2 ms | 0% | 4% |
| Resizable, scrolling | Scroll | 53 | 0.2 ms | 0% | 4% |
| RichEditor, scrolling | Scroll | 52 | 0.2 ms | 0% | 3% |
| Select, scrolling | Scroll | 52 | 0.2 ms | 1% | 4% |
| Sheet, scrolling | Scroll | 52 | 0.2 ms | 0% | 3% |
| Slider, scrolling | Scroll | 52 | 0.2 ms | 0% | 4% |
| SplitView, scrolling | Scroll | 52 | 0.2 ms | 0% | 3% |
| Switch, scrolling | Scroll | 52 | 0.3 ms | 0% | 4% |
| Tabs, scrolling | Scroll | 52 | 0.2 ms | 0% | 4% |
| Terminal, scrolling | Scroll | 52 | 0.3 ms | 0% | 4% |
| TextView, scrolling | Scroll | 52 | 0.3 ms | 0% | 4% |
| Toast, scrolling | Scroll | 52 | 0.3 ms | 0% | 4% |
| Toggle, scrolling | Scroll | 52 | 0.4 ms | 0% | 5% |
| Toolbar, scrolling | Scroll | 52 | 1.4 ms | 0% | 4% |
| Tooltip, scrolling | Scroll | 52 | 0.3 ms | 0% | 4% |
| Tree, scrolling | Scroll | 52 | 0.4 ms | 0% | 5% |
| Stocks | Moves at rest | 38 | 15.0 ms | 0% | 57% |
| Stocks, scrolling | Scroll | 37 | 15.7 ms | 0% | 60% |
| AI Chat, scrolling | Scroll | 52 | 12.0 ms | 0% | 5% |
| Photos, scrolling | Scroll | 52 | 3.8 ms | 0% | 5% |
| Block editor, scrolling | Scroll | 52 | 0.3 ms | 0% | 5% |
| Styles | Moves at rest | 52 | 0.3 ms | 0% | 3% |
| Styles, scrolling | Scroll | 52 | 1.0 ms | 0% | 6% |
| Tailwind | Moves at rest | 52 | 0.3 ms | 0% | 4% |
| Tailwind, scrolling | Scroll | 52 | 0.5 ms | 0% | 5% |
| Patterns, scrolling | Scroll | 53 | 0.3 ms | 0% | 4% |
| Animations | Moves at rest | 51 | 0.7 ms | 0% | 6% |
| Animations, scrolling | Scroll | 52 | 1.3 ms | 0% | 7% |
| Gestures | Moves at rest | 52 | 0.2 ms | 0% | 2% |
| Gestures, scrolling | Scroll | 52 | 0.3 ms | 0% | 4% |
| Physics, scrolling | Scroll | 52 | 0.2 ms | 0% | 4% |
| Collapsing header, scrolling | Scroll | 52 | 0.2 ms | 0% | 4% |
| System | Moves at rest | 52 | 0.2 ms | 0% | 4% |
| System, scrolling | Scroll | 52 | 0.3 ms | 0% | 4% |
| Storage, scrolling | Scroll | 52 | 0.9 ms | 1% | 4% |
| Updater, scrolling | Scroll | 52 | 0.2 ms | 0% | 3% |
| Notifications, scrolling | Scroll | 52 | 0.2 ms | 0% | 4% |
| Sound, scrolling | Scroll | 52 | 0.2 ms | 0% | 4% |
| URL scheme, scrolling | Scroll | 52 | 0.2 ms | 0% | 4% |
| Windows, scrolling | Scroll | 52 | 0.2 ms | 0% | 3% |
| Tray, scrolling | Scroll | 52 | 0.1 ms | 0% | 3% |
| Global shortcut, scrolling | Scroll | 52 | 0.1 ms | 0% | 3% |

</div>

### Memory

At rest, 3 s after start, release runtime. *Footprint* is the memory macOS charges the process (what Activity Monitor
shows); *resident* adds the pages of the system's shared libraries. The TSX counter and the AppKit window were
measured again with 0.8.1 on the Mac mini, the Rust app on 2026-12-07 (0.8.1 from crates.io, `cargo build --release`,
the footprint read by `top`):

<div class="data-table">

| App | Window | Footprint | Resident (RSS) |
|---|---|---|---|
| Rust app (`nsh init --template rust`) | 480 × 640 | ~22 MB | ~100 MB |
| TSX counter (`examples/counter`) | its own | ~26.5 MB | ~108 MB |
| AppKit window with one label, for reference | 480 × 640 | ~18.8 MB | ~80 MB |

</div>

The tour ran as two processes (the second picks up after the Command page). The first holds 155–270 MB on the first
page and 190–370 MB from Text to Combobox; the second 200–285 MB from DataTable to Tree, 345–400 MB on Stocks and
285–365 MB on the pages after it, with what it caches on purpose (decoded
images, bounded at 128 MB; documents) and the frameworks it loads on first use (WebKit for web views).

### App size

The hello world apps made by `nsh init` with each template, as `nsh package --target macos` builds them for Apple
silicon (arm64), with link-time optimization and stripped as on Linux, and the two apps above as they ship for Apple
silicon. The executable is the runner inside the `.app`; the zip is the `.app` compressed (`ditto -c -k`). The templates
were measured with the nightly of 2026-12-05 (`2e42bb9`), which has the size work 0.8.1 lacks part of (#3856, #3857,
#4193). The Rust template is measured with the `Cargo.toml` #4846 generates: it names only the `svg` feature of
`nsh-platform-macos`, and the packaged runner adds only the features the app's code uses. Before #4846 the template
turned on every feature (editor, rich editor, plot, terminal, math, highlighting, shader, ...) and its executable was
19.0 MB (9.1 MB zipped), larger than the TSX template's. The mixed template is measured with #4848 on main of
2026-12-07 (`4e7cd3f`): its runner keeps only the `nsh/base` components the bundle imports, as a TSX app's does.

<div class="data-table">

| App | Written in | Executable | Zipped `.app` |
|---|---|---|---|
| Hello world (`--template rust`) | Rust | 13.8 MB | 6.6 MB |
| Hello world (`--template ts`) | TSX, on QuickJS | 17.6 MB | 8.6 MB |
| Hello world (`--template mixed`) | TSX and a Rust crate | 18.2 MB | 8.8 MB |
| [sysmon](https://github.com/huacnlee/sysmon) 0.1.3 | Rust | 21.6 MB | 8.4 MB (its release's `.tar.gz`) |
| [Omasend](https://github.com/huacnlee/omasend) 0.2.0 | Rust | 18.4 MB | 9.7 MB (its release's `.tar.gz`) |

</div>

What makes these numbers:

- **Frames only for changes**: the display link ticks while a native animation runs and stops with it; an animation
  stops with its page (its view's deletion ends its keyframes, a loop stops in its component's `cleanup`).
- **Canvases drawn where they cost least**: a canvas that paints often (an animation, live data) draws on Core
  Animation's threads (`drawsAsynchronously`), which keeps the main thread free; one redrawn now and then draws at
  once, without the graphics memory asynchronous drawing holds. An animated value redraws only the area the
  operations reading it cover.
- **Static canvas parts kept**: once a drawing stays unchanged, a long part before its first animated operation is
  kept as a layer; each frame draws that layer and replays only the animated rest, at once on the main thread (the
  Canvas page's gauge, clock and dot matrix: no GPU work and half the memory).
- **Content drawn when it changes**: texts and canvases draw into layers of their own, again when their content or
  size changes, not when they move or scroll.

## Windows (Win32, Direct2D)

Measured on a Windows 11 desktop (Intel Core i7-13700KF, 32 GB, NVIDIA GeForce RTX 3060 Ti) on a 4K 144 Hz display at
150%, release builds, the gallery in a 1200 × 800 window (1800 × 1200 pixels), every reading taken automatically by
`examples/gallery/tools/perf.py` (`nsh test --target windows --fps`, one line a second; CPU is the whole process, in
percent of one core). The phases are the main thread's per frame: *paint* (Direct2D drawing the window) and, within
it, *canvas* (recording and replaying drawings).

### Animated demos

<div class="data-table">

| Demo | FPS | Frame p95 | Paint / canvas per frame | CPU |
|---|---|---|---|---|
| Stocks: 22 live sparklines, an intraday chart, order book, tape | 144 | 3.7–4.3 ms | 1.4 / 0.13 ms | 36–43% |
| Canvas: a gauge, a clock, a dot matrix | 144 | 1.0–2.0 ms | 0.8–1.4 / 0.05 ms | 21–35% |
| Animations: three native loops, springs, sequences | 144 | 1.0–3.6 ms | 0.9–1.9 ms | 20–41% |

</div>

Stocks commits 16–17 times a second, each in up to 2.1 ms of JS and 1.7 ms of the core on the engine thread (p95).

> [!NOTE]
> Pages whose animations move views across large areas take more CPU here than on Linux and macOS (Animations 20–41%
> against 5–13%, Gestures 36% against 1–5%). A Windows frame draws again, with Direct2D on the main thread, every view
> over the areas that changed: a ring that grows redraws the card under it on every frame. On macOS Core Animation
> moves, scales and fades the layers it keeps on the GPU without drawing them again, and on Linux GSK keeps the
> render nodes of what did not change. The numbers also count 144 frames a second at 1800 × 1200 pixels.

### Every page

Every page of the gallery, as it opens and while the test scrolls it, in the same 1200 × 800 window. As on Linux and
macOS, *FPS* is the rate while something moves (one frame per median gap between drawn frames); at the display's 144,
every frame of an animation or a scroll comes one refresh after the last. *Over one refresh* is the share of frames
that took longer than a refresh (6.9 ms). A page at rest draws no frame and uses 0–2% CPU. Images' GIF and WebP play
at their own frame rates (about 40 FPS here). Physics, Overlays, Menus and Storage are measured in a 900 × 500 window,
where they have room to scroll.

<div class="data-table">

| Page | Frames come from | FPS | Frame p95 | Over one refresh | CPU |
|---|---|---|---|---|---|
| Stocks | Live data, native loops | 144 | 3.9 ms | 0% | 36% |
| Stocks, scrolling | Live data, scroll | 144 | 4.3 ms | 0% | 43% |
| Photos, scrolling | Scroll | 143 | 2.1 ms | 0% | 9% |
| Lists, scrolling | Scroll | 144 | 2.0 ms | 1% | 19% |
| Scrolling, scrolling | Scroll | 143 | 2.1 ms | 0% | 7% |
| Navigation, scrolling | Scroll | 144 | 0.8 ms | 0% | 9% |
| Form, scrolling | Scroll | 144 | 0.8 ms | 0% | 12% |
| Resizable, scrolling | Scroll | 143 | 0.4 ms | 0% | 4% |
| Dock, scrolling | Scroll | 144 | 0.5 ms | 1% | 5% |
| Gestures | Springs, a pulsing ring | 144 | 1.8 ms | 0% | 36% |
| Physics, scrolling | Scroll (a 900 × 500 window) | 144 | 0.8 ms | 0% | 4% |
| Animations | Native loops | 144 | 1.0 ms | 0% | 28% |
| Canvas, scrolling | Scroll, native loops | 144 | 2.0 ms | 0% | 35% |
| Styles, scrolling | Scroll, a swaying transform | 144 | 2.1 ms | 0% | 39% |
| Tailwind | `animate-*` utilities | 144 | 0.6 ms | 0% | 19% |
| Text, scrolling | Scroll | 144 | 1.6 ms | 0% | 8% |
| Text View, scrolling | Scroll | 144 | 1.1 ms | 0% | 10% |
| Images, scrolling | Scroll, GIF and WebP frames | 143 | 4.8 ms | 2% | 23% |
| Components, scrolling | Scroll | 144 | 1.0 ms | 1% | 11% |
| Overlays, scrolling | Scroll (a 900 × 500 window) | 144 | 0.6 ms | 0% | 1% |
| Menus, scrolling | Scroll (a 900 × 500 window) | 144 | 0.6 ms | 0% | 2% |
| Controls | Transitions | 117–144 | 1.5 ms | 0% | 22% |
| Web and video, scrolling | Scroll | 144 | 1.6 ms | 0% | 15% |
| System | `requestAnimationFrame`, timers | 144 | < 0.1 ms | 0% | 1% |
| Storage, scrolling | Scroll (a 900 × 500 window) | 144 | 0.5 ms | 0% | 1% |

</div>

### Memory

At rest, 3 s after start (release runners, a 1200 × 800 window). *Private working set* is the memory the process
alone uses (Task Manager's Memory column); *private bytes* what it has committed; *working set* adds the pages of the
system's libraries it shares with other processes (Direct3D, Direct2D, DirectWrite, the GPU driver):

<div class="data-table">

| App | Private working set | Private bytes | Working set |
|---|---|---|---|
| Rust app (`nsh init --template rust`) | ~14 MB | ~60 MB | ~53–71 MB |
| TSX counter (`examples/counter`) | ~15 MB | ~61 MB | ~56–71 MB |

</div>

Through the gallery's tour the working set is ~108–115 MB on Stocks, ~230 MB from the Canvas page, ~320–340 MB from the
Text View page and ~390–405 MB once Web and video has opened WebView2 (whose pages run in WebView2's own processes),
with what it caches on purpose (decoded images, bounded at 128 MB; the Text View page's documents).

### App size

The hello world apps made by `nsh init` with each template, as `nsh package --target windows` builds them for x86_64
(the Rust runners with link-time optimization and stripped, as on Linux). The executable is the app's `<Name>.exe`;
the zip is the `.zip` written beside its directory:

<div class="data-table">

| App | Written in | Executable | Zip |
|---|---|---|---|
| Hello world (`--template rust`) | Rust | 27.4 MB | 11.7 MB |
| Hello world (`--template ts`) | TSX, on QuickJS | 25.3 MB | 10.9 MB |
| Hello world (`--template mixed`) | TSX and a Rust crate | 26.3 MB | 11.5 MB |

</div>

What makes these numbers:

- **Frames only for changes, drawn only where they changed**: the compositor-paced ticker runs while a native
  animation, a transition or a frame callback runs. A frame draws the areas of the views that changed (where they
  were and where they are), over the pixels the window keeps, and presents only those to the compositor (Stocks:
  ~34 views a frame).
- **Canvases record their animated part**: a drawing is recorded as Direct2D command lists, vector and sharp at any
  scale. When an animated value changes, only the operations from the first one that reads an animated value on are
  recorded again; what comes before is kept (Stocks: ~26 ms of recording a second for 22 pulsing sparklines and the
  chart).
- **Only what shows is drawn**: the children of a scroll view or a clipping view that lie out of sight are left out of
  the frame, and views with no content of their own draw no more than their background and border.

## iOS (UIKit)

Measured with NSH 0.8.1 (the released `nsh`, its prebuilt iOS runtime `nsh-ios-macos-arm64` and the `v0.8.1` gallery)
in the iOS simulator (an iPhone 18 Pro, iOS 27.0, on the MacBook Pro above), with the same tour (`perf.py --target ios`:
`nsh test --target ios --fps`, a finger's touches as UIKit gets them), in parts that each open the gallery anew. The
`v0.8.1` `perf.py` asks for a window size, which `--target ios` refuses, so the runs left it out. The simulator presents
at 60 Hz; on an iPhone with a ProMotion screen NSH's display links run at the screen's 120 Hz (apps that `nsh package`
builds and the development host ask for it with `CADisableMinimumFrameDurationOnPhone`). The phases are *tick* (native
animations), *drain* (applying the engine's batches) and *scroll* (what follows a scroll view: lists, sticky cells,
bound values). The Mac was busy with other work while it measured (other simulators and builds, a load of 30 to more
than 250 on its 8 cores), so the CPU and frame times are upper bounds.

<div class="data-table">

| Page | Frames come from | FPS | Frame p95 | Over one refresh | CPU |
|---|---|---|---|---|---|
| Home, scrolling | Scroll | 60 | 0.1 ms | 0% | 8% |
| Text, scrolling | Scroll | 60 | 0.1 ms | 0% | 5% |
| Image, scrolling | Scroll | 60 | 0.2 ms | 0% | 8% |
| Scroll, scrolling | Scroll | 60 | 0.1 ms | 1% | 6% |
| List, scrolling | Scroll | 60 | 1.2 ms | 0% | 10% |
| Canvas | Moves at rest | 60 | 0.3 ms | 0% | 11% |
| Canvas, scrolling | Scroll | 60 | 0.3 ms | 0% | 14% |
| Shader | Moves at rest | 60 | 0.2 ms | 0% | 13% |
| Shader, scrolling | Scroll | 60 | 0.2 ms | 0% | 8% |
| WebView, scrolling | Scroll | 60 | 0.2 ms | 1% | 8% |
| Video, scrolling | Scroll | 60 | 0.1 ms | 1% | 8% |
| Accordion, scrolling | Scroll | 60 | 0.2 ms | 0% | 8% |
| Avatar, scrolling | Scroll | 60 | 0.3 ms | 0% | 9% |
| Button, scrolling | Scroll | 60 | 0.3 ms | 0% | 8% |
| Carousel | Moves at rest | 60 | 0.4 ms | 1% | 3% |
| Carousel, scrolling | Scroll | 60 | 0.3 ms | 0% | 8% |
| Checkbox, scrolling | Scroll | 60 | 0.4 ms | 0% | 9% |
| Collapsible, scrolling | Scroll | 60 | 0.1 ms | 0% | 9% |
| Combobox, scrolling | Scroll | 60 | 0.4 ms | 1% | 11% |
| DataTable | Moves at rest | 30 | 0.2 ms | 0% | 20% |
| DataTable, scrolling | Scroll | 30 | 0.2 ms | 0% | 20% |
| DatePicker, scrolling | Scroll | 60 | 0.2 ms | 0% | 6% |
| DiffView, scrolling | Scroll | 60 | 0.1 ms | 1% | 8% |
| Dock, scrolling | Scroll | 60 | 0.1 ms | 0% | 8% |
| Editor, scrolling | Scroll | 60 | 0.2 ms | 1% | 12% |
| EmojiPicker, scrolling | Scroll | 60 | 0.1 ms | 0% | 10% |
| HoverCard, scrolling | Scroll | 60 | 0.2 ms | 0% | 10% |
| Input, scrolling | Scroll | 60 | 0.5 ms | 0% | 11% |
| Link, scrolling | Scroll | 60 | 0.2 ms | 0% | 10% |
| Menu, scrolling | Scroll | 60 | 0.2 ms | 0% | 10% |
| NavStack, scrolling | Scroll | 60 | 0.2 ms | 0% | 11% |
| NumberInput, scrolling | Scroll | 60 | 0.1 ms | 0% | 10% |
| OtpInput, scrolling | Scroll | 60 | 0.2 ms | 0% | 12% |
| Pagination, scrolling | Scroll | 60 | 0.3 ms | 0% | 9% |
| Plot, scrolling | Scroll | 60 | 0.7 ms | 0% | 19% |
| Popover, scrolling | Scroll | 60 | 0.2 ms | 0% | 9% |
| Progress | Moves at rest | 60 | 0.4 ms | 0% | 5% |
| Progress, scrolling | Scroll | 60 | 0.3 ms | 0% | 7% |
| Radio, scrolling | Scroll | 60 | 0.3 ms | 0% | 6% |
| RichEditor, scrolling | Scroll | 60 | 0.1 ms | 2% | 9% |
| Select, scrolling | Scroll | 60 | 0.2 ms | 0% | 7% |
| Sheet, scrolling | Scroll | 60 | 0.3 ms | 0% | 11% |
| Slider, scrolling | Scroll | 60 | 0.1 ms | 0% | 10% |
| SplitView, scrolling | Scroll | 60 | 0.2 ms | 1% | 11% |
| Switch, scrolling | Scroll | 60 | 0.2 ms | 0% | 7% |
| Tabs, scrolling | Scroll | 60 | 0.1 ms | 0% | 6% |
| Terminal, scrolling | Scroll | 60 | 0.1 ms | 1% | 7% |
| TextView, scrolling | Scroll | 60 | 0.1 ms | 0% | 6% |
| Toast, scrolling | Scroll | 60 | 0.2 ms | 0% | 9% |
| Toggle, scrolling | Scroll | 60 | 0.3 ms | 0% | 10% |
| Toolbar, scrolling | Scroll | 60 | 0.2 ms | 0% | 11% |
| Tooltip, scrolling | Scroll | 60 | 0.2 ms | 0% | 7% |
| Standard APIs, scrolling | Scroll | 60 | 0.2 ms | 0% | 10% |
| Sound, scrolling | Scroll | 60 | 0.2 ms | 0% | 10% |
| URL scheme, scrolling | Scroll | 60 | 0.1 ms | 0% | 8% |
| Windows, scrolling | Scroll | 60 | 0.1 ms | 0% | 8% |
| Tray, scrolling | Scroll | 60 | 0.1 ms | 0% | 8% |
| Global shortcut, scrolling | Scroll | 60 | 0.1 ms | 0% | 8% |
| Tree, scrolling | Scroll | 60 | 0.2 ms | 0% | 9% |
| Stocks | Moves at rest | 60 | 0.3 ms | 0% | 21% |
| Stocks, scrolling | Scroll | 60 | 0.3 ms | 0% | 22% |
| Photos, scrolling | Scroll | 60 | 0.8 ms | 2% | 5% |
| Block editor, scrolling | Scroll | 60 | 0.2 ms | 0% | 10% |
| Styles | Moves at rest | 60 | 0.2 ms | 1% | 3% |
| Styles, scrolling | Scroll | 60 | 0.5 ms | 0% | 8% |
| Tailwind, scrolling | Scroll | 60 | 0.3 ms | 0% | 9% |
| Patterns, scrolling | Scroll | 60 | 0.3 ms | 1% | 5% |
| Animations | Moves at rest | 60 | 0.6 ms | 0% | 5% |
| Animations, scrolling | Scroll | 60 | 0.6 ms | 0% | 9% |
| Gestures | Moves at rest | 60 | 0.2 ms | 0% | 2% |
| Gestures, scrolling | Scroll | 60 | 0.3 ms | 0% | 8% |
| Collapsing header, scrolling | Scroll | 60 | 1.6 ms | 0% | 10% |
| System | Moves at rest | 60 | 0.2 ms | 0% | 4% |
| System, scrolling | Scroll | 60 | 0.2 ms | 0% | 5% |
| Storage, scrolling | Scroll | 60 | 0.2 ms | 1% | 8% |
| Updater, scrolling | Scroll | 60 | 0.1 ms | 0% | 10% |

</div>

*FPS* is the rate while something moves, as above (one frame per median gap between drawn frames): at the simulator's
60, every frame comes one refresh after the last. A page with nothing moving draws no frame and uses 1–2% CPU at rest;
its row is left out. The Command page is not in the tour (`label:Command` matches two views) and the phone's index has
no Keyboard page. The tour ran in five parts, each opening the gallery anew (Tree to Notifications, Text to Input, Link to SplitView, Switch to TextView, Toast to Global shortcut); a part ended when the simulator's development host dropped its connection, and the next one went on from the page after. The local `perf.py` steps back to the index after launch and scrolls the index until a page's row shows before pressing it. The Notifications page has no scrolling reading: the host stopped taking steps while it scrolled. The process holds 90–96 MB on the gallery's home page; it grows to 229 MB over the 24 pages of
the part from Text to Input (images cached on purpose, the editors' documents). DataTable draws 30 frames a second: its frames follow its
29–30 commits a second.

On an iPhone 17 Pro (ProMotion, 120 Hz), with the development host and one demo on the screen, the animated pages
draw every refresh:

<div class="data-table">

| Page | Frames come from | FPS | Frame p95 | Over one refresh | CPU | Memory |
|---|---|---|---|---|---|---|
| Stocks | Live data, native loops | 120 | 0.2–0.3 ms | 0% | 46–70% | 41–43 MB |
| Canvas | Native loops | 120 | 0.1 ms | 0% | 25–36% | 37–38 MB |
| Animations | Native loops | 120 | 0.2 ms | 0% | 3–11% | 37 MB |

</div>

Stocks commits 20 times a second (a tick every 50 ms), each in 1.5 ms of JS and 1.4 ms of the core on the engine
thread (p95 2.2 and 2.0 ms), which is busy 4–6% of the time.

## Android (native views)

Measured on a Pixel 10 Pro (Android 17, 1080 × 2410). Its display runs at up to 120 Hz, and the system lowers the rate
to 60 Hz when little moves. The gallery is main of 2026-12-02 (a43442ad3), packaged for arm64 by
`nsh package --target android` as a release build, which the development host's `nsh test --fps` does not measure, so
`examples/gallery/tools/android_perf.py` drives the gallery over `adb` and reads what Android records itself:
`dumpsys gfxinfo` for frames, `am start -W` for the start time and `dumpsys meminfo` for memory.

### Start time, memory and size

<div class="data-table">

| Reading | Number |
|---|---|
| Cold start to the first frame (`am start -W`, 14 starts) | 99–114 ms, median 103 ms |
| Memory on the index right after a start (PSS, 3 starts) | 247–251 MB |
| Memory back on the index after every page (PSS) | 474 MB |
| APK | 22.3 MB |
| `libnsh.so` (the runtime, QuickJS and the native modules) | 45.1 MB unpacked, 20.7 MB in the APK |

</div>

Of the 247–251 MB after a start, 155–159 MB is graphics memory: the window's buffers and the GPU textures of what is
drawn. The native heap holds 51 MB, the code 23 MB and the Java heap 10 MB.

### Every page

For each page of the index, the tool opens the page and measures 1.5 s from the tap (the push and the first frames).
It then lets the page idle for 3 s, scrolls it with three quick swipes over 2 s and goes back (1.5 s). Each phase
reads three numbers from `gfxinfo`:

- *Janky*: the share of frames Android counts as late.
- *Missed vsyncs*: frames that missed their vsync.
- *p90*: the 90th percentile of the frame time, in ms.

The table shows both sweeps of the same build. A dash means the phase drew no frame: NSH draws only when something
changes.

<div class="data-table">

| Page | Open | Idle | Scroll | Back |
|---|---|---|---|---|
| Styles | 61–80% / 7–10 / 150–450 ms | — | 4–5% / 13–14 / 11–12 ms | 6% / 0 / 9–20 ms |
| Carousel | 10–15% / 6–7 / 31–32 ms | 3% / 0 / 13–14 ms | 0.3% / 0 / 10 ms | 8–11% / 0–2 / 19–34 ms |
| Toolbar | 9–10% / 4–5 / 28–31 ms | — | 0.2–0.4% / 0 / 9 ms | 2% / 0 / 9–12 ms |
| TextView | 6–9% / 3 / 22–26 ms | — | 0.3% / 0 / 8–9 ms | 6–7% / 0 / 11–14 ms |
| DiffView | 7% / 1 / 26–31 ms | — | — | 3–6% / 0 / 5–6 ms |
| Editor | 3–7% / 1–2 / 19–30 ms | — | 0% / 0 / 7–8 ms | 6–7% / 0 / 12–16 ms |
| Animations | 1–2% / 2–3 / 10 ms | 0% / 0 / 10 ms | 6–8% / 7–10 / 25–26 ms | 2–6% / 0 / 15–17 ms |
| Shader | 0.6–2% / 0–2 / 14–16 ms | 1% / 0 / 15 ms | 2–3% / 1–2 / 15–16 ms | 7% / 0–1 / 17–20 ms |
| Stocks | 0.5–1% / 0 / 11 ms | 0.5–1% / 0–2 / 13 ms | 0.2% / 0 / 11 ms | 5% / 1 / 13 ms |
| Canvas | 0.5–2% / 0–2 / 13 ms | 0% / 0 / 9 ms | 0–0.2% / 0–1 / 11 ms | 0–4% / 0 / 11 ms |
| DataTable | 2–5% / 1–2 / 14–16 ms | 1–10% / 0 / 13–15 ms | 0.3–0.8% / 0 / 10–12 ms | 5% / 0 / 10–15 ms |
| Photos | 2–3% / 0–1 / 14–22 ms | — | 0–0.3% / 0 / 7–8 ms | 3–8% / 0 / 10–17 ms |
| Physics | 2–11% / 0–1 / 15–32 ms | — | — | 6% / 0 / 5–6 ms |
| Collapsing header | 3–13% / 0 / 17–30 ms | — | 0% / 0 / 7 ms | 2–6% / 0 / 7–17 ms |
| ColorPicker | 2–6% / 1 / 12–28 ms | — | 0.2–0.6% / 0–2 / 9 ms | 2–7% / 0 / 7–11 ms |
| Scroll | 3% / 1 / 15–31 ms | — | 0–0.5% / 0 / 9 ms | 6% / 0 / 12–14 ms |
| WebView | 4–5% / 1 / 17–30 ms | 0% / 0 / 8–11 ms | — | 6–7% / 0 / 6–16 ms |

</div>

Physics and Collapsing header read 11% and 13% janky on open once, and 2–3% in the other sweep and three more runs.

The other 53 pages stay within these limits in both sweeps:

<div class="data-table">

| Phase | Janky | Missed vsyncs | p90 |
|---|---|---|---|
| Open | ≤ 5% | ≤ 2 | ≤ 21 ms |
| Idle | ≤ 1% | ≤ 1 | ≤ 12 ms |
| Scroll | ≤ 1.2% | 0 | ≤ 10 ms |
| Back | ≤ 15% | ≤ 1 | ≤ 22 ms |

</div>

The idle row leaves out System, whose timers draw only 3–4 frames in 3 s, 2 of them late.

Going back costs 5–7% janky frames on most pages, because the pop transition's first frames are late. Video's back is
the highest, at 13–15%. "Keyboard" and "Standard APIs" are not on the phone's index.

Since 2026-11-27 (c3978afe4), these pages have changed:

<div class="data-table">

| Page | Phase | 2026-11-27 | 2026-12-02 | Fixes in between |
|---|---|---|---|---|
| Shader | Open | 52% / 44 / 53 ms | 0.6–2% / 0–2 / 14–16 ms | Only the shader views in sight render (#3472), and a read-back frame's rows are copied whole (#3471) |
| Shader | Idle | 55% / 87 / 38 ms | 1% / 0 / 15 ms | |
| Shader | Scroll | 79% / 64 / 42 ms | 2–3% / 1–2 / 15–16 ms | |
| Styles | Open | 100% / 7 / 1050 ms | 61–80% / 7–10 / 150–450 ms | Fewer offscreen layers (#3482, #3489, #3597) |
| Styles | Scroll | 85% / 24 / 117 ms | 4–5% / 13–14 / 11–12 ms | |
| Styles | Back | 67% / 0 / 900 ms | 6% / 0 / 9–20 ms | |
| Animations | Scroll | 12% / 44 / 42 ms | 6–8% / 7–10 / 25–26 ms | Views out of sight hold their animated look (#3508) |

</div>

No page reads slower than on 2026-11-27 beyond the spread between runs. Carousel's open read 10% janky on 2026-11-27
and 10–15% now. Run against the APK of 2026-11-27 on
the same phone, three times each way, the two builds read the same (13–15% janky, 4–6 missed vsyncs, p90 27–31 ms).

Styles' open is still the slowest phase. Its slowest frame takes 320–500 ms. The UI thread's part of that frame is under
20 ms and the render thread's part is about 160 ms.

## Measuring an app

To measure an app the same way, run its tests or steps with `--fps` and `-v` on `--target linux`, `macos`, `windows` or `ios`:

```sh
cargo build --release -p nsh-cli
python3 examples/gallery/tools/perf.py --target macos --only Stocks,Canvas   # the gallery, page by page
echo 'await app.wait(5000)' | nsh -v test App.tsx --target linux --fps        # any app
```

On Android, install a release APK and run `android_perf.py` with the device connected:

```sh
nsh package examples/gallery --target android --abi arm64-v8a -o out
adb install -r out/Gallery.apk
python3 examples/gallery/tools/android_perf.py --startup 7 --memory --out main.json   # every page
python3 examples/gallery/tools/android_perf.py --only Styles,Carousel --out new.json
python3 examples/gallery/tools/android_perf.py --report main.json new.json            # compare two runs
```

