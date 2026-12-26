//! What highlighting a 200 000 line file costs (ignored; it prints):
//!
//! `cargo test --release -p nsh-base --lib bench_highlight_200k -- --ignored --nocapture`
//!
//! And what soft-wrapping one costs (`bench_wrap_200k`, the same way), and
//! `DiffView`'s wrapping of the same lines (`bench_diff_wrap_200k`).
//!
//! And what one very long line costs, as a minified bundle's
//! (`bench_long_line`, the same way), wrapped and not.
//!
//! The text is this repository's own code, Rust and TSX, repeated to
//! 200 000 lines. The controller's task is played as it runs: each pass's
//! job one after another (on a blocking thread there), the lines in view
//! first, then on up to [`LOOKAHEAD`] lines past them. Times are of the
//! jobs (off the engine thread) unless they say "engine thread".

use std::{
    ops::Range,
    time::{Duration, Instant},
};

use nsh_core::prelude::*;

use super::{
    buffer::Buffer,
    commands::{EditOptions, Outcome},
    display::DisplayMap,
    highlight::{GUESS_CONTEXT, LOOKAHEAD, SLICE},
    movement,
    state::{Font, State},
    types::{Selection, Selections},
};

const LINES: usize = 200_000;
/// The controller parses the lines in view first (else straight on to
/// the lookahead, as before it did).
const VIEW_FIRST: bool = true;
/// The lines a window shows.
const VIEW: usize = 60;

/// `count` lines of the repository's files with extension `ext` under
/// `dirs`, in order, repeated.
fn corpus(ext: &str, dirs: &[&str], count: usize) -> String {
    fn walk(dir: &std::path::Path, ext: &str, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(&path, ext, out);
            } else if path.extension().is_some_and(|e| e == ext) {
                out.push(path);
            }
        }
    }
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let mut files = Vec::new();
    for dir in dirs {
        walk(&root.join(dir), ext, &mut files);
    }
    let mut text = String::new();
    let mut lines = 0;
    'fill: loop {
        for file in &files {
            let source = std::fs::read_to_string(file).unwrap();
            for line in source.lines() {
                text.push_str(line);
                lines += 1;
                if lines == count {
                    break 'fill;
                }
                text.push('\n');
            }
        }
    }
    text
}

fn state(text: &str, language: &str) -> State {
    let font = Font {
        family: "monospace".into(),
        size: px(13.0),
        weight: nsh_core::element::FontWeight::NORMAL,
        line_height: px(20.0),
    };
    let measure: std::rc::Rc<dyn Fn(&str) -> Points> =
        std::rc::Rc::new(|s: &str| px(s.chars().count() as f32 * 8.0));
    State::new(
        text,
        State::language_for(Some(language)),
        EditOptions::default(),
        font,
        measure,
    )
}

/// What the passes until a condition cost.
#[derive(Default)]
struct Passes {
    /// The jobs' time, one after another.
    time: Duration,
    jobs: usize,
    /// The lines they parsed.
    lines: usize,
}

impl std::fmt::Display for Passes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:>9.2?} ({} jobs, {} lines)",
            self.time, self.jobs, self.lines
        )
    }
}

/// Runs the controller's passes for lines `view` in view until the lines
/// up to `until` are current.
fn passes(st: &mut State, view: Range<usize>, until: usize) -> Passes {
    let mut out = Passes::default();
    let last = view.end - 1;
    loop {
        let rope = st.buffer.rope().clone();
        let h = st.highlighter.as_mut().unwrap();
        if h.frontier() > until {
            return out;
        }
        let to = match VIEW_FIRST && h.frontier() <= last {
            true => last,
            false => last + LOOKAHEAD,
        };
        let Some(job) = h.job(&rope, to, SLICE) else {
            return out;
        };
        let start = Instant::now();
        let done = job.run();
        out.time += start.elapsed();
        out.jobs += 1;
        let parsed = *h.parses();
        h.finish(done);
        out.lines += *h.parses() - parsed;
    }
}

