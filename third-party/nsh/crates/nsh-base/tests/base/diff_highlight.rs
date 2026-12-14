//! `DiffView` patch highlighting end to end: a collapsed file between two
//! visible files is not parsed, while the visible files and a file expanded
//! again highlight through the real view and ref.

use std::{
    ops::Range,
    sync::{Arc, Condvar, Mutex, OnceLock},
    time::{Duration, Instant},
};

use nsh_base::{
    DiffViewApi, diff_view,
    editor::{
        EditorHighlighter, EditorLanguage, EditorText, EditorTextEdit, EditorToken, EditorTokens,
        register_highlighter, register_language,
    },
};
use nsh_core::{
    Size,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// The probe language: every `hl` is a comment, so a highlighted marker is
/// italic on screen. Lines of the middle file (`hlB`) and of the last one
/// (`hlC`) are counted as their jobs and guesses parse them.
static PROBE_LANGUAGE: EditorLanguage = EditorLanguage::new("DiffProbe")
    .aliases(&["diffprobe"])
    .extensions(&["diffprobe"]);

#[derive(Default)]
struct ProbeState {
    b_job_calls: usize,
    b_guess_calls: usize,
    b_lines: usize,
    c_job_calls: usize,
    c_guess_calls: usize,
    c_lines: usize,
    batch_lines: usize,
    block_b: bool,
    b_waiting: bool,
    release_b: bool,
}

impl ProbeState {
    fn new() -> ProbeState {
        ProbeState {
            batch_lines: 128,
            ..ProbeState::default()
        }
    }
}

#[derive(Default)]
struct ProbeShared {
    state: Mutex<ProbeState>,
    cv: Condvar,
}

/// The probe shared with the highlighters of one mounted view. Equality is
/// identity: the props compare without locking the counts.
#[derive(Clone)]
struct Probe(Arc<ProbeShared>);

impl PartialEq for Probe {
    fn eq(&self, other: &Probe) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Probe {
    fn new() -> Probe {
        Probe(Arc::new(ProbeShared {
            state: Mutex::new(ProbeState::new()),
            cv: Condvar::new(),
        }))
    }

    fn set_batch_lines(&self, lines: usize) {
        self.0.state.lock().unwrap().batch_lines = lines.max(1);
    }

    fn set_block_b(&self, block: bool) {
        let mut state = self.0.state.lock().unwrap();
        state.block_b = block;
        state.release_b = false;
        state.b_waiting = false;
    }

    fn release_b(&self) {
        let mut state = self.0.state.lock().unwrap();
        state.release_b = true;
        state.block_b = false;
        self.0.cv.notify_all();
    }

    fn wait_b_waiting(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut state = self.0.state.lock().unwrap();
        while !state.b_waiting {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "the middle file's job did not start");
            let (next, _) = self.0.cv.wait_timeout(state, left).unwrap();
            state = next;
        }
    }

    fn reset_counts(&self) {
        let mut state = self.0.state.lock().unwrap();
        state.b_job_calls = 0;
        state.b_guess_calls = 0;
        state.b_lines = 0;
        state.c_job_calls = 0;
        state.c_guess_calls = 0;
        state.c_lines = 0;
    }

    fn counts(&self) -> (usize, usize, usize, usize) {
        let state = self.0.state.lock().unwrap();
        (
            state.b_job_calls + state.b_guess_calls,
            state.b_lines,
            state.c_job_calls + state.c_guess_calls,
            state.c_lines,
        )
    }

    /// Records a parsed line. A middle-file line can hold its job until the
    /// test has collapsed its file, exercising a job already in flight.
    fn note_line(&self, line: &str, guessed: bool, saw_b: &mut bool, saw_c: &mut bool) {
        let mut state = self.0.state.lock().unwrap();
        if line.contains("hlB") {
            state.b_lines += 1;
            if !*saw_b {
                if guessed {
                    state.b_guess_calls += 1;
                } else {
                    state.b_job_calls += 1;
                }
                *saw_b = true;
            }
            if state.block_b && !state.release_b {
                state.b_waiting = true;
                self.0.cv.notify_all();
                while state.block_b && !state.release_b {
                    state = self.0.cv.wait(state).unwrap();
                }
            }
        }
        if line.contains("hlC") {
            state.c_lines += 1;
            if !*saw_c {
                if guessed {
                    state.c_guess_calls += 1;
                } else {
                    state.c_job_calls += 1;
                }
                *saw_c = true;
            }
        }
    }
}

fn probes() -> &'static Mutex<Vec<Probe>> {
    static PROBES: OnceLock<Mutex<Vec<Probe>>> = OnceLock::new();
    PROBES.get_or_init(|| Mutex::new(Vec::new()))
}

