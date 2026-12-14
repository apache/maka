# Component benchmarks

The screens of the component benchmark with `TsButton.tsx`, a Button written in TSX (drawn exactly like the Rust
Button of the benchmark's own UI set, `test/ui`, with the default theme):

- `GridTs.tsx`: 200 Buttons in a scroll view; the first press target updates every title.
- `RowsTs.tsx`: a recycled list of 1000 rows with a Button each.
- `StaticTs.tsx`: 200 cards whose content never changes, each a static subtree the JSX compiler packs into one
  template (`Op::CreateTemplate`); `nsh test examples/bench/StaticTs.tsx --trace` shows its ops and mount items.

`cargo test --release -p nsh-engine --test engine bench_components -- --ignored --nocapture` prints the JS and core
time of each screen with both Buttons; `nsh test examples/bench/GridTs.tsx --trace` shows the mount items. Results:
`docs/dev/performance.md`.

`PositionalClasses.tsx` mounts 1,000 real siblings with `odd:` classes:
`nsh test examples/bench/PositionalClasses.tsx --trace`. Change `COUNT` to compare sizes,
`CLASSES` to compare ordinary styles or `first:` / `last:`, and `EACH` to exercise deferred row
creation. Its plain View has no Scroll viewport, so Each eventually creates every row.
The Core benchmark isolates operation application and commit:
`cargo test -p nsh-core bench_positional_mount -- --ignored --nocapture --test-threads=1`.

`Inputs.tsx` holds the input controls' hot paths: a searchable Select of 10 000 items, a TimeField, a NumberInput and
an OtpInput. Steps on standard input drive them, `--trace` shows each keystroke's commit, e.g.
`echo 'await app.press("Pick"); await app.type("Search", "4"); await app.type("text:4", "2")' | nsh test examples/bench/Inputs.tsx --trace`.

`data-table/` is a DataTable of 100 000 rows × 20 columns whose app serves the rows around those in view
(`onVisibleRowsChange`), as an app over more values than a prop takes (a million) must. Its test opens a 1280 × 800
desktop viewport and drives steady vertical scroll steps through `nsh/test`, verifying that `onVisibleRowsChange`
advances past the initial 200-row page. Run headless with `--trace`, or on a desktop host with `--fps -v`:

```sh
nsh test examples/bench/data-table/scroll.test.tsx --trace
nsh test examples/bench/data-table --target macos --fps -v    # or windows / linux
```

Set `EXTERNAL_DRIVER=1` to hold the 1280 × 800 window open for 20 s while an outside driver (such as Xvfb and XTest
dragging the scroll bar's thumb on Linux) drives it while `--fps` logs:

```sh
EXTERNAL_DRIVER=1 nsh test examples/bench/data-table --target linux --fps -v
```

Results: `docs/dev/performance.md`.

`RichEditor.tsx` holds 1,000 paragraphs of 80 ASCII characters. Each press alternates inserting and deleting one
character in the first paragraph, retaining the rows' keys and order:

```sh
echo 'for (let i = 0; i < 8; i++) await app.press("id:edit");' | nsh test examples/bench/RichEditor.tsx --trace
```

Compare the final four edits after four warmups. Headless runs keep the complete document mounted; the trace
includes selection geometry as well as the changed text. Results: `docs/dev/performance.md`.

`RichEditorLongDocument.tsx` holds a long Markdown document (5,000 source lines by default, `LINES`): per section a
heading, paragraphs with marks and links, a list, a code block, a pipe table and a quote. Its first commit is the
mount of every block; it grows linearly with `LINES`:

```sh
echo 'await app.wait(100)' | nsh test examples/bench/RichEditorLongDocument.tsx --trace
```

`RichEditorWideTables.tsx` holds about 1,200 top-level blocks of headings, paragraphs, lists and four-column tables
whose CJK cells wrap (`SECTIONS`, `ROWS`; `FULL_WIDTH` sets the tables' `fullWidth`), so the view mounts only the
blocks near the viewport and mounts more as it scrolls. Open it with `nsh run examples/bench/RichEditorWideTables.tsx
--target web` and scroll quickly with the wheel while a browser profiler records the main thread's long tasks and
frame gaps. Results: `docs/dev/performance.md`.

`MarkdownDefinitions.tsx` sets about 40 KB of Markdown with link and footnote definitions, then replaces text
near the start on each press. The replacement is prepared before the press, and keeps the document's shape:

```sh
echo 'await app.wait(100); for (let i = 0; i < 6; i++) await app.press("id:replace"); await app.wait(100);' | nsh test examples/bench/MarkdownDefinitions.tsx --trace
```

Compare the initial set and all six replacements, including every mount item. The parser-only controls are
`cargo test --release -p nsh-base --lib bench_streaming -- --ignored --nocapture --test-threads=1`.
Results: `docs/dev/performance.md`.

`RichEditorNodeViews.tsx` holds one paragraph with 300 inline stock tags, each rendered by the app's component
(`addNodeView`). Each press inserts or removes one character before them: every tag moves, none of their values
changes, so no JS runs for them (a runtime without `addNodeView` draws them as plain atoms):

```sh
echo 'for (let i = 0; i < 8; i++) await app.press("id:edit");' | nsh test examples/bench/RichEditorNodeViews.tsx --trace
```

`TextViewStream.tsx` shows a streamed reply in a `TextView`: 600 short blocks (the rows of an `each`), then 24
bytes more with each press, so the last block grows or one comes after it while the rows before stay:

```sh
echo 'await app.wait(100); for (let i = 0; i < 40; i++) await app.press("id:more");' | nsh test examples/bench/TextViewStream.tsx --trace
```

Compare the presses' commits and every mount item. The core's own control is
`cargo test --release -p nsh-core bench_each_update -- --ignored --nocapture`. Results: `docs/dev/performance.md`.

`link-hints/` is a Markdown document of 2,000 links in a `TextView` under a counter. Each link has a hint that shows
its destination, and on a desktop the link listens to the pointer for it. Its test opens the app on a desktop and
presses Count eight times: each press is a commit that changes none of the links:

```sh
nsh test examples/bench/link-hints --trace
```

Compare the presses' commits. The core's own control is
`cargo test --release -p nsh-core --lib bench_hint_overlays_per_commit -- --ignored --nocapture`. Results:
`docs/dev/performance.md`.

`jank/` is the end-to-end jank benchmark: startup to the first frame, and the frame gaps while animations run and a
10,000-row List scrolls, on the desktop's development host (`python3 examples/bench/jank/jank.py`). It fails over the
budgets in `docs/dev/performance.md` (End-to-end jank), where its baselines are.

`push-sidebar/` pushes a dense 72 × 28 formatted 2D-scrollable grid (2,016 cells, 8,064 text runs, bordered status pills,
vector gridlines `<Canvas>`, and `<Input>` formula bar) aside with Left (240 pt) and Right (260 pt) sidebars over native
360 ms `translateX` transitions in a 1280 × 800 desktop window. Run with `--fps -v --release` to measure idle, active
sliding, and post-settle paint cost and memory:

```sh
nsh test examples/bench/push-sidebar/slide.test.tsx --target windows --fps -v --release
```

`falling-notes/` draws a piano roll's falling notes on a Canvas every display frame, with a glow (`shadowBlur`) on
every note or without, about 40 notes in view or 160. `bench.test.tsx` plays each mode for 10 s while `--fps` logs
on a desktop host; `android_bench.py` reads frames, CPU and memory per mode on an Android device:

```sh
nsh test examples/bench/falling-notes --target macos --release --fps -v
nsh package examples/bench/falling-notes --target android --abi arm64-v8a -o out
adb install -r "out/Falling notes bench.apk"
python3 examples/bench/falling-notes/android_bench.py --out main.json
```

Results: `docs/dev/performance.md`.