/// Resident memory, in bytes (Linux).
fn resident() -> usize {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1)?.parse::<usize>().ok())
        .map_or(0, |pages| pages * 4096)
}

/// `text` typed at offset `at`: what it costs the engine thread (the
/// layout, the highlighter told, the marks).
fn typed(st: &mut State, at: usize, text: &str) -> Duration {
    st.selections = Selections::single(Selection::caret(at));
    let start = Instant::now();
    if let Outcome::Edited(changes) = st.editing(40, |e| e.insert(text)) {
        st.changed(&changes);
    }
    start.elapsed()
}

fn median(times: &mut [Duration]) -> Duration {
    times.sort();
    times[times.len() / 2]
}

fn line_view(line: usize) -> Range<usize> {
    let first = line.saturating_sub(20);
    first..first + VIEW
}

fn bench(name: &str, language: &str, text: &str) {
    println!("\n{name}: {LINES} lines, {:.1} MB", text.len() as f64 / 1e6);
    crate::editor::highlight::Highlighter::load();
    let start = Instant::now();
    let mut st = state(text, language);
    println!(
        "  open (State::new, engine thread)        {:>9.2?}",
        start.elapsed()
    );

    // Opening: the first screen's colors, the language's regexes cold.
    let first = passes(&mut st, 0..VIEW, VIEW - 1);
    println!("  first screen colored                    {first}");
    let lookahead = passes(&mut st, 0..VIEW, VIEW - 1 + LOOKAHEAD);
    println!("  + the lookahead ({LOOKAHEAD} lines)              {lookahead}");

    // A jump to the end: the guess, then the parse from the top reaching it.
    let at = LINES - VIEW;
    let rope = st.buffer.rope().clone();
    let from = at - GUESS_CONTEXT;
    let h = st.highlighter.as_mut().unwrap();
    let guess = h
        .guess(&rope, from, st.buffer.line_start(from), LINES - 1)
        .unwrap();
    let start = Instant::now();
    let guessed = guess.run();
    println!(
        "  jump to line {at}: guessed colors        {:>9.2?}",
        start.elapsed()
    );
    st.highlighter.as_mut().unwrap().guessed(guessed);
    // Typing there before the parse from the top reaches it: the view is
    // guessed again when the controller asks.
    let line = LINES - 30;
    let at = st.buffer.line_start(line) + 4;
    let engine = typed(&mut st, at, "x");
    let rope = st.buffer.rope().clone();
    let h = st.highlighter.as_mut().unwrap();
    match h.guess(&rope, from, st.buffer.line_start(from), LINES - 1) {
        Some(guess) => {
            let start = Instant::now();
            let guessed = guess.run();
            let time = start.elapsed();
            h.guessed(guessed);
            println!(
                "  ... typed there: engine thread {engine:>9.2?}, colors guessed again {time:>9.2?}"
            );
        }
        None => println!(
            "  ... typed there: engine thread {engine:>9.2?}, colors kept from before until the parse reaches it"
        ),
    }
    let before = resident();
    let all = passes(&mut st, at..LINES, LINES - 1);
    println!(
        "  ... the parse from the top reaching it   {all} = {:.0} lines/s, +{:.0} MB resident",
        LINES as f64 / all.time.as_secs_f64(),
        resident().saturating_sub(before) as f64 / 1e6
    );

    // Typing, everything parsed: a character inside a line (the engine
    // thread's share, then the jobs until the view is current), median of
    // 20 keys, at the top, the middle and the end.
    for line in [100, LINES / 2, LINES - 30] {
        let view = line_view(line);
        let mut engine = Vec::new();
        let mut jobs = Vec::new();
        for i in 0..20 {
            let at = st.buffer.line_start(line) + 8 + i;
            let e = typed(&mut st, at, "x");
            engine.push(e);
            jobs.push(passes(&mut st, view.clone(), view.end - 1).time);
        }
        println!(
            "  type at line {line:>6}: engine thread {:>9.2?}, colors {:>9.2?} (medians)",
            median(&mut engine),
            median(&mut jobs)
        );
    }

    // Enter in the middle.
    let line = LINES / 2;
    let view = line_view(line);
    let at = st.buffer.line_start(line) + 4;
    let engine = typed(&mut st, at, "\n");
    let colors = passes(&mut st, view.clone(), view.end - 1);
    println!("  Enter at line {line}: engine thread {engine:>9.2?}, colors {colors}");

    // Pasting 1000 lines in the middle.
    let paste: String = text.split_inclusive('\n').skip(5000).take(1000).collect();
    let at = st.buffer.line_start(line);
    let engine = typed(&mut st, at, &paste);
    let colors = passes(&mut st, view.clone(), view.end - 1);
    let count = st.buffer.line_count();
    let settled = passes(&mut st, view.clone(), count - 1);
    println!(
        "  paste 1000 lines at {line}: engine thread {engine:>9.2?}, colors {colors}, settled {settled}"
    );

    // Edits that change what follows: a block comment opened near the top
    // (closed again by the next `*/` in the code), then closed.
    let view = line_view(100);
    let at = st.buffer.line_start(100);
    let engine = typed(&mut st, at, "/*");
    let colors = passes(&mut st, view.clone(), view.end - 1);
    let count = st.buffer.line_count();
    let all = passes(&mut st, view.clone(), count - 1);
    println!("  open /* at line 100: engine thread {engine:>9.2?}, colors {colors}, settled {all}");
    let engine = typed(&mut st, at, "*/");
    let colors = passes(&mut st, view.clone(), view.end - 1);
    let all = passes(&mut st, view.clone(), count - 1);
    println!("  close it with */: engine thread {engine:>9.2?}, colors {colors}, settled {all}");
    // A lone quote: every string after it turns inside out, to the end.
    let engine = typed(&mut st, at, "\"");
    let colors = passes(&mut st, view.clone(), view.end - 1);
    let all = passes(&mut st, view.clone(), count - 1);
    println!(
        "  a lone \" at line 100: engine thread {engine:>9.2?}, colors {colors}, settled {all}"
    );
}