/// Props cross the component boundary as JS values, so a probe is passed as
/// its index in this test binary's registry.
fn probe_handle(probe: Probe) -> usize {
    let mut probes = probes().lock().unwrap();
    probes.push(probe);
    probes.len() - 1
}

fn probe_at(index: usize) -> Probe {
    probes().lock().unwrap()[index].clone()
}

fn marker_tokens(line: &str) -> Vec<(Range<usize>, EditorToken)> {
    line.match_indices("hl")
        .map(|(at, _)| (at..at + 2, EditorToken::Comment))
        .collect()
}

/// A probe highlighter. It is deliberately simple (every call scans to its
/// first dirty line); the probe files are small.
struct ProbeHighlighter {
    probe: Probe,
    dirty: usize,
}

impl ProbeHighlighter {
    fn new(probe: Probe) -> ProbeHighlighter {
        ProbeHighlighter { probe, dirty: 0 }
    }
}

impl EditorHighlighter for ProbeHighlighter {
    fn edited(&mut self, edit: &EditorTextEdit) {
        self.dirty = self.dirty.min(edit.first_line);
    }

    fn highlight(
        &mut self,
        text: &EditorText,
        last_line: usize,
        _budget: Duration,
        tokens: &mut EditorTokens,
    ) -> bool {
        let batch = self.probe.0.state.lock().unwrap().batch_lines.max(1);
        let (mut offset, mut index) = (0, 0);
        let mut line = String::new();
        let (mut saw_b, mut saw_c) = (false, false);
        let mut parsed = 0;
        loop {
            if self.dirty > last_line {
                return true;
            }
            let newline = text.read_line(offset, &mut line);
            if index == self.dirty {
                tokens.line(index, marker_tokens(&line));
                self.probe.note_line(&line, false, &mut saw_b, &mut saw_c);
                self.dirty = if newline { index + 1 } else { usize::MAX };
                parsed += 1;
                if parsed >= batch || !newline {
                    return self.dirty > last_line;
                }
            }
            if !newline {
                return true;
            }
            offset += line.len();
            index += 1;
        }
    }

    fn frontier(&self) -> usize {
        self.dirty
    }

    fn guess(
        &mut self,
        text: &EditorText,
        first_line: usize,
        offset: usize,
        last_line: usize,
        tokens: &mut EditorTokens,
    ) -> bool {
        let mut line = String::new();
        let (mut at, mut index) = (offset, first_line);
        let (mut saw_b, mut saw_c) = (false, false);
        while index <= last_line {
            let newline = text.read_line(at, &mut line);
            if line.is_empty() && !newline {
                break;
            }
            tokens.line(index, marker_tokens(&line));
            self.probe.note_line(&line, true, &mut saw_b, &mut saw_c);
            if !newline {
                break;
            }
            at += line.len();
            index += 1;
        }
        true
    }
}

#[derive(Clone, PartialEq, Props)]
struct ProbeProps {
    initial: String,
    updated: String,
    probe: usize,
}

/// A mounted 800 × 420 diff whose patch can be replaced, with real ref
/// buttons for collapsing and expanding the middle file.
#[component]
fn ProbeHarness(props: ProbeProps) -> impl IntoElement {
    register_language(&PROBE_LANGUAGE);
    let probe = probe_at(props.probe);
    register_highlighter("diffprobe", move || {
        Box::new(ProbeHighlighter::new(probe.clone()))
    });

    let patch = signal(props.initial.clone());
    let updated = props.updated.clone();
    let dv = component_ref::<nsh_base::DiffView>();
    let api = move |f: &dyn Fn(&DiffViewApi)| {
        if let Some(api) = dv.api::<DiffViewApi>() {
            f(&api);
        }
    };
    let button = |id: &'static str, f: Box<dyn Fn(&DiffViewApi)>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || api(&*f))
    };
    view()
        .child(
            view().test_id("diff").w(px(800.0)).h(px(420.0)).child(
                diff_view()
                    .patch(move || Some(SharedString::from(patch.get())))
                    .component_ref(&dv)
                    .size_full(),
            ),
        )
        .child(text("Ready"))
        .child(
            view()
                .flex_row()
                .child(button(
                    "collapse-a",
                    Box::new(|a| a.collapse_file("a.diffprobe".into())),
                ))
                .child(button(
                    "collapse-b",
                    Box::new(|a| a.collapse_file("b.diffprobe".into())),
                ))
                .child(button(
                    "collapse-c",
                    Box::new(|a| a.collapse_file("c.diffprobe".into())),
                ))
                .child(button(
                    "expand-b",
                    Box::new(|a| a.expand_file("b.diffprobe".into())),
                ))
                .child(button(
                    "expand-c",
                    Box::new(|a| a.expand_file("c.diffprobe".into())),
                ))
                .child(
                    view()
                        .test_id("update")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || patch.set(updated.clone())),
                ),
        )
}