#[test]
#[ignore]
fn bench_highlight_200k() {
    let rust = corpus("rs", &["crates"], LINES);
    bench("Rust", "rust", &rust);
    let tsx = corpus("tsx", &["examples", "website/demos"], LINES);
    bench("TSX", "tsx", &tsx);
}

/// What laying `text` out in rows wrapped at 600 points costs, the median
/// of five runs.
fn bench_wrap(name: &str, text: &str) {
    // 8 points a char, 16 a CJK one (wide), as a 13 point monospace font.
    let measure: std::rc::Rc<dyn Fn(&str) -> Points> = std::rc::Rc::new(|s: &str| {
        px(s.chars()
            .map(|c| {
                if unicode_width::UnicodeWidthChar::width(c) == Some(2) {
                    16.0
                } else {
                    8.0
                }
            })
            .sum())
    });
    let buffer = Buffer::new(text);
    let mut map = DisplayMap::new(measure, 4);
    map.set_wrap_width(Some(px(600.0)));
    // The first run measures every char into the cache.
    map.rebuild(&buffer);
    let mut times: Vec<Duration> = (0..5)
        .map(|_| {
            let t = Instant::now();
            map.rebuild(&buffer);
            t.elapsed()
        })
        .collect();
    println!(
        "{name}: wrap {:>9.2?} ({} lines, {} rows)",
        median(&mut times),
        buffer.line_count(),
        map.row_count()
    );
}

#[test]
#[ignore]
fn bench_wrap_200k() {
    let rust = corpus("rs", &["crates"], LINES);
    bench_wrap("Rust", &rust);
    let markdown = corpus("md", &["website/zh-CN"], LINES);
    bench_wrap("Markdown (zh-CN)", &markdown);
    // One line each: wrapping stays linear in a line's length.
    let prose: String = markdown
        .chars()
        .filter(|&c| c != '\n')
        .take(200_000)
        .collect();
    bench_wrap("zh-CN prose, one line of 200k chars", &prose);
    bench_wrap("50k commas, one line", &"，".repeat(50_000));
    bench_wrap(
        "50k spaces with a combining mark, one line",
        &" \u{301}".repeat(50_000),
    );
    bench_wrap("25k flags, one line", &"🇨🇳".repeat(25_000));
}

/// What counting the wrapped lines of every line of `text` at 75 columns
/// costs (`DiffView` does it for every line when it lays its rows out with
/// `softWrap`; 600 points of an 8 point column), the median of five runs.
fn bench_diff_wrap(name: &str, text: &str) {
    let mut lines = 0;
    let mut times: Vec<Duration> = (0..5)
        .map(|_| {
            let t = Instant::now();
            lines = text
                .split('\n')
                .map(|line| crate::diff::geometry::wrapped_lines(line, 75))
                .sum::<usize>();
            t.elapsed()
        })
        .collect();
    println!(
        "{name}: diff wrap {:>9.2?} ({} lines, {lines} wrapped)",
        median(&mut times),
        text.split('\n').count(),
    );
}

#[test]
#[ignore]
fn bench_diff_wrap_200k() {
    let rust = corpus("rs", &["crates"], LINES);
    bench_diff_wrap("Rust", &rust);
    let markdown = corpus("md", &["website/zh-CN"], LINES);
    bench_diff_wrap("Markdown (zh-CN)", &markdown);
    // One line each: wrapping stays linear in a line's length.
    let prose: String = markdown
        .chars()
        .filter(|&c| c != '\n')
        .take(200_000)
        .collect();
    bench_diff_wrap("zh-CN prose, one line of 200k chars", &prose);
    bench_diff_wrap("50k commas, one line", &"，".repeat(50_000));
    bench_diff_wrap(
        "50k spaces with a combining mark, one line",
        &" \u{301}".repeat(50_000),
    );
    bench_diff_wrap("25k flags, one line", &"🇨🇳".repeat(25_000));
}