fn start_probe(initial: String, updated: String, probe: Probe) -> Headless {
    let probe = probe_handle(probe);
    let mut config = EngineConfig {
        viewport: Size::new(px(900.0), px(620.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<ProbeHarness>(move || {
            ProbeProps {
                initial: initial.clone(),
                updated: updated.clone(),
                probe,
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app
}

fn highlighted(app: &mut Headless, marker: &str) {
    let selector = format!("id:diff >> text:{marker}");
    app.wait_until(
        &format!("{marker} highlighted"),
        Duration::from_secs(8),
        |screen| screen.span_style(&selector).is_ok_and(|style| style.italic),
    )
    .unwrap();
}

/// One modified file of `lines` lines. Its first new line carries `version`;
/// every line carries `hl<marker>` so the probe can tell the files apart.
fn modified_file(path: &str, marker: &str, lines: usize, version: &str) -> String {
    let mut patch = format!(
        "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1,{lines} +1,{lines} @@\n"
    );
    patch.push_str(&format!("-let hl{marker}old = 0;\n"));
    patch.push_str(&format!("+let hl{marker}{version} = 0;\n"));
    for i in 1..lines {
        patch.push_str(&format!(" let hl{marker}{i} = {i};\n"));
    }
    patch
}

fn three_file_patch(b_lines: usize, b_version: &str, c_version: &str, b_after_c: bool) -> String {
    let a = modified_file("a.diffprobe", "A", 5, "initial");
    let b = modified_file("b.diffprobe", "B", b_lines, b_version);
    let c = modified_file("c.diffprobe", "C", 5, c_version);
    if b_after_c {
        format!("{a}{c}{b}")
    } else {
        format!("{a}{b}{c}")
    }
}

/// Collapses the middle file after its initial visible highlight, then waits
/// for the last file's initial highlight in the now-collapsed layout.
fn collapse_middle_and_settle(app: &mut Headless, wait_b: bool) {
    if wait_b {
        highlighted(app, "hlBinitial");
    }
    app.press("id:collapse-b").unwrap();
    highlighted(app, "hlCinitial");
}

fn assert_update_skips_collapsed_middle(app: &mut Headless, probe: &Probe) {
    probe.reset_counts();
    app.press("id:update").unwrap();
    highlighted(app, "hlCfresh");
    let (b_calls, b_lines, c_calls, c_lines) = probe.counts();
    assert!(
        c_calls > 0 && c_lines > 0,
        "the visible file was not highlighted: {c_calls} calls, {c_lines} lines"
    );
    assert_eq!(
        (b_calls, b_lines),
        (0, 0),
        "the collapsed middle file was highlighted after the patch update"
    );
}

/// The core regression: the patch update invalidates the collapsed middle
/// file and the visible last file together. Only the visible file may parse;
/// expanding the middle file afterwards must highlight it normally.
#[test]
fn collapsed_files_are_not_highlighted_after_a_patch_update() {
    let probe = Probe::new();
    let initial = three_file_patch(80, "initial", "initial", false);
    let updated = three_file_patch(80, "fresh", "fresh", false);
    let mut app = start_probe(initial, updated, probe.clone());
    collapse_middle_and_settle(&mut app, true);

    assert_update_skips_collapsed_middle(&mut app, &probe);

    probe.reset_counts();
    app.press("id:expand-b").unwrap();
    highlighted(&mut app, "hlBfresh");
    let (b_calls, b_lines, _, _) = probe.counts();
    assert!(
        b_calls > 0 && b_lines > 0,
        "expanding the file did not highlight it: {b_calls} calls, {b_lines} lines"
    );
}

/// Control: when the middle file's text is unchanged it keeps its
/// highlighter across the patch update, and still does no work collapsed.
#[test]
fn collapsed_middle_file_with_a_warm_cache_stays_idle() {
    let probe = Probe::new();
    let initial = three_file_patch(80, "initial", "initial", false);
    let updated = three_file_patch(80, "initial", "fresh", false);
    let mut app = start_probe(initial, updated, probe.clone());
    collapse_middle_and_settle(&mut app, true);
    assert_update_skips_collapsed_middle(&mut app, &probe);
}

/// Ordering control: a collapsed file after the visible files is outside
/// even the old contiguous visible range, so it must stay idle too.
#[test]
fn collapsed_file_after_the_visible_files_stays_idle() {
    let probe = Probe::new();
    let initial = three_file_patch(80, "initial", "initial", true);
    let updated = three_file_patch(80, "fresh", "fresh", true);
    let mut app = start_probe(initial, updated, probe.clone());
    collapse_middle_and_settle(&mut app, false);
    assert_update_skips_collapsed_middle(&mut app, &probe);
}

#[derive(Clone, Copy)]
enum Middle {
    Added,
    Deleted,
    Binary,
    Empty,
}

fn middle_file(kind: Middle, lines: usize, version: &str) -> String {
    let path = "b.diffprobe";
    match kind {
        Middle::Added => {
            let mut patch = format!(
                "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{lines} @@\n"
            );
            patch.push_str(&format!("+let hlB{version} = 0;\n"));
            for i in 1..lines {
                patch.push_str(&format!("+let hlB{i} = {i};\n"));
            }
            patch
        }
        Middle::Deleted => {
            let mut patch = format!(
                "diff --git a/{path} b/{path}\ndeleted file mode 100644\n--- a/{path}\n+++ /dev/null\n@@ -1,{lines} +0,0 @@\n"
            );
            patch.push_str(&format!("-let hlB{version} = 0;\n"));
            for i in 1..lines {
                patch.push_str(&format!("-let hlB{i} = {i};\n"));
            }
            patch
        }
        Middle::Binary => {
            format!("diff --git a/{path} b/{path}\nBinary files a/{path} and b/{path} differ\n")
        }
        Middle::Empty => format!("diff --git a/{path} b/{path}\nnew file mode 100644\n"),
    }
}

fn edge_patch(kind: Middle, version: &str) -> String {
    format!(
        "{}{}{}",
        modified_file("a.diffprobe", "A", 5, "initial"),
        middle_file(kind, 20, version),
        modified_file("c.diffprobe", "C", 5, version),
    )
}

/// A pure addition, a pure deletion, a binary file and an empty file can
/// sit between the visible files without creating or attracting highlight
/// work while collapsed.
#[test]
fn collapsed_edge_case_files_between_visible_files_stay_idle() {
    for (kind, name, has_text) in [
        (Middle::Added, "added", true),
        (Middle::Deleted, "deleted", true),
        (Middle::Binary, "binary", false),
        (Middle::Empty, "empty", false),
    ] {
        let probe = Probe::new();
        let initial = edge_patch(kind, "initial");
        let updated = edge_patch(kind, "fresh");
        let mut app = start_probe(initial, updated, probe.clone());
        collapse_middle_and_settle(&mut app, has_text);
        probe.reset_counts();
        app.press("id:update").unwrap();
        highlighted(&mut app, "hlCfresh");
        let (b_calls, b_lines, c_calls, _) = probe.counts();
        assert_eq!(
            (b_calls, b_lines),
            (0, 0),
            "{name}: the collapsed middle file was highlighted"
        );
        assert!(c_calls > 0, "{name}: the visible file was not highlighted");
    }
}

/// Collapsing while the middle file's job is blocked off the engine thread
/// is safe: the job settles when released, and the visible file highlights.
#[test]
fn collapsing_while_a_highlight_job_is_in_flight_is_safe() {
    let probe = Probe::new();
    probe.set_batch_lines(4);
    probe.set_block_b(true);
    let initial = three_file_patch(80, "initial", "initial", false);
    let updated = three_file_patch(80, "fresh", "fresh", false);
    let mut app = start_probe(initial, updated, probe.clone());
    probe.wait_b_waiting();

    app.press("id:collapse-b").unwrap();
    probe.release_b();
    highlighted(&mut app, "hlCinitial");
    let (_, b_lines, _, _) = probe.counts();
    assert!(
        b_lines <= 8,
        "the collapsed middle file kept parsing after its in-flight slice: {b_lines} lines"
    );

    app.press("id:expand-b").unwrap();
    highlighted(&mut app, "hlBinitial");
}

/// With every file collapsed the viewport has no visible line rows at all,
/// so a patch update must not schedule highlighter work for any side.
#[test]
fn collapsing_every_file_schedules_no_highlight_work() {
    let probe = Probe::new();
    let initial = three_file_patch(80, "initial", "initial", false);
    let updated = three_file_patch(80, "fresh", "fresh", false);
    let mut app = start_probe(initial, updated, probe.clone());
    collapse_middle_and_settle(&mut app, false);
    app.press("id:collapse-a").unwrap();
    app.press("id:collapse-c").unwrap();
    app.settle();

    probe.reset_counts();
    app.press("id:update").unwrap();
    app.settle();
    assert_eq!(
        probe.counts(),
        (0, 0, 0, 0),
        "a collapsed-only viewport scheduled highlighting"
    );

    app.press("id:expand-c").unwrap();
    highlighted(&mut app, "hlCfresh");
}