#[test]
#[ignore]
fn bench_rows_height_and_widest_200k() {
    let rust = corpus("rs", &["crates"], LINES);
    let rust_15k = corpus("rs", &["crates"], 15_000);
    println!(
        "200k Rust corpus ({:.2} MB, {} lines), 15k eager corpus ({:.2} KB)",
        rust.len() as f64 / (1024.0 * 1024.0),
        LINES,
        rust_15k.len() as f64 / 1024.0,
    );

    // 1. rows_height after an edit with soft_wrap enabled (200k lines).
    {
        let mut st = state(&rust, "rust");
        st.display.set_wrap_width(Some(px(600.0)));
        st.relayout();
        let mut times = Vec::new();
        for _ in 0..25 {
            let at = st.buffer.line_end(100);
            typed(&mut st, at, "a");
            let t = Instant::now();
            std::hint::black_box(super::view::rows_content_height(&st));
            times.push(t.elapsed());
        }
        println!(
            "{:<38} {:>9.2?}",
            "rows_height_after_edit_soft_wrap_200k",
            median(&mut times)
        );
    }

    // 2. rows_height after an edit unwrapped (200k lazy & 15k eager).
    {
        let mut st = state(&rust, "rust");
        st.display.measure_rows(100..100 + VIEW);
        let _ = st.content_size().width;
        let mut times = Vec::new();
        for _ in 0..25 {
            let at = st.buffer.line_end(100);
            typed(&mut st, at, "a");
            let t = Instant::now();
            std::hint::black_box(super::view::rows_content_height(&st));
            times.push(t.elapsed());
        }
        println!(
            "{:<38} {:>9.2?}",
            "rows_height_after_edit_unwrapped_200k",
            median(&mut times)
        );
    }
    {
        let mut st = state(&rust_15k, "rust");
        // Cold eager state: rows_height should not trigger eager measurement of 15k rows.
        let t_cold = Instant::now();
        std::hint::black_box(super::view::rows_content_height(&st));
        println!(
            "{:<38} {:>9.2?}",
            "rows_height_cold_15k_eager",
            t_cold.elapsed()
        );
        let _ = st.content_size().width;
        let mut times = Vec::new();
        for _ in 0..25 {
            let at = st.buffer.line_end(100);
            typed(&mut st, at, "a");
            let t = Instant::now();
            std::hint::black_box(super::view::rows_content_height(&st));
            times.push(t.elapsed());
        }
        println!(
            "{:<38} {:>9.2?}",
            "rows_height_after_edit_15k_eager",
            median(&mut times)
        );
    }

    // 3. measure_rows + widest_row after editing a non-widest line (200k unwrapped).
    {
        let mut st = state(&rust, "rust");
        // Put a uniquely wide line at row 50 so line 100 is never the widest.
        let wide_at = st.buffer.line_end(50);
        typed(&mut st, wide_at, &"W".repeat(400));
        st.display.measure_rows(45..165);
        let _ = st.content_size().width;
        let mut times = Vec::new();
        for _ in 0..25 {
            let at = st.buffer.line_end(100);
            typed(&mut st, at, "a");
            let t = Instant::now();
            st.display.measure_rows(100..100 + VIEW);
            std::hint::black_box(st.content_size().width);
            times.push(t.elapsed());
        }
        println!(
            "{:<38} {:>9.2?}",
            "measure_and_widest_after_edit_200k",
            median(&mut times)
        );
    }

    // 4. Edit + widest_row on a 15k eager file (non-widest line vs shrinking widest line).
    {
        let mut st = state(&rust_15k, "rust");
        let wide_at = st.buffer.line_end(50);
        typed(&mut st, wide_at, &"W".repeat(400));
        let _ = st.content_size().width;
        let mut times = Vec::new();
        for _ in 0..25 {
            let at = st.buffer.line_end(100);
            let t = Instant::now();
            typed(&mut st, at, "a");
            std::hint::black_box(st.content_size().width);
            times.push(t.elapsed());
        }
        println!(
            "{:<38} {:>9.2?}",
            "edit_and_widest_15k_eager",
            median(&mut times)
        );

        // Control: shrinking the unique widest line (still requires rescanning).
        let mut shrink_times = Vec::new();
        for _ in 0..15 {
            let start = st.buffer.line_start(50);
            let end = st.buffer.line_end(50);
            let t = Instant::now();
            if let Outcome::Edited(changes) =
                st.editing(40, |e| e.replace(vec![(end - 1..end, String::new())]))
            {
                st.changed(&changes);
            }
            std::hint::black_box(st.content_size().width);
            shrink_times.push(t.elapsed());
            assert_eq!(st.buffer.line_end(50), end - 1);
            assert!(st.buffer.line_end(50) > start + 200);
        }
        println!(
            "{:<38} {:>9.2?}",
            "shrink_widest_15k_eager_control",
            median(&mut shrink_times)
        );
    }
}

#[test]
#[ignore]
fn bench_local_folding_200k() {
    let rust = corpus("rs", &["crates"], LINES);
    let mut st = state(&rust, "rust");
    println!(
        "200k Rust corpus ({:.2} MB, {} lines)",
        rust.len() as f64 / (1024.0 * 1024.0),
        st.buffer.line_count(),
    );

    // Warm up and measure full-file fold_ranges (used by foldAll / foldLevel).
    let mut full_times = Vec::new();
    let mut full_count = 0usize;
    for _ in 0..7 {
        let t = Instant::now();
        let ranges = super::fold::fold_ranges(&st.buffer, st.options.tab_size);
        full_count = std::hint::black_box(ranges.len());
        full_times.push(t.elapsed());
    }
    println!(
        "fold_ranges_full_200k:       {:>9.2?} ({full_count} folds)",
        median(&mut full_times)
    );

    // Find a foldable line near line 100 for toggle / recursive fold tests.
    let fold_line = (100..500)
        .find(|&l| st.gutter_row(st.display.line_row(l)).fold.is_some())
        .expect("a foldable line near line 100");

    // 1. Typing + 60 visible gutter rows at top / mid / end.
    for (name, line) in [
        ("type_and_gutter_top", 100usize),
        ("type_and_gutter_mid", LINES / 2),
        ("type_and_gutter_end", LINES - 100),
    ] {
        let mut times = Vec::new();
        let top = line.saturating_sub(10);
        for _ in 0..15 {
            let at = st.buffer.line_end(line);
            let t = Instant::now();
            typed(&mut st, at, "a");
            for r in top..(top + VIEW).min(st.display.row_count()) {
                std::hint::black_box(st.gutter_row(r));
            }
            times.push(t.elapsed());
        }
        println!("{name:<28} {:>9.2?}", median(&mut times));
    }

    // 2. Gutter-only cost for 60 visible rows right after an edit.
    let mut gutter_times = Vec::new();
    for _ in 0..15 {
        let at = st.buffer.line_end(100);
        typed(&mut st, at, "a");
        let t = Instant::now();
        for r in 100..100 + VIEW {
            std::hint::black_box(st.gutter_row(r));
        }
        gutter_times.push(t.elapsed());
    }
    println!(
        "{:<28} {:>9.2?}",
        "gutter_60_rows_after_edit",
        median(&mut gutter_times)
    );

    // 3. Fold + unfold right after an edit.
    let mut toggle_times = Vec::new();
    for _ in 0..11 {
        let at = st.buffer.line_end(fold_line.saturating_sub(5));
        typed(&mut st, at, "a");
        let t = Instant::now();
        assert!(st.set_fold(fold_line, Some(true)));
        assert!(st.set_fold(fold_line, Some(false)));
        toggle_times.push(t.elapsed());
    }
    println!(
        "{:<28} {:>9.2?}",
        "fold_toggle_after_edit",
        median(&mut toggle_times)
    );

    // 4. Recursive fold + unfold right after an edit.
    let mut rec_times = Vec::new();
    for _ in 0..11 {
        let at = st.buffer.line_end(fold_line.saturating_sub(5));
        typed(&mut st, at, "a");
        let t = Instant::now();
        assert!(st.fold_recursive(fold_line));
        assert!(st.unfold_recursive(fold_line));
        rec_times.push(t.elapsed());
    }
    println!(
        "{:<28} {:>9.2?}",
        "fold_recursive_after_edit",
        median(&mut rec_times)
    );
}

/// A frame's work for the rows in view: the text area's size, the rows'
/// spans, the caret, its line and brackets. Returns the chars the rows
/// hand the platform to lay out.
fn draw(st: &State, wrapped: bool, head: usize) -> usize {
    let row = st.display.locate(&st.buffer, head).0;
    let first = row.saturating_sub(VIEW / 2);
    let rows = first..(first + VIEW).min(st.display.row_count());
    if !wrapped {
        std::hint::black_box(st.content_size());
    }
    std::hint::black_box(st.caret_points(rows.clone()));
    std::hint::black_box(st.active_rows(rows.clone()));
    std::hint::black_box(st.bracket_rects(rows.clone()));
    std::hint::black_box(st.selection_rects(rows.clone()));
    rows.map(|row| {
        let content = st.row_content(row, None);
        content.spans.iter().map(|s| s.text.len()).sum::<usize>()
    })
    .sum()
}

/// One line of 1.36 MB (nsh#7749): opened, drawn, typed in at its start,
/// middle and end, the caret moved, scrolled, a press at its end and its
/// highlighting.
#[test]
#[ignore]
fn bench_long_line() {
    let ascii = "const value = compute(1, 2);".repeat(48_571);
    let cjk = "const 值 = compute(1, 二);".repeat(48_571);
    let ordinary = corpus("rs", &["crates/nsh-base/src/editor"], 20_000);
    for (name, text) in [
        ("ascii", &ascii),
        ("cjk", &cjk),
        ("20 000 lines", &ordinary),
    ] {
        for wrapped in [false, true] {
            eprintln!("{name}, softWrap {wrapped}, {} bytes", text.len());
            let start = Instant::now();
            let mut st = state(text, "javascript");
            if wrapped {
                st.display.set_wrap_width(Some(px(800.0)));
                st.display.rebuild(&st.buffer);
            }
            let open = start.elapsed();
            let start = Instant::now();
            let chars = draw(&st, wrapped, 0);
            eprintln!(
                "  open {open:.2?}, first draw {:.2?}, {chars} bytes drawn",
                start.elapsed()
            );
            let len = st.buffer.len();
            for (place, at) in [("start", 0), ("middle", len / 2), ("end", len)] {
                let at = st.buffer.clip(at);
                st.selections = Selections::single(Selection::caret(at));
                let mut times = Vec::new();
                for _ in 0..15 {
                    let start = Instant::now();
                    if let Outcome::Edited(changes) = st.editing(40, |e| e.insert("x")) {
                        st.changed(&changes);
                    }
                    let edit = start.elapsed();
                    std::hint::black_box(draw(&st, wrapped, st.primary_head()));
                    times.push((start.elapsed(), edit));
                }
                times.sort();
                eprintln!(
                    "  type at the {place}: median {:.2?} (edit {:.2?}), longest {:.2?}",
                    times[7].0, times[7].1, times[14].0
                );
            }
            let len = st.buffer.len();
            let mut timed = |what: &str, heads: &dyn Fn(&State, usize) -> usize| {
                let mut times: Vec<Duration> = (0..15)
                    .map(|i| {
                        let start = Instant::now();
                        let head = heads(&st, i);
                        st.selections = Selections::single(Selection::caret(head));
                        std::hint::black_box(draw(&st, wrapped, head));
                        start.elapsed()
                    })
                    .collect();
                times.sort();
                eprintln!(
                    "  {what}: median {:.2?}, longest {:.2?}",
                    times[7], times[14]
                );
            };
            timed("move the caret at the end", &|st, i| match i % 2 {
                0 => movement::prev_grapheme(&st.buffer, len),
                _ => len,
            });
            timed("scroll", &|st, i| st.buffer.clip(len / 15 * i));
            let start = Instant::now();
            let at = Point::new(px(1e9), st.display.rows_height() - px(1.0));
            std::hint::black_box(st.offset_at(at));
            eprintln!("  press at the end {:.2?}", start.elapsed());
            st.search = Some(super::EditorSearch {
                query: "const".into(),
                ..Default::default()
            });
            st.find();
            for (place, at) in [("start", 0), ("end", len)] {
                let row = st.display.locate(&st.buffer, at).0;
                let first = row.saturating_sub(VIEW / 2);
                let rows = first..(first + VIEW).min(st.display.row_count());
                let start = Instant::now();
                let count = st.match_rects(rows).len();
                eprintln!(
                    "  {count} matches in view at the {place} {:.2?}",
                    start.elapsed()
                );
            }
            st.search = None;
            st.find();
            let passes = passes(&mut st, 0..1, 0);
            let start = Instant::now();
            std::hint::black_box(draw(&st, wrapped, 0));
            eprintln!(
                "  highlighting {passes}, draw with it {:.2?}",
                start.elapsed()
            );
        }
    }
}
