//! `DiffView`: a modified line shows side by side (or one over the other,
//! unified), unchanged lines between changes collapse into separators that
//! a press or the ref expands; the ref gives the changes and their stats,
//! and reverts or keeps a change, reporting the texts; a patch's lines are
//! numbered as in its file; a long text makes only the rows in view; line
//! numbers select lines, which the ref reads and sets; the ref moves from
//! change to change; the app's annotations show under their lines;
//! several files show each under a header that collapses it; and the view
//! reports where its rows are scrolled, gives where each change is and
//! scrolls to an offset, as an overview ruler needs.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nsh_base::{
    DiffAnnotation, DiffChange, DiffExpand, DiffFile, DiffHunk, DiffHunkBounds, DiffInline,
    DiffLayout, DiffLineRange, DiffSide, DiffView, DiffViewApi, DiffViewEvent, diff_view,
};
use nsh_core::{
    MountItem, Size,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::{Headless, Screen};

/// How the harness sizes the view in its container.
#[derive(Clone, Copy, Default, PartialEq, PropEnum)]
enum Frame {
    /// A container of the `height` signal (400), the view filling it.
    #[default]
    Fill,
    /// A container with no height, the view given none.
    Content,
    /// As `Content`, with `max-h-96` (384) on the view.
    Capped,
    /// A column of 300, the view `flex-1`.
    FlexOne,
    /// A column of 300, the view `h-64` (256).
    Height,
    /// A row of 300, the view stretched across it.
    Row,
}

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    /// How the view is sized.
    frame: Frame,
    /// The first old text.
    old: String,
    /// The first new text.
    new: String,
    /// A patch, shown instead of the texts.
    patch: Option<String>,
    /// The view's `layout`.
    layout: DiffLayout,
    /// The view's `annotations`, each drawn as `Note <id>`.
    annotations: Vec<DiffAnnotation>,
    /// The view's `softWrap`.
    soft_wrap: bool,
    /// The view's `ignoreWhitespace`.
    ignore_whitespace: bool,
    /// Use the app-provided file header.
    custom_header: bool,
    /// Draw each change's actions as `Act <index>`.
    hunk_actions: bool,
    /// Wrap the view in a selectable view that reports a selection's
    /// copy as `Copied <text>`.
    report_copy: bool,
}

fn texts(old: &str, new: &str) -> HarnessProps {
    HarnessProps {
        frame: Frame::Fill,
        old: old.into(),
        new: new.into(),
        patch: None,
        layout: DiffLayout::Split,
        annotations: Vec::new(),
        soft_wrap: false,
        ignore_whitespace: false,
        custom_header: false,
        hunk_actions: false,
        report_copy: false,
    }
}

/// An annotation `id` under `line` of `side`.
fn annotation(id: &str, side: DiffSide, line: u32) -> DiffAnnotation {
    let mut a = DiffAnnotation::default();
    a.id = id.to_string().into();
    a.side = side;
    a.line = line;
    a
}

/// `side start-end`, or `none`.
fn range_text(range: Option<DiffLineRange>) -> String {
    match range {
        Some(r) => format!("{:?} {}-{}", r.side, r.start, r.end),
        None => "none".into(),
    }
}

/// `line 1` to `line <count>`, a line each.
fn numbered(count: usize) -> Vec<String> {
    (1..=count).map(|i| format!("line {i}")).collect()
}

/// The hunks as text: `old_start,old_lines>new_start,new_lines` each.
fn hunks_text(hunks: &[DiffHunk]) -> String {
    hunks
        .iter()
        .map(|h| {
            format!(
                "{},{}>{},{}",
                h.old_start, h.old_lines, h.new_start, h.new_lines
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A diff view of 800 × 400 at the top left (in a view `diff`); the app
/// keeps the texts it reports (`Old "…"`, `New "…"` while short), counts
/// its changes and has buttons for the ref's methods.
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let old = signal(props.old.clone());
    let new = signal(props.new.clone());
    let changes = signal(0u32);
    let stats = signal(String::from("-"));
    let hunks = signal(String::from("-"));
    let selection = signal(String::from("-"));
    let selected = signal(String::from("-"));
    let hunk = signal(String::from("-"));
    let pressed = signal(String::from("-"));
    let files = signal(String::from("-"));
    let toggled = signal(String::from("-"));
    let scrolled = signal(String::from("-"));
    let scrolls = signal(0u32);
    let marks = signal(String::from("-"));
    let moved = signal(String::from("-"));
    let moves = signal(0u32);
    let offset = signal(String::from("-"));
    let height = signal(px(400.0));
    let padding = signal(px(0.0));
    let dv = component_ref::<DiffView>();
    let api = move |f: &dyn Fn(&DiffViewApi)| {
        if let Some(api) = dv.api::<DiffViewApi>() {
            f(&api);
        }
    };
    let button = move |id: &str, f: Box<dyn Fn(&DiffViewApi)>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || api(&*f))
    };
    let mut el = diff_view()
        .layout(props.layout)
        .soft_wrap(props.soft_wrap)
        .content_inset(move || EdgeInsets {
            top: padding.get(),
            bottom: padding.get() / 2.0,
            ..EdgeInsets::default()
        })
        .ignore_whitespace(props.ignore_whitespace)
        .on_change(move |c: &DiffChange| {
            old.set(c.old_value.clone());
            new.set(c.new_value.clone());
            changes.update(|n| *n += 1);
        })
        .on_line_selection_change(move |r: &Option<DiffLineRange>| selection.set(range_text(*r)))
        .on_line_number_press(move |l: &nsh_base::DiffLine| {
            pressed.set(format!("{:?} {}", l.side, l.line))
        })
        .annotations(props.annotations.clone())
        .render_annotation(|a: &DiffAnnotation| text(format!("Note {}", a.id)))
        .on_file_toggle(move |f: &DiffFile| toggled.set(format!("{} {}", f.index, f.collapsed)))
        .on_scroll(move |e: &DiffViewEvent| {
            if let DiffViewEvent::Scroll(offset, content, size) = e {
                scrolled.set(format!(
                    "{} {} {} {} {}",
                    offset.x.0, offset.y.0, content.width.0, content.height.0, size.height.0
                ));
                scrolls.update(|n| *n += 1);
            }
        })
        .on_hunk_bounds_change(move |list: &Vec<DiffHunkBounds>| {
            moved.set(marks_text(list));
            moves.update(|n| *n += 1);
        })
        .component_ref(&dv);
    el = match props.frame {
        Frame::Fill => el.size_full(),
        Frame::Content => el,
        Frame::Capped => el.max_h(px(384.0)),
        Frame::FlexOne => el.flex_1(),
        Frame::Height => el.h(px(256.0)),
        Frame::Row => el.w(px(800.0)),
    };
    if props.custom_header {
        el = el.render_file_header(|file: &DiffFile| text(file.path.clone()));
    }
    if props.hunk_actions {
        el = el.render_hunk_actions(|h: &DiffHunk| text(format!("Act {}", h.index)));
    }
    el = match props.patch.clone() {
        Some(patch) => el.patch(patch),
        None => el
            .old_value(move || SharedString::from(old.get()))
            .new_value(move || SharedString::from(new.get())),
    };
    // Long texts would be measured as one text: only short ones show.
    let shown = |s: String| {
        if s.len() < 2000 {
            format!("{s:?}")
        } else {
            "…".into()
        }
    };
    let copied = signal(String::from("-"));
    let mut container = view().test_id("diff").w(px(800.0));
    if props.report_copy {
        // The nearest-to-root selectable view owns the selection, so the
        // report hears what a copy across the view's sides would give.
        container = container.selectable(true).on_text_selection_change(
            move |e: &nsh_core::element::TextSelectionEvent| copied.set(e.text.to_string()),
        );
    }
    let container = match props.frame {
        Frame::Fill => container.h(move || Length::from(height.get())),
        Frame::Content | Frame::Capped => container,
        Frame::FlexOne => container.flex_col().h(px(300.0)),
        Frame::Height => container.flex_col().h(px(300.0)),
        Frame::Row => container.flex_row().h(px(300.0)),
    };
    view()
        .child(container.child(el))
        .child(text(move || format!("Old {}", shown(old.get()))))
        .child(text(move || format!("New {}", shown(new.get()))))
        .child(text(move || format!("Changes {}", changes.get())))
        .child(text(move || format!("Stats {}", stats.get())))
        .child(text(move || format!("Hunks {}", hunks.get())))
        .child(text(move || format!("Selection {}", selection.get())))
        .child(text(move || format!("Selected {:?}", selected.get())))
        .child(text(move || format!("Copied {:?}", copied.get())))
        .child(text(move || format!("Hunk {}", hunk.get())))
        .child(text(move || format!("Pressed {}", pressed.get())))
        .child(text(move || format!("Files {}", files.get())))
        .child(text(move || format!("Toggled {}", toggled.get())))
        .child(text(move || format!("Scrolled {}", scrolled.get())))
        .child(text(move || format!("Offset {}", offset.get())))
        .child(text(move || format!("Scrolls {}", scrolls.get())))
        .child(text(move || format!("Marks {}", marks.get())))
        .child(text(move || format!("Moved {}", moved.get())))
        .child(text(move || format!("Moves {}", moves.get())))
        .child(
            view()
                .flex_row()
                .child(button(
                    "read",
                    Box::new(move |a| {
                        let s = a.stats();
                        stats.set(format!("{} {} {}", s.added, s.deleted, s.hunks));
                        hunks.set(hunks_text(&a.hunks()));
                    }),
                ))
                .child(button("pad", Box::new(move |_| padding.set(px(90.0)))))
                .child(button("pad-neg", Box::new(move |_| padding.set(px(-40.0)))))
                .child(button("revert-0", Box::new(|a| a.revert_hunk(0))))
                .child(button("revert-1", Box::new(|a| a.revert_hunk(1))))
                .child(button("accept-0", Box::new(|a| a.accept_hunk(0))))
                .child(button(
                    "expand-1-down",
                    Box::new(|a| a.expand(1, Some(DiffExpand::Down), Some(2))),
                ))
                .child(button("expand-all", Box::new(|a| a.expand_all())))
                .child(button("collapse-all", Box::new(|a| a.collapse_all())))
                .child(button(
                    "select-old",
                    Box::new(move |a| {
                        let mut range = DiffLineRange::default();
                        range.side = DiffSide::Old;
                        range.start = 8;
                        range.end = 9;
                        a.set_selected_lines(Some(range));
                        selection.set(range_text(a.selected_lines()));
                        selected.set(a.selected_text());
                    }),
                ))
                .child(button(
                    "next",
                    Box::new(move |a| {
                        let next = a.next_hunk();
                        hunk.set(format!("{next:?}"));
                    }),
                ))
                .child(button(
                    "current",
                    Box::new(move |a| hunk.set(format!("{:?} now", a.current_hunk()))),
                ))
                .child(button(
                    "files",
                    Box::new(move |a| {
                        let list: Vec<String> = a
                            .files()
                            .iter()
                            .map(|f| {
                                format!("{}:+{}-{}@{}", f.index, f.added, f.deleted, f.first_hunk)
                            })
                            .collect();
                        files.set(list.join(" "));
                    }),
                ))
                .child(button(
                    "toggle-a",
                    Box::new(|a| a.toggle_file("a.rs".into())),
                ))
                .child(button(
                    "marks",
                    Box::new(move |a| marks.set(marks_text(&a.hunk_bounds()))),
                ))
                // The change moves from the first line to the last: the
                // rows keep their height.
                .child(button(
                    "relocate",
                    Box::new(move |_| {
                        batch(|| {
                            old.set("a\nb\nc\nd".into());
                            new.set("a\nb\nc\nD".into());
                        })
                    }),
                ))
                .child(button(
                    "scroll-40",
                    Box::new(|a| a.set_scroll_offset(point(px(500.0), px(40.0)))),
                ))
                .child(button(
                    "read-offset",
                    Box::new(move |a| {
                        let o = a.scroll_offset();
                        offset.set(format!("{} {}", o.x.0, o.y.0));
                    }),
                ))
                .child(button(
                    "scroll-far",
                    Box::new(|a| a.set_scroll_offset(point(px(0.0), px(100_000.0)))),
                ))
                .child(button("shrink", Box::new(move |_| height.set(px(300.0))))),
        )
}

/// The harness of `props` on a Linux desktop's headless surface, shown.
fn start(props: HarnessProps) -> Headless {
    start_on(props, Os::Linux, Idiom::Desktop)
}

/// The harness of `props` on `os` in `idiom`, shown.
fn start_on(props: HarnessProps, os: Os, idiom: Idiom) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(900.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    };
    config.environment.os = os;
    config.environment.idiom = idiom;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Changes 0").unwrap();
    app
}

fn see(app: &mut Headless, text: &str) {
    app.wait_for(&format!("text:{text}")).unwrap();
}

/// How many texts on screen read `text` (spaces around them aside).
fn count(app: &Headless, text: &str) -> usize {
    app.screen()
        .texts()
        .iter()
        .filter(|t| t.trim() == text)
        .count()
}

/// The texts on screen that start with `prefix`.
fn count_starting(app: &Headless, prefix: &str) -> usize {
    app.screen()
        .texts()
        .iter()
        .filter(|t| t.trim_start().starts_with(prefix))
        .count()
}

/// Twenty lines, line 10 changed to `line ten`: one hunk, 6 unchanged
/// lines collapsed above it and 7 below (3 of context on each side).
fn one_change() -> HarnessProps {
    let old = numbered(20);
    let mut new = old.clone();
    new[9] = "line ten".into();
    texts(&old.join("\n"), &new.join("\n"))
}

/// Twenty lines, line 3 changed to `line three` and line 15 deleted.
fn two_changes() -> (String, String) {
    let old = numbered(20);
    let mut new = old.clone();
    new[2] = "line three".into();
    new.remove(14);
    (old.join("\n"), new.join("\n"))
}

#[test]
fn a_modified_line_shows_side_by_side() {
    let mut app = start(one_change());
    see(&mut app, "line ten");
    // The old line on the left, the new one on the right, in one row.
    assert_eq!(count(&app, "line 10"), 1);
    assert_eq!(count(&app, "line ten"), 1);
    // Context lines show on both sides, numbered on both.
    assert_eq!(count(&app, "line 7"), 2);
    assert_eq!(count(&app, "line 13"), 2);
    assert_eq!(count(&app, "10"), 2);
    assert_eq!(count(&app, "7"), 2);
    // Lines further away are collapsed.
    assert!(!app.shows("line 1") && !app.shows("line 6"));
    assert!(!app.shows("line 14") && !app.shows("line 20"));
    assert!(app.shows("⋯ 6") && app.shows("⋯ 7"));
}

#[test]
fn unified_shows_the_deleted_line_above_the_added_one() {
    let mut app = start(HarnessProps {
        layout: DiffLayout::Unified,
        ..one_change()
    });
    see(&mut app, "line ten");
    // One column: each line once.
    assert_eq!(count(&app, "line 10"), 1);
    assert_eq!(count(&app, "line ten"), 1);
    assert_eq!(count(&app, "line 7"), 1);
    // A context row numbers both sides; the deleted row its old number,
    // the added row its new one.
    assert_eq!(count(&app, "7"), 2);
    assert_eq!(count(&app, "10"), 2);
    // The deleted line's row is above the added line's.
    let texts = app.screen().texts().join("\n");
    let deleted = texts.find("line 10").unwrap();
    let added = texts.find("line ten").unwrap();
    assert!(deleted < added, "the deleted line comes first");
    assert!(app.shows("⋯ 6") && app.shows("⋯ 7"));
}

#[test]
fn each_line_s_row_has_a_test_id_by_side_and_number() {
    let mut app = start(HarnessProps {
        layout: DiffLayout::Unified,
        ..one_change()
    });
    see(&mut app, "line ten");
    // Old and new line 10 share a number but not a name.
    app.wait_for("id:diff-line:old:10").unwrap();
    app.wait_for("id:diff-line:new:10").unwrap();
    // A context row is named by its new number.
    app.wait_for("id:diff-line:new:7").unwrap();
    app.hover("id:diff-line:new:10").unwrap();
}

#[test]
fn a_press_on_a_separator_shows_its_lines() {
    let mut app = start(one_change());
    see(&mut app, "⋯ 6");
    app.press("text:⋯ 6").unwrap();
    see(&mut app, "line 1");
    see(&mut app, "line 6");
    assert!(!app.shows("⋯ 6"));
    assert!(app.shows("⋯ 7"));
}

#[test]
fn the_ref_expands_part_of_a_gap_everything_and_collapses_again() {
    let mut app = start(one_change());
    see(&mut app, "⋯ 7");
    // Two lines below the change above the last separator.
    app.press("id:expand-1-down").unwrap();
    see(&mut app, "⋯ 5");
    see(&mut app, "line 15");
    assert!(!app.shows("line 16"));
    app.press("id:expand-all").unwrap();
    see(&mut app, "line 20");
    see(&mut app, "line 1");
    assert_eq!(count_starting(&app, "⋯"), 0);
    app.press("id:collapse-all").unwrap();
    see(&mut app, "⋯ 6");
    see(&mut app, "⋯ 7");
    assert!(!app.shows("line 1") && !app.shows("line 20"));
}

#[test]
fn the_ref_gives_the_hunks_and_stats() {
    let (old, new) = two_changes();
    let mut app = start(texts(&old, &new));
    see(&mut app, "line three");
    app.press("id:read").unwrap();
    see(&mut app, "Stats 1 2 2");
    see(&mut app, "Hunks 2,1>2,1 14,1>14,0");
}

#[test]
fn whitespace_only_changes_are_changes_by_default() {
    let old = "fn main() {\n  let a = 1;\n}\n";
    let new = "fn main()   {\n\tlet a = 1;\n}\n";
    let mut app = start(texts(old, new));
    app.press("id:read").unwrap();
    see(&mut app, "Stats 2 2 1");
}

#[test]
fn ignoring_whitespace_leaves_whitespace_only_changes_unchanged() {
    let old = "fn main() {\n  let a = 1;\n}\n";
    let new = "fn main()   {\n\tlet a = 1;\n}\n";
    let mut app = start(HarnessProps {
        ignore_whitespace: true,
        ..texts(old, new)
    });
    app.press("id:read").unwrap();
    see(&mut app, "Stats 0 0 0");
}

#[test]
fn ignoring_whitespace_leaves_a_patch_s_whitespace_only_change_unchanged() {
    let patch = "\
--- a/main.rs
+++ b/main.rs
@@ -1,2 +1,2 @@ fn main
-fn main() {
+fn main()     {
 }
";
    let mut app = start(HarnessProps {
        patch: Some(patch.into()),
        ignore_whitespace: true,
        ..texts("", "")
    });
    // The hunk keeps its header and its lines, as context.
    see(&mut app, "fn main");
    see(&mut app, "fn main()     {");
    app.press("id:read").unwrap();
    see(&mut app, "Stats 0 0 0");
}

#[test]
fn reverting_a_hunk_puts_its_old_lines_back_and_reports_the_texts() {
    let (old, new) = two_changes();
    let mut app = start(texts(&old, &new));
    see(&mut app, "line three");
    app.press("id:revert-1").unwrap();
    see(&mut app, "Changes 1");
    // The old text stays; the new one has line 15 again.
    let mut expected = numbered(20);
    expected[2] = "line three".into();
    see(&mut app, &format!("Old {old:?}"));
    see(&mut app, &format!("New {:?}", expected.join("\n")));
    app.press("id:read").unwrap();
    see(&mut app, "Stats 1 1 1");
    see(&mut app, "Hunks 2,1>2,1");
}

#[test]
fn accepting_a_hunk_makes_its_new_lines_the_old_text_s() {
    let (old, new) = two_changes();
    let mut app = start(texts(&old, &new));
    see(&mut app, "line three");
    app.press("id:accept-0").unwrap();
    see(&mut app, "Changes 1");
    // The old text has `line three` now, and still line 15.
    let mut expected = numbered(20);
    expected[2] = "line three".into();
    see(&mut app, &format!("Old {:?}", expected.join("\n")));
    see(&mut app, &format!("New {new:?}"));
    app.press("id:read").unwrap();
    see(&mut app, "Stats 0 1 1");
    // The change shows no more: `line 3` is on neither side.
    assert!(!app.shows("line 3"));
}

#[test]
fn a_patch_numbers_its_lines_as_in_its_file() {
    let patch = "\
--- a/src/main.rs
+++ b/src/main.rs
@@ -10,3 +10,4 @@ fn main() {
     let a = 1;
-    let b = 2;
+    let b = 3;
+    let c = 4;
     println!(\"{a}\");
";
    let mut app = start(HarnessProps {
        patch: Some(patch.into()),
        ..texts("", "")
    });
    see(&mut app, "let c = 4;");
    // The hunk's header is its separator.
    see(&mut app, "fn main() {");
    for shown in [
        "let a = 1;",
        "let b = 2;",
        "let b = 3;",
        "println!(\"{a}\");",
    ] {
        assert!(app.shows(shown), "{shown} shows");
    }
    // Old lines 10–12, new lines 10–13.
    assert_eq!(count(&app, "10"), 2);
    assert_eq!(count(&app, "11"), 2);
    assert_eq!(count(&app, "12"), 2);
    assert_eq!(count(&app, "13"), 1);
    assert_eq!(count(&app, "1"), 0);
    assert_eq!(count(&app, "9"), 0);
    // A patch's lines are excerpts: nothing reverts.
    app.press("id:revert-0").unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert!(app.shows("Changes 0"));
}

#[test]
fn a_long_text_makes_only_the_rows_in_view() {
    let old = numbered(20_000);
    let mut new = old.clone();
    for i in [99, 9_999, 19_899] {
        new[i] = format!("changed {}", i + 1);
    }
    let mut app = start(texts(&old.join("\n"), &new.join("\n")));
    see(&mut app, "changed 100");
    app.press("id:read").unwrap();
    see(&mut app, "Stats 3 3 3");
    // Collapsed: the changes and their context, each change's rows once.
    assert!(app.shows("changed 10000") && app.shows("changed 19900"));
    assert!(count_starting(&app, "line ") < 60);
    // Every line shown: still only the rows in view (400 points of 20-point
    // rows and a viewport and a half ahead, on two sides).
    app.press("id:expand-all").unwrap();
    see(&mut app, "line 1");
    let rows = count_starting(&app, "line ");
    assert!((20..300).contains(&rows), "{rows} line texts made");
    assert!(!app.shows("changed 10000"));
    assert!(!app.shows("line 19999"));
    app.scroll("id:diff", px(1000.0)).unwrap();
    see(&mut app, "line 60");
    assert!(!app.shows("line 1"));
    let rows = count_starting(&app, "line ");
    assert!(
        (20..300).contains(&rows),
        "{rows} line texts made after scrolling"
    );
}

#[test]
fn a_press_on_a_line_number_selects_its_line() {
    let mut app = start(one_change());
    see(&mut app, "line ten");
    // A press on the left gutter's number 13: line 12.
    assert_eq!(count(&app, "13"), 2);
    app.press("text:13 >> nth=0").unwrap();
    see(&mut app, "Selection Old 12-12");
    see(&mut app, "Pressed Old 12");
}

#[test]
fn a_tap_on_a_line_number_selects_its_line_on_a_phone() {
    let mut app = start_on(one_change(), Os::Ios, Idiom::Phone);
    see(&mut app, "line ten");
    // The number itself takes the tap: number 13 is line 12.
    app.press("text:13 >> nth=0").unwrap();
    see(&mut app, "Selection Old 12-12");
    see(&mut app, "Pressed Old 12");
}

#[test]
fn a_tap_on_a_wrapped_patch_line_number_selects_it_on_a_phone() {
    let long = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron \
                pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta epsilon zeta \
                eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi";
    // Taller than the view, wrapped: the view scrolls.
    let long = long.repeat(12);
    let patch = format!("--- a/notes.txt\n+++ b/notes.txt\n@@ -41,0 +42 @@\n+{long}\n");
    let mut app = start_on(
        HarnessProps {
            patch: Some(patch),
            soft_wrap: true,
            ..texts("", "")
        },
        Os::Ios,
        Idiom::Phone,
    );
    see(&mut app, "42");
    app.press("text:42").unwrap();
    see(&mut app, "Selection New 0-0");
}

#[test]
fn the_ref_sets_the_selected_lines_and_reads_their_text() {
    let mut app = start(one_change());
    see(&mut app, "line ten");
    app.press("id:select-old").unwrap();
    // Setting them reports nothing: the harness reads them back.
    see(&mut app, "Selection Old 8-9");
    see(&mut app, "Selected \"line 9\\nline 10\"");
}

#[test]
fn the_ref_moves_from_change_to_change() {
    let (old, new) = two_changes();
    let mut app = start(texts(&old, &new));
    see(&mut app, "line three");
    // Nothing navigated yet: the first change in view.
    app.press("id:current").unwrap();
    see(&mut app, "Hunk Some(0) now");
    // The first below the top of the view, then on from it, though the
    // short diff never scrolls.
    app.press("id:next").unwrap();
    see(&mut app, "Hunk Some(0)");
    app.press("id:next").unwrap();
    see(&mut app, "Hunk Some(1)");
    app.press("id:current").unwrap();
    see(&mut app, "Hunk Some(1) now");
    // From the last, back to the first.
    app.press("id:next").unwrap();
    see(&mut app, "Hunk Some(0)");
}

#[test]
fn annotations_show_under_their_lines_while_they_show() {
    let mut app = start(HarnessProps {
        annotations: vec![
            annotation("a", DiffSide::New, 9),
            // Line 1 is collapsed: its annotation waits.
            annotation("b", DiffSide::Old, 0),
        ],
        ..one_change()
    });
    see(&mut app, "Note a");
    assert!(!app.shows("Note b"));
    app.press("id:expand-all").unwrap();
    see(&mut app, "Note b");
}

#[test]
fn a_patch_of_several_files_shows_each_under_its_header() {
    let patch = "\
diff --git a/a.rs b/a.rs
--- a/a.rs
+++ b/a.rs
@@ -1,2 +1,2 @@
 keep a
-old a
+new a
diff --git a/b.rs b/b.rs
--- a/b.rs
+++ b/b.rs
@@ -5,1 +5,2 @@
 keep b
+added b
";
    let mut app = start(HarnessProps {
        patch: Some(patch.into()),
        ..texts("", "")
    });
    see(&mut app, "added b");
    // Each file under its header (the path), numbered as in it.
    assert!(app.shows("a.rs") && app.shows("b.rs"));
    assert!(app.shows("new a") && app.shows("old a"));
    assert_eq!(count(&app, "5"), 2);
    assert_eq!(count(&app, "6"), 1);
    // Hunks count across the files, their lines in their files' texts.
    app.press("id:read").unwrap();
    see(&mut app, "Stats 2 1 2");
    see(&mut app, "Hunks 1,1>1,1 1,0>1,1");
    app.press("id:files").unwrap();
    see(&mut app, "Files 0:+1-1@0 1:+1-0@1");
    // A press on a header collapses its file; the ref expands it.
    app.press("text:a.rs").unwrap();
    see(&mut app, "Toggled 0 true");
    assert!(!app.shows("new a"));
    assert!(app.shows("added b") && app.shows("a.rs"));
    app.press("id:toggle-a").unwrap();
    see(&mut app, "Toggled 0 false");
    see(&mut app, "new a");
}

/// Sixty lines, lines 10 and 50 changed: two hunks, 17 rows collapsed.
fn two_far_changes() -> HarnessProps {
    let old = numbered(60);
    let mut new = old.clone();
    new[9] = "line ten".into();
    new[49] = "line fifty".into();
    texts(&old.join("\n"), &new.join("\n"))
}

/// The changes' boxes as text: `index@x,y+widthxheight` each.
fn marks_text(list: &[DiffHunkBounds]) -> String {
    list.iter()
        .map(|m| {
            let b = m.bounds;
            format!(
                "{}@{},{}+{}x{}",
                m.index, b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What the view reported of its scrolling last (`x y width height
/// viewport`), `None` before it reported any.
fn scrolled(screen: &Screen) -> Option<String> {
    screen
        .texts()
        .iter()
        .find_map(|t| t.trim().strip_prefix("Scrolled ").map(str::to_string))
        .filter(|s| s != "-")
}

/// The rows' height the view reported last, `None` before it reported.
fn rows_height(screen: &Screen) -> Option<f32> {
    scrolled(screen)?.split(' ').nth(3)?.parse().ok()
}

/// Waits for the view to report a rows' height that `done` accepts and
/// gives it: the report comes after the layout it follows, not by a fixed
/// time.
fn wait_rows_height(app: &mut Headless, what: &str, done: impl Fn(f32) -> bool) -> f32 {
    app.wait_until(what, std::time::Duration::from_secs(5), |s| {
        rows_height(s).is_some_and(&done)
    })
    .unwrap();
    rows_height(app.screen()).unwrap()
}

/// The hunk bounds the harness read last, as it shows them.
fn marks_shown(screen: &Screen) -> String {
    screen
        .texts()
        .iter()
        .find_map(|t| t.trim().strip_prefix("Marks ").map(str::to_string))
        .unwrap_or_default()
}

/// Presses `id:marks` and waits for the hunk bounds it reads to show
/// anew (they differ from `before`).
fn read_marks(app: &mut Headless, before: &str) {
    app.press("id:marks").unwrap();
    let before = before.to_owned();
    app.wait_until(
        "the hunk bounds read",
        std::time::Duration::from_secs(5),
        move |s| marks_shown(s) != before,
    )
    .unwrap();
}

/// How many times the view reported its scrolling.
fn scrolls(app: &Headless) -> u32 {
    app.screen()
        .texts()
        .iter()
        .find_map(|t| t.trim().strip_prefix("Scrolls "))
        .expect("the count shows")
        .parse()
        .unwrap()
}

/// The hunk bounds the harness read last: `(index, top, height, width)`.
fn marks(app: &Headless) -> Vec<(u32, f32, f32, f32)> {
    let texts = app.screen().texts().join("\n");
    let line = texts
        .lines()
        .find_map(|l| l.trim().strip_prefix("Marks "))
        .expect("the marks show")
        .to_string();
    line.split(' ')
        .map(|m| {
            let (index, rest) = m.split_once('@').unwrap();
            let (origin, size) = rest.split_once('+').unwrap();
            let (x, top) = origin.split_once(',').unwrap();
            let (width, height) = size.split_once('x').unwrap();
            assert_eq!(x, "0", "a change's box starts at the left");
            (
                index.parse().unwrap(),
                top.parse().unwrap(),
                height.parse().unwrap(),
                width.parse().unwrap(),
            )
        })
        .collect()
}

#[test]
fn the_view_reports_where_its_rows_are_scrolled() {
    let mut app = start(two_far_changes());
    see(&mut app, "line fifty");
    // Once laid out: 17 rows of 20 in a viewport of 400 (`x` is 0 and the
    // rows are as wide as the view).
    see(&mut app, "Scrolled 0 0 800 340 400");
    // Every line shown: the rows are taller.
    app.press("id:expand-all").unwrap();
    see(&mut app, "Scrolled 0 0 800 1200 400");
    app.scroll("id:diff", px(100.0)).unwrap();
    see(&mut app, "Scrolled 0 100 800 1200 400");
    // A smaller viewport.
    app.press("id:shrink").unwrap();
    see(&mut app, "Scrolled 0 100 800 1200 300");
    // Nothing moved: nothing more is reported.
    let before = scrolls(&app);
    app.press("id:read").unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert_eq!(scrolls(&app), before);
    // Collapsed again, the rows are short again (the scroll view clamps
    // its offset to them).
    app.press("id:collapse-all").unwrap();
    app.wait_until(
        "the collapsed rows reported",
        std::time::Duration::from_secs(5),
        |s| scrolled(s).is_some_and(|shown| shown.ends_with(" 800 340 300")),
    )
    .unwrap_or_else(|e| panic!("{e}; reported: {:?}", scrolled(app.screen())));
}

/// The rows and sides grow with the user's text size, as the texts drawn in
/// them do: measured in the app's font alone, a line drawn larger would
/// wrap within its side and run over the next row.
#[test]
fn rows_follow_the_user_s_text_size() {
    let mut app = start(two_far_changes());
    see(&mut app, "Scrolled 0 0 800 340 400");
    app.set_environment("fontScale", |env| env.font_scale = 1.25)
        .unwrap();
    see(&mut app, "Scrolled 0 0 800 425 400");
    app.set_environment("fontScale", |env| env.font_scale = 1.0)
        .unwrap();
    see(&mut app, "Scrolled 0 0 800 340 400");
}

/// In a terminal a row is one Cell, as the text engine measures a line,
/// whatever the app's `lineHeight`: rows on another step would land on
/// the Cell grid unevenly, a blank row every few lines.
#[test]
fn in_a_terminal_a_row_is_one_line_of_the_grid() {
    let mut app = start_on(two_far_changes(), Os::Linux, Idiom::Terminal);
    see(&mut app, "line fifty");
    // 17 rows collapsed, 60 expanded, on one step that is not the
    // default 20.
    let collapsed = wait_rows_height(&mut app, "the collapsed rows reported", |_| true);
    app.press("id:expand-all").unwrap();
    let expanded = wait_rows_height(&mut app, "the expanded rows reported", |h| h != collapsed);
    let cell = expanded / 60.0;
    assert!((cell - 20.0).abs() > 0.1, "{expanded}");
    assert!(
        (collapsed - cell * 17.0).abs() < 0.1,
        "{collapsed} {expanded}"
    );
}

/// A terminal's hunk actions take a row of their own after each change,
/// so they never cover its code; elsewhere they overlay its first row.
#[test]
fn in_a_terminal_hunk_actions_take_a_row_after_their_change() {
    let height = |idiom: Idiom, actions: bool, done: &dyn Fn(f32) -> bool| -> f32 {
        let mut app = start_on(
            HarnessProps {
                hunk_actions: actions,
                ..two_far_changes()
            },
            Os::Linux,
            idiom,
        );
        see(&mut app, "line fifty");
        if actions {
            see(&mut app, "Act 0");
        }
        wait_rows_height(&mut app, "the rows reported", done)
    };
    // 17 rows, then one more for each of the two changes' actions.
    let plain = height(Idiom::Terminal, false, &|_| true);
    let cell = plain / 17.0;
    // The actions' rows are laid out with them: a report without them
    // may come first.
    let with = height(Idiom::Terminal, true, &|h| (h - cell * 19.0).abs() < 0.1);
    assert!((with - cell * 19.0).abs() < 0.1, "{plain} {with}");
    let desktop = height(Idiom::Desktop, false, &|_| true);
    assert_eq!(height(Idiom::Desktop, true, &|_| true), desktop);
}

#[test]
fn the_ref_scrolls_to_an_offset_at_once() {
    let mut app = start(two_far_changes());
    app.press("id:expand-all").unwrap();
    see(&mut app, "Scrolled 0 0 800 1200 400");
    // Its `y` (the horizontal offset is the sides'), in one step: the
    // scroll view reporting it back reports nothing more.
    let before = scrolls(&app);
    app.press("id:scroll-40").unwrap();
    see(&mut app, "Scrolled 0 40 800 1200 400");
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert_eq!(scrolls(&app), before + 1);
    // The ref reads it back.
    app.press("id:read-offset").unwrap();
    see(&mut app, "Offset 0 40");
    // As far as the rows go: their height less the viewport's.
    app.press("id:scroll-far").unwrap();
    see(&mut app, "Scrolled 0 800 800 1200 400");
    see(&mut app, "line 60");
}

#[test]
fn hunk_bounds_follow_wrapped_rows_and_skip_collapsed_files() {
    let long = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron \
                pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta epsilon zeta \
                eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi";
    let patch = format!(
        "\
diff --git a/a.rs b/a.rs
--- a/a.rs
+++ b/a.rs
@@ -1,2 +1,2 @@
 keep a
-old a
+{long}
diff --git a/b.rs b/b.rs
--- a/b.rs
+++ b/b.rs
@@ -5,1 +5,2 @@
 keep b
+added b
"
    );
    let mut app = start(HarnessProps {
        patch: Some(patch),
        soft_wrap: true,
        ..texts("", "")
    });
    see(&mut app, "added b");
    read_marks(&mut app, "-");
    let both = marks(&app);
    assert_eq!(both.len(), 2, "{both:?}");
    let (first, second) = (both[0], both[1]);
    assert_eq!((first.0, second.0), (0, 1));
    // The changed line wraps: its change is several rows tall, the other
    // one row; each is as wide as the view.
    assert!(first.2 > 20.0 && first.2 % 20.0 == 0.0, "{both:?}");
    assert_eq!((second.2, first.3, second.3), (20.0, 800.0, 800.0));
    assert!(second.1 >= first.1 + first.2, "{both:?}");
    // File a collapsed: its change has no rows, the other moves up by
    // them.
    app.press("id:toggle-a").unwrap();
    see(&mut app, "Toggled 0 true");
    let shown = marks_shown(app.screen());
    read_marks(&mut app, &shown);
    let one = marks(&app);
    assert_eq!(one.len(), 1, "{one:?}");
    assert_eq!(one[0].0, 1);
    assert!(one[0].1 <= second.1 - first.2, "{one:?} after {both:?}");
}

/// How many times the view reported where its changes are.
fn moves(app: &Headless) -> u32 {
    app.screen()
        .texts()
        .iter()
        .find_map(|t| t.trim().strip_prefix("Moves "))
        .expect("the count shows")
        .parse()
        .unwrap()
}

#[test]
fn the_view_reports_a_change_moved_within_rows_of_the_same_height() {
    let mut app = start(texts("A\nb\nc\nd", "a\nb\nc\nd"));
    // Once laid out: the change is the first row, of the four (split:
    // the changed line beside its old one).
    see(&mut app, "Moved 0@0,0+800x20");
    see(&mut app, "Scrolled 0 0 800 80 400");
    let scrolls_before = scrolls(&app);
    // The change moves to the last line: the rows keep their height, so
    // `onScroll` has nothing to report, and the moved change is reported.
    app.press("id:relocate").unwrap();
    see(&mut app, "Moved 0@0,60+800x20");
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert_eq!(scrolls(&app), scrolls_before);
    // What the ref gives agrees.
    app.press("id:marks").unwrap();
    see(&mut app, "Marks 0@0,60+800x20");
    // Nothing moved: nothing more is reported, a new viewport height
    // included.
    let before = moves(&app);
    app.press("id:shrink").unwrap();
    see(&mut app, "Scrolled 0 0 800 80 300");
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert_eq!(moves(&app), before);
}

/// Both header renderers must occupy the row immediately after the first
/// file's change, including the extra visual rows introduced by wrapping.
#[test]
fn file_headers_follow_wrapped_rows() {
    for layout in [DiffLayout::Unified, DiffLayout::Split] {
        for custom_header in [false, true] {
            for soft_wrap in [false, true] {
                let long = "long text ".repeat(30);
                let props = HarnessProps {
                    patch: Some(format!(
                        "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-old a\n+{long}\ndiff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1 @@\n-old b\n+new b\n"
                    )),
                    layout,
                    soft_wrap,
                    custom_header,
                    ..texts("", "")
                };
                let mut app = Headless::start(EngineConfig {
                    viewport: Size::new(px(900.0), px(900.0)),
                    ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
                        props.clone()
                    }))
                })
                .unwrap();
                let items = Arc::new(Mutex::new(Vec::new()));
                let into = items.clone();
                app.observe(move |_, batch| into.lock().unwrap().extend(batch.items.clone()));
                see(&mut app, "new b");
                read_marks(&mut app, "-");
                let bounds = marks(&app);
                let first = bounds[0];
                let unwrapped_height = if layout == DiffLayout::Unified {
                    40.0
                } else {
                    20.0
                };
                if soft_wrap {
                    assert!(first.2 > unwrapped_height, "{bounds:?}");
                } else {
                    assert_eq!(first.2, unwrapped_height);
                }
                let items = items.lock().unwrap();
                let mut id = items
                    .iter()
                    .rev()
                    .find_map(|item| match item {
                        MountItem::Text { id, text, .. } if text.text == "b.rs" => Some(*id),
                        _ => None,
                    })
                    .expect("second file title");
                // Walk through the renderer's content to the full-width header.
                let mut header = None;
                while let Some(parent) = items.iter().rev().find_map(|item| match item {
                    MountItem::Insert { parent, child, .. } if *child == id => Some(*parent),
                    _ => None,
                }) {
                    id = parent;
                    if let Some(frame) = items.iter().rev().find_map(|item| match item {
                        MountItem::Frame { id: at, frame } if *at == id => Some(*frame),
                        _ => None,
                    }) && frame.size.width == px(800.0)
                        && frame.size.height == px(20.0)
                    {
                        header = Some(frame);
                    }
                }
                let header = header.expect("full-width header");
                assert_eq!(
                    header.origin.y.0,
                    first.1 + first.2,
                    "layout={layout:?}, custom={custom_header}, wrap={soft_wrap}"
                );
            }
        }
    }
}

#[test]
fn the_code_is_selectable_text_and_the_numbers_and_separators_are_not() {
    let mut app = start(one_change());
    see(&mut app, "line ten");
    let screen = app.screen();
    // Both sides' code is in a selectable area (each side its own).
    assert_eq!(screen.in_selectable_view("text:line 10"), Ok(true));
    assert_eq!(screen.in_selectable_view("text:line ten"), Ok(true));
    // The separators sit outside the sides' text.
    assert_eq!(screen.in_selectable_view("text:⋯ 6"), Ok(false));

    // A line number only the new side has (the gutter is outside the
    // text's area).
    let mut app = start(texts("keep\nold\n", "keep\nnew\nmore\n"));
    see(&mut app, "more");
    let screen = app.screen();
    assert_eq!(screen.in_selectable_view("text:more"), Ok(true));
    assert_eq!(screen.in_selectable_view("text:3"), Ok(false));
}

#[test]
fn a_wrapped_lines_later_parts_continue_its_first_for_a_copy() {
    let long = "long text ".repeat(30);
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(px(900.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>({
            let long = long.clone();
            move || HarnessProps {
                soft_wrap: true,
                ..texts("short\n", &format!("short\n{long}\n"))
            }
        }))
    })
    .unwrap();
    let items = Arc::new(Mutex::new(Vec::new()));
    let into = items.clone();
    app.observe(move |_, batch| into.lock().unwrap().extend(batch.items.clone()));
    see(&mut app, "short");
    // The long line's parts are laid out after the short line shows.
    app.wait_until(
        "the long line's parts",
        std::time::Duration::from_secs(5),
        |s| {
            let parts: Vec<_> = s
                .texts()
                .into_iter()
                .filter(|t| !t.trim().is_empty() && long.contains(t.trim()))
                .collect();
            // All of it, whichever order the parts are in.
            let letters = |t: &str| t.chars().filter(|c| !c.is_whitespace()).count();
            let shown: usize = parts.iter().map(|t| letters(t)).sum();
            parts.len() > 1 && shown == letters(&long)
        },
    )
    .unwrap();
    let items = items.lock().unwrap();
    // The parts of the long line, in order, each with whether it
    // continues the one before.
    let mut parts: Vec<(nsh_core::NodeId, String)> = Vec::new();
    for item in items.iter() {
        let MountItem::Text { id, text, .. } = item else {
            continue;
        };
        let part = text.text.trim();
        if part.is_empty() || !long.contains(part) {
            continue;
        }
        match parts.iter_mut().find(|(at, _)| at == id) {
            Some(known) => known.1 = text.text.clone(),
            None => parts.push((*id, text.text.clone())),
        }
    }
    assert!(parts.len() > 1, "the line wraps: {parts:?}");
    let continues = |id: nsh_core::NodeId| {
        items.iter().rev().find_map(|item| match item {
            MountItem::ViewProps { id: at, props } if *at == id => Some(props.continues_text),
            _ => None,
        })
    };
    assert!(!continues(parts[0].0).unwrap_or(false), "{parts:?}");
    for (id, _) in &parts[1..] {
        assert_eq!(continues(*id), Some(true), "{parts:?}");
    }
    let joined: String = parts.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(joined.trim_end(), long.trim_end());
}

/// Typed part styles (`StyleRefinement`, as a Rust app types them) reach
/// their parts' views: an unchanged line's number takes `lineNumber`'s
/// color, a changed line's its tint's part, which comes after it.
#[test]
fn typed_part_styles_reach_line_numbers_the_later_winning() {
    use nsh_base::{DiffViewStyles, text_view::PartStyle};
    use nsh_core::{Color, element::StyleRefinement};

    #[component]
    fn Typed() -> impl IntoElement {
        let mut styles = DiffViewStyles::default();
        let color = |c: u32| PartStyle(StyleRefinement::default().text_color(rgb(c)).into());
        styles.line_number = Some(color(0xff0000));
        styles.line_number_deleted = Some(color(0x00ff00));
        styles.line_number_added = Some(color(0x0000ff));
        view().test_id("diff").w(px(700.0)).h(px(300.0)).child(
            diff_view()
                .old_value("same\nold\n")
                .new_value("same\nnew\n")
                .styles(styles)
                .size_full(),
        )
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Typed>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "new");
    let color = |selector: &str| app.screen().span_style(selector).unwrap().color;
    assert_eq!(color("id:diff >> text:1 >> nth=0"), Color(0xff00_00ff));
    // Line 2 is deleted on the old side (first) and added on the new one.
    assert_eq!(color("id:diff >> text:2 >> nth=0"), Color(0x00ff_00ff));
    assert_eq!(color("id:diff >> text:2 >> nth=1"), Color(0x0000_ffff));
}

#[test]
fn a_floating_bar_can_name_the_diff_scroll_edge() {
    use nsh_core::ScrollEdge;

    #[component]
    fn WithBar() -> impl IntoElement {
        let diff = element_ref();
        view()
            .size_full()
            .child(diff_view().test_id("diff").element_ref(&diff).size_full())
            .child(
                view()
                    .test_id("bar")
                    .absolute()
                    .bottom_0()
                    .scroll_edge_element(Some(diff), ScrollEdge::Bottom)
                    .child(text("Quote")),
            )
    }

    let mut config = EngineConfig::new(nsh_testing::windowed_root::<WithBar>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    let mut app = Headless::start(config).unwrap();
    let edge = Arc::new(Mutex::new(None));
    let observed = edge.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ViewProps { props, .. } = item
                && props.test_id.as_deref() == Some("bar")
            {
                *observed.lock().unwrap() = props.scroll_edge_element;
            }
        }
    });
    see(&mut app, "Quote");
    let edge = edge.lock().unwrap().expect("bar names a scroll view");
    assert_eq!(edge.scroll_view, app.screen().id("id:diff").unwrap());
    assert_eq!(edge.edge, ScrollEdge::Bottom);
}

#[test]
fn hunk_bounds_and_scroll_report_the_same_padded_content_space() {
    let mut app = start(texts("a\nb\nC", "a\nb\nc"));
    see(&mut app, "Moved 0@0,40+800x20");
    app.press("id:marks").unwrap();
    see(&mut app, "Marks 0@0,40+800x20");
    app.press("id:pad").unwrap();
    see(&mut app, "Moved 0@0,130+800x20");
    see(&mut app, "Scrolled 0 0 800 195 400");
    app.press("id:read-offset").unwrap();
    see(&mut app, "Offset 0 0");
    app.press("id:marks").unwrap();
    see(&mut app, "Marks 0@0,130+800x20");
    // Negative padding clamps to zero consistently across layout and reported coordinates.
    app.press("id:pad-neg").unwrap();
    see(&mut app, "Moved 0@0,40+800x20");
    see(&mut app, "Scrolled 0 0 800 60 400");
}

#[test]
fn scroll_navigation_and_file_jump_respect_wrapped_geometry_and_padding() {
    // Multi-file unified patch: file a has a long wrapped line; file b sits
    // below it and has enough trailing lines so jumping to file b does NOT
    // clamp against the bottom of the scroll range.
    #[component]
    fn FileJumpApp() -> impl IntoElement {
        let long = "x".repeat(180);
        let mut patch = format!(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,2 @@\n keep\n-old\n+{long}\n\
diff --git a/b.rs b/b.rs\n--- /dev/null\n+++ b/b.rs\n@@ -0,0 +1,32 @@\n"
        );
        for i in 0..32 {
            patch.push_str(&format!("+b-line-{i}\n"));
        }
        let padding = signal(px(0.0));
        let offset = signal(String::from("-"));
        let scrolled = signal(String::from("-"));
        let hunk = signal(String::from("-"));
        let dv = component_ref::<DiffView>();
        let api = move |f: &dyn Fn(&DiffViewApi)| {
            if let Some(api) = dv.api::<DiffViewApi>() {
                f(&api);
            }
        };
        view()
            .w(px(390.0))
            .h(px(500.0))
            .child(
                view().w(px(390.0)).h(px(200.0)).child(
                    diff_view()
                        .component_ref(&dv)
                        .patch(patch)
                        .layout(DiffLayout::Unified)
                        .soft_wrap(true)
                        .content_inset(move || EdgeInsets {
                            top: padding.get(),
                            bottom: px(40.0),
                            ..EdgeInsets::default()
                        })
                        .on_scroll(move |e: &DiffViewEvent| {
                            if let DiffViewEvent::Scroll(off, content, _) = e {
                                scrolled.set(format!("{} {}", off.y.0, content.height.0));
                            }
                        })
                        .size_full(),
                ),
            )
            .child(text(move || format!("Offset {}", offset.get())))
            .child(text(move || format!("Scrolled {}", scrolled.get())))
            .child(text(move || format!("Hunk {}", hunk.get())))
            .child(
                view()
                    .test_id("pad")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || padding.set(px(90.0))),
            )
            .child(
                view()
                    .test_id("jump-b")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || api(&|a| a.scroll_to_file("b.rs".to_string()))),
            )
            .child(
                view()
                    .test_id("next")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || api(&|a| hunk.set(format!("{:?}", a.next_hunk())))),
            )
            .child(
                view()
                    .test_id("read-offset")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || api(&|a| offset.set(format!("{}", a.scroll_offset().y.0)))),
            )
    }

    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(px(390.0), px(500.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<FileJumpApp>())
    })
    .expect("starts");
    see(&mut app, "b.rs");

    // Jump to b.rs without padding first to read its exact wrapped row top.
    app.press("id:jump-b").unwrap();
    app.wait(std::time::Duration::from_millis(500)).unwrap();
    app.press("id:read-offset").unwrap();
    let unpadded: f32 = app
        .screen()
        .texts()
        .iter()
        .find_map(|t| t.trim().strip_prefix("Offset "))
        .unwrap()
        .parse()
        .unwrap();
    // File a has 5 rows before b.rs (file header, hunk separator, keep, -old,
    // +long). Without wrapping, fixed line_height * 5 would be 100pt; because
    // +long wraps across multiple lines in the 390pt viewport, geometry.top(5)
    // must be strictly greater than 100pt and align b.rs's header to y = 0.
    assert!(
        unpadded > 100.0,
        "wrapped file a (5 rows) must push b.rs past fixed line_height * 5 (100pt), got {unpadded}"
    );
    let b_top_after_jump = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| {
            n.text
                .as_ref()
                .is_some_and(|t| t.text.text.contains("b.rs"))
        })
        .expect("b.rs header")
        .bounds
        .origin
        .y
        .0;
    assert!(
        b_top_after_jump.abs() < 1.0,
        "scrollToFile(b.rs) should align b.rs header with the viewport top (0), got {b_top_after_jump}"
    );

    // Now add 90pt top padding and jump to b.rs again: target must shift by +90pt.
    app.press("id:pad").unwrap();
    app.press("id:jump-b").unwrap();
    app.wait(std::time::Duration::from_millis(500)).unwrap();
    app.press("id:read-offset").unwrap();
    let padded: f32 = app
        .screen()
        .texts()
        .iter()
        .find_map(|t| t.trim().strip_prefix("Offset "))
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        (padded - (unpadded + 90.0)).abs() < 1.0,
        "scrollToFile with 90pt top padding should land at {}, got {}",
        unpadded + 90.0,
        padded
    );
}

#[test]
fn changing_scroll_padding_invalidates_cached_hunk_navigation() {
    // Two hunks separated by enough context lines so hunk 0 is at row 2 (y=40)
    // and hunk 1 is at row 12 (y=240).
    let mut old = String::new();
    let mut new = String::new();
    for i in 0..30 {
        if i == 2 {
            old.push_str("old-a\n");
            new.push_str("new-a\n");
        } else if i == 12 {
            old.push_str("old-b\n");
            new.push_str("new-b\n");
        } else {
            let line = format!("line-{i}\n");
            old.push_str(&line);
            new.push_str(&line);
        }
    }
    let mut app = start(texts(&old, &new));
    app.press("id:expand-all").unwrap();
    // Navigate to hunk 0 (row 2 -> y = 40, content_scroll_y = 40).
    app.press("id:next").unwrap();
    see(&mut app, "Hunk Some(0)");
    app.wait(std::time::Duration::from_millis(500)).unwrap();
    // Now add 90pt top padding without scrolling: hunk 0 moves down from 40 to 130,
    // which is now below the current scroll offset (40). Next hunk should find
    // hunk 0 again from the viewport instead of skipping to hunk 1 from stale nav.
    app.press("id:pad").unwrap();
    app.press("id:next").unwrap();
    see(&mut app, "Hunk Some(0)");
}

#[test]
fn select_line_on_press_selects_code_lines_and_reports_one_based_patch_numbers() {
    #[component]
    fn CodePressApp() -> impl IntoElement {
        let enabled = signal(false);
        let layout = signal(DiffLayout::Unified);
        let pressed = signal(String::from("-"));
        let selected = signal(String::from("-"));
        let patch = concat!(
            "--- a/demo.rs\n",
            "+++ b/demo.rs\n",
            "@@ -10,3 +42,3 @@\n",
            " ctx-line\n",
            "-old-line\n",
            "+new-line\n",
            " tail-line\n",
        );
        view()
            .w(px(800.0))
            .h(px(600.0))
            .child(
                view().w(px(800.0)).h(px(240.0)).child(
                    diff_view()
                        .patch(patch)
                        .layout(move || layout.get())
                        .select_line_on_press(move || enabled.get())
                        .on_line_number_press(move |l: &nsh_base::DiffLine| {
                            pressed.set(format!("{:?} {} #{}", l.side, l.line, l.number));
                        })
                        .on_line_selection_change(move |r: &Option<DiffLineRange>| {
                            selected.set(range_text(*r));
                        })
                        .size_full(),
                ),
            )
            .child(text(move || format!("Pressed {}", pressed.get())))
            .child(text(move || format!("Selected {}", selected.get())))
            .child(
                view()
                    .test_id("enable")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || enabled.set(true)),
            )
            .child(
                view()
                    .test_id("split")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || layout.set(DiffLayout::Split)),
            )
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(600.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<CodePressApp>())
    };
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "old-line");

    // Disabled by default: code rows are not pressable and do not select or emit.
    assert!(
        app.press("text:new-line").is_err(),
        "code rows should not be pressable when select_line_on_press is false"
    );
    see(&mut app, "Pressed -");
    see(&mut app, "Selected -");

    // Gutter press still reports 1-based line number with patch offset.
    app.press("text:43").unwrap();
    see(&mut app, "Pressed New 1 #43");
    see(&mut app, "Selected New 1-1");

    // Enable selectLineOnPress in unified layout:
    // deleted line -> Old, added & context lines -> New.
    app.press("id:enable").unwrap();
    app.press("text:old-line").unwrap();
    see(&mut app, "Pressed Old 1 #11");
    see(&mut app, "Selected Old 1-1");

    app.press("text:new-line").unwrap();
    see(&mut app, "Pressed New 1 #43");
    see(&mut app, "Selected New 1-1");

    app.press("text:ctx-line").unwrap();
    see(&mut app, "Pressed New 0 #42");
    see(&mut app, "Selected New 0-0");

    // In split layout each column selects its own side.
    app.press("id:split").unwrap();
    see(&mut app, "old-line");
    app.press("text:old-line").unwrap();
    see(&mut app, "Pressed Old 1 #11");
    see(&mut app, "Selected Old 1-1");

    app.press("text:new-line").unwrap();
    see(&mut app, "Pressed New 1 #43");
    see(&mut app, "Selected New 1-1");
}

#[cfg(target_pointer_width = "64")]
#[test]
fn line_number_press_does_not_truncate_large_patch_line_numbers() {
    #[component]
    fn LargePatchApp() -> impl IntoElement {
        let pressed = signal(String::from("-"));
        let patch = concat!(
            "--- a/big.rs\n",
            "+++ b/big.rs\n",
            "@@ -4294967296,1 +42,1 @@\n",
            "-huge-old\n",
            "+small-new\n",
        );
        view()
            .w(px(800.0))
            .h(px(300.0))
            .child(
                view().w(px(800.0)).h(px(200.0)).child(
                    diff_view()
                        .patch(patch)
                        .layout(DiffLayout::Unified)
                        .select_line_on_press(true)
                        .on_line_number_press(move |l: &nsh_base::DiffLine| {
                            pressed.set(format!("{:?} {} #{}", l.side, l.line, l.number));
                        })
                        .size_full(),
                ),
            )
            .child(text(move || format!("Pressed {}", pressed.get())))
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(300.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<LargePatchApp>())
    };
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "huge-old");
    app.press("text:huge-old").unwrap();
    see(&mut app, "Pressed Old 0 #4294967296");
}

/// Highlighted inline segments (runs carrying a `TextBackground`) of the line
/// whose full text equals `line`, or `None` when no such line is mounted.
fn highlighted_segments(screen: &Screen, line: &str) -> Option<Vec<String>> {
    let text = screen.layout_nodes().into_iter().find_map(|node| {
        if node.hidden {
            return None;
        }
        let text = node.text?.text;
        (text.text == line).then_some(text)
    })?;
    Some(
        text.spans
            .iter()
            .filter(|span| span.style.background.is_some())
            .map(|span| text.text[span.start as usize..span.end as usize].to_string())
            .collect(),
    )
}

#[test]
fn changing_inline_mode_invalidates_cached_inline_highlights() {
    // Keep changed tokens below `MOSTLY_CHANGED` (70% of the line) so word and
    // word-alt highlights are not suppressed by the whole-line fallback.
    const OLD_WORD: &str = "let value = foobar;";
    const NEW_WORD: &str = "let value = foobaz;";
    const OLD_PHRASE: &str = "the quick brown fox jumps";
    const NEW_PHRASE: &str = "the slow red fox jumps";

    #[component]
    fn InlineModeApp() -> impl IntoElement {
        let mode = signal(DiffInline::Word);
        let layout = signal(DiffLayout::Split);
        let old = format!("{OLD_WORD}\ncontext\n{OLD_PHRASE}\n");
        let new = format!("{NEW_WORD}\ncontext\n{NEW_PHRASE}\n");
        let mode_button = move |id: &str, next: DiffInline| {
            view()
                .test_id(id)
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || mode.set(next))
        };
        view()
            .w(px(800.0))
            .h(px(400.0))
            .child(
                view().w(px(800.0)).h(px(200.0)).child(
                    diff_view()
                        .old_value(old)
                        .new_value(new)
                        .layout(move || layout.get())
                        .inline(move || mode.get())
                        .size_full(),
                ),
            )
            .child(text(move || {
                format!("State {:?} {:?}", layout.get(), mode.get())
            }))
            .child(
                view()
                    .flex_row()
                    .child(mode_button("mode-word", DiffInline::Word))
                    .child(mode_button("mode-word-alt", DiffInline::WordAlt))
                    .child(mode_button("mode-char", DiffInline::Char))
                    .child(mode_button("mode-none", DiffInline::None))
                    .child(
                        view()
                            .test_id("layout-unified")
                            .w(px(20.0))
                            .h(px(20.0))
                            .on_press(move || layout.set(DiffLayout::Unified)),
                    ),
            )
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(400.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<InlineModeApp>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "State Split Word");
    see(&mut app, NEW_WORD);
    see(&mut app, NEW_PHRASE);

    let highlights = |app: &Headless, line: &str| {
        highlighted_segments(app.screen(), line)
            .unwrap_or_else(|| panic!("line `{line}` not found"))
    };

    // Initial Word mode highlights whole changed words.
    assert_eq!(highlights(&app, OLD_WORD), ["foobar"]);
    assert_eq!(highlights(&app, NEW_WORD), ["foobaz"]);
    assert_eq!(highlights(&app, OLD_PHRASE), ["quick", "brown"]);
    assert_eq!(highlights(&app, NEW_PHRASE), ["slow", "red"]);

    // Switching Word -> Char refreshes cached ranges to the changed characters.
    app.press("id:mode-char").unwrap();
    see(&mut app, "State Split Char");
    assert_eq!(highlights(&app, OLD_WORD), ["r"]);
    assert_eq!(highlights(&app, NEW_WORD), ["z"]);

    // Switching Char -> None clears inline highlights.
    app.press("id:mode-none").unwrap();
    see(&mut app, "State Split None");
    assert!(highlights(&app, OLD_WORD).is_empty());
    assert!(highlights(&app, NEW_WORD).is_empty());
    assert!(highlights(&app, OLD_PHRASE).is_empty());
    assert!(highlights(&app, NEW_PHRASE).is_empty());

    // Switching None -> Word restores whole-word highlights.
    app.press("id:mode-word").unwrap();
    see(&mut app, "State Split Word");
    assert_eq!(highlights(&app, OLD_WORD), ["foobar"]);
    assert_eq!(highlights(&app, NEW_WORD), ["foobaz"]);
    assert_eq!(highlights(&app, OLD_PHRASE), ["quick", "brown"]);
    assert_eq!(highlights(&app, NEW_PHRASE), ["slow", "red"]);

    // Switching Word -> None -> Char must not reuse stale Word ranges.
    app.press("id:mode-none").unwrap();
    see(&mut app, "State Split None");
    assert!(highlights(&app, OLD_WORD).is_empty());
    app.press("id:mode-char").unwrap();
    see(&mut app, "State Split Char");
    assert_eq!(highlights(&app, OLD_WORD), ["r"]);
    assert_eq!(highlights(&app, NEW_WORD), ["z"]);

    // Switching Char -> WordAlt joins adjacent changed words, then WordAlt ->
    // Char -> Word refreshes cleanly through both modes.
    app.press("id:mode-word-alt").unwrap();
    see(&mut app, "State Split WordAlt");
    assert_eq!(highlights(&app, OLD_WORD), ["foobar"]);
    assert_eq!(highlights(&app, NEW_WORD), ["foobaz"]);
    assert_eq!(highlights(&app, OLD_PHRASE), ["quick brown"]);
    assert_eq!(highlights(&app, NEW_PHRASE), ["slow red"]);

    app.press("id:mode-char").unwrap();
    see(&mut app, "State Split Char");
    assert_eq!(highlights(&app, OLD_WORD), ["r"]);
    assert_eq!(highlights(&app, NEW_WORD), ["z"]);

    app.press("id:mode-word").unwrap();
    see(&mut app, "State Split Word");
    assert_eq!(highlights(&app, OLD_WORD), ["foobar"]);
    assert_eq!(highlights(&app, NEW_WORD), ["foobaz"]);
    assert_eq!(highlights(&app, OLD_PHRASE), ["quick", "brown"]);
    assert_eq!(highlights(&app, NEW_PHRASE), ["slow", "red"]);

    // Unified rows pair deleted/added lines and share the same cache invalidation.
    app.press("id:layout-unified").unwrap();
    see(&mut app, "State Unified Word");
    assert_eq!(highlights(&app, OLD_WORD), ["foobar"]);
    assert_eq!(highlights(&app, NEW_WORD), ["foobaz"]);

    app.press("id:mode-char").unwrap();
    see(&mut app, "State Unified Char");
    assert_eq!(highlights(&app, OLD_WORD), ["r"]);
    assert_eq!(highlights(&app, NEW_WORD), ["z"]);

    app.press("id:mode-none").unwrap();
    see(&mut app, "State Unified None");
    assert!(highlights(&app, OLD_WORD).is_empty());
    assert!(highlights(&app, NEW_WORD).is_empty());

    app.press("id:mode-word").unwrap();
    see(&mut app, "State Unified Word");
    assert_eq!(highlights(&app, OLD_WORD), ["foobar"]);
    assert_eq!(highlights(&app, NEW_WORD), ["foobaz"]);
}

/// The runs of the line whose full text equals `line`, each with its text and
/// its color, or `None` when no such line is mounted.
fn syntax_runs(screen: &Screen, line: &str) -> Option<Vec<(String, String)>> {
    let text = screen.layout_nodes().into_iter().find_map(|node| {
        if node.hidden {
            return None;
        }
        let text = node.text?.text;
        (text.text == line).then_some(text)
    })?;
    Some(
        text.spans
            .iter()
            .map(|span| {
                (
                    text.text[span.start as usize..span.end as usize].to_string(),
                    format!("{:?}", span.style.color),
                )
            })
            .collect(),
    )
}

/// How many colors the runs of a line have: one for plain text.
fn distinct_colors(runs: &[(String, String)]) -> usize {
    runs.iter()
        .map(|(_, color)| color.as_str())
        .collect::<std::collections::BTreeSet<_>>()
        .len()
}

#[test]
fn syntax_colors_follow_a_switch_between_a_patch_and_two_texts_with_a_language() {
    // One line changed, the same in the patch, in Rust and in Python. Each
    // step waits for the line to show its colors again after the switch, and
    // for the gutter to show the line number of its view: 1 for the texts, 7
    // for the patch, whose hunk starts at line 7.
    const OLD: &str = "fn main() { let value = 1; }\n";
    const NEW: &str = "fn main() { let value = 2; }\n";
    const PATCH: &str = "--- a/main.rs\n+++ b/main.rs\n@@ -7 +7 @@\n-fn main() { let value = 1; }\n+fn main() { let value = 2; }\n";
    const ADDED: &str = "fn main() { let value = 2; }";

    #[component]
    fn SwitchApp() -> impl IntoElement {
        // 0: texts (Rust), 1: patch (Rust), 2: texts (Python), 3: patch
        // (Python), 4: texts (Rust again).
        let step = signal(0usize);
        let texts = move || step.get().is_multiple_of(2);
        let rust = move || matches!(step.get(), 0 | 1 | 4);
        view()
            .w(px(800.0))
            .h(px(400.0))
            .child(
                view().w(px(800.0)).h(px(300.0)).child(
                    diff_view()
                        .layout(DiffLayout::Unified)
                        .old_value(move || texts().then(|| SharedString::from(OLD)))
                        .new_value(move || texts().then(|| SharedString::from(NEW)))
                        .patch(move || (!texts()).then(|| SharedString::from(PATCH)))
                        .language(move || {
                            Some(SharedString::from(if rust() { "rs" } else { "py" }))
                        })
                        .size_full(),
                ),
            )
            .child(text(move || format!("Step {}", step.get())))
            .child(
                view()
                    .test_id("next")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || step.update(|s| *s += 1)),
            )
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(400.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<SwitchApp>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let mut shown = Vec::new();
    for step in 0usize..5 {
        if step > 0 {
            app.press("id:next").unwrap();
        }
        see(&mut app, &format!("Step {step}"));
        // Odd steps show the patch; a view that kept the texts shows line 1.
        let number = if step.is_multiple_of(2) { "1" } else { "7" };
        app.wait_until(
            &format!("step {step} colors the changed line and shows line {number}"),
            Duration::from_secs(5),
            |s| {
                syntax_runs(s, ADDED).is_some_and(|runs| distinct_colors(&runs) >= 2)
                    && s.texts().iter().any(|t| t.trim() == number)
            },
        )
        .unwrap();
        shown.push(syntax_runs(app.screen(), ADDED).unwrap());
    }
    // A patch colors its lines as its texts do, and a language change colors
    // them as that language does.
    assert_eq!(
        shown[1], shown[0],
        "a patch colors the line as its texts do"
    );
    assert_eq!(
        shown[4], shown[0],
        "switching back to Rust colors it as before"
    );
    assert_eq!(shown[3], shown[2], "a patch colors Python as its texts do");
    assert_ne!(
        shown[2], shown[0],
        "Python colors the line differently from Rust"
    );
}

/// A scroll the ref asks for once the view mounts, before its first layout
/// (an app's effect on the ref), applies once the view has a size, as the
/// same call made later does: `scrollToFile` and `goToHunk` alike, with
/// soft wrap changing the rows' heights at that layout.
#[test]
fn a_scroll_asked_before_the_first_layout_applies_once_laid_out() {
    #[derive(Clone, PartialEq, Props)]
    struct EarlyProps {
        /// 0: `scrollToFile("d.txt")`, 1: `goToHunk(3)`.
        call: u32,
        /// The call is made as the view mounts, else only on a press.
        early: bool,
    }

    #[component]
    fn Early(props: EarlyProps) -> impl IntoElement {
        let long = "x".repeat(180);
        let mut patch = String::new();
        for name in ["a", "b", "c", "d"] {
            patch.push_str(&format!(
                "diff --git a/{name}.txt b/{name}.txt\n--- a/{name}.txt\n+++ b/{name}.txt\n@@ -1,1 +1,30 @@\n-{long}\n"
            ));
            for i in 0..30 {
                patch.push_str(&format!("+{name}-line-{i}\n"));
            }
        }
        let offset = signal(String::from("-"));
        let dv = component_ref::<DiffView>();
        let call = props.call;
        let jump = move || {
            let Some(api) = dv.api::<DiffViewApi>() else {
                return;
            };
            match call {
                0 => api.scroll_to_file("d.txt".to_string()),
                _ => api.go_to_hunk(3),
            }
        };
        if props.early {
            nsh_core::element::after_render(jump);
        }
        view()
            .w(px(390.0))
            .h(px(260.0))
            .child(text(move || format!("Offset {}", offset.get())))
            .child(
                view()
                    .test_id("read")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || {
                        if let Some(api) = dv.api::<DiffViewApi>() {
                            offset.set(format!("{}", api.scroll_offset().y.0));
                        }
                    }),
            )
            .child(
                view()
                    .test_id("jump")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(jump),
            )
            .child(
                view().w(px(390.0)).h(px(200.0)).child(
                    diff_view()
                        .component_ref(&dv)
                        .patch(patch)
                        .layout(DiffLayout::Unified)
                        .soft_wrap(true)
                        .size_full(),
                ),
            )
    }

    let start = |call: u32, early: bool| {
        let mut app = Headless::start(EngineConfig {
            viewport: Size::new(px(390.0), px(260.0)),
            ..EngineConfig::new(nsh_testing::windowed_root_with::<Early>(move || {
                EarlyProps { call, early }
            }))
        })
        .expect("starts");
        see(&mut app, "Offset -");
        app.wait(std::time::Duration::from_millis(600)).unwrap();
        app
    };
    let read = |app: &mut Headless| -> f32 {
        app.press("id:read").unwrap();
        app.screen()
            .texts()
            .iter()
            .find_map(|t| t.trim().strip_prefix("Offset ")?.parse().ok())
            .expect("the offset reads")
    };

    for call in 0..2u32 {
        // Where the same jump made after layout goes.
        let mut late = start(call, false);
        assert_eq!(read(&mut late), 0.0);
        late.press("id:jump").unwrap();
        late.wait(std::time::Duration::from_millis(600)).unwrap();
        let expected = read(&mut late);
        assert!(expected > 0.0, "call {call}: the late jump scrolled");

        let mut app = start(call, true);
        let y = read(&mut app);
        assert!(
            (y - expected).abs() < 1.0,
            "call {call}: the early jump went where the late one does ({expected}), got {y}"
        );
    }
}

/// Without a height from the app, the view is as tall as its rows plus the
/// content inset, up to its `max-h-*`, then scrolls: the scroll's viewport
/// is the view's height.
#[test]
fn a_content_sized_view_is_as_tall_as_its_rows_up_to_its_max_height() {
    // Three rows of 20, the view as tall.
    let short = HarnessProps {
        frame: Frame::Capped,
        ..texts("a\nb\nC", "a\nb\nc")
    };
    let mut app = start(short);
    see(&mut app, "Scrolled 0 0 800 60 60");
    // Without a `max-h-*` too.
    let mut app = start(HarnessProps {
        frame: Frame::Content,
        ..texts("a\nb\nC", "a\nb\nc")
    });
    see(&mut app, "Scrolled 0 0 800 60 60");
    // 17 rows of 20 fit under 384; every line shown (1200) does not: the
    // view stops at 384 and its rows scroll.
    let mut app = start(HarnessProps {
        frame: Frame::Capped,
        ..two_far_changes()
    });
    see(&mut app, "Scrolled 0 0 800 340 340");
    app.press("id:expand-all").unwrap();
    see(&mut app, "Scrolled 0 0 800 1200 384");
    app.scroll("id:diff", px(100.0)).unwrap();
    see(&mut app, "Scrolled 0 100 800 1200 384");
}

/// A height the app gives (`h-64`, `flex-1`, stretching in a row) sizes the
/// view as it did before: the rows do not.
#[test]
fn a_given_height_sizes_the_view_as_before() {
    for (frame, viewport) in [
        (Frame::Height, 256),
        (Frame::FlexOne, 300),
        (Frame::Row, 300),
    ] {
        let mut app = start(HarnessProps {
            frame,
            ..two_far_changes()
        });
        see(&mut app, &format!("Scrolled 0 0 800 340 {viewport}"));
        // Taller rows leave it be.
        app.press("id:expand-all").unwrap();
        see(&mut app, &format!("Scrolled 0 0 800 1200 {viewport}"));
    }
}

/// The content inset is part of the content-sized height: the scroll's
/// content is its viewport, so there is nothing to scroll.
#[test]
fn a_content_sized_view_with_a_content_inset_has_no_stray_scroll_range() {
    let mut app = start(HarnessProps {
        frame: Frame::Content,
        ..texts("a\nb\nC", "a\nb\nc")
    });
    see(&mut app, "Scrolled 0 0 800 60 60");
    // 90 above and 45 below the 60 of rows.
    app.press("id:pad").unwrap();
    see(&mut app, "Scrolled 0 0 800 195 195");
    // A negative inset counts as none.
    app.press("id:pad-neg").unwrap();
    see(&mut app, "Scrolled 0 0 800 60 60");
}

/// A wrapped line's parts are texts that continue one another: a copy
/// gives the line whole, the whitespace the line broke at included.
#[test]
fn a_copy_across_a_soft_wrap_keeps_the_whitespace_it_broke_at() {
    let line = "alter table events alter column created_at set data type timestamp with time zone \
                DEFAULT now() not null, add column updated_at timestamp with time zone DEFAULT \
                now() not null, add column deleted_at timestamp with time zone DEFAULT null";
    let patch = format!("--- a/s.sql\n+++ b/s.sql\n@@ -1,0 +1 @@\n+{line}\n");
    let mut app = start(HarnessProps {
        patch: Some(patch),
        soft_wrap: true,
        report_copy: true,
        ..texts("", "")
    });
    see(
        &mut app,
        "data type timestamp with time zone DEFAULT now() ",
    );
    // From the middle of the first part down past the last.
    app.drag(
        "text:alter table events alter column created_at set ",
        point(px(700.0), px(100.0)),
        Default::default(),
    )
    .unwrap();
    // The copy starts inside the first part and runs to the line's end:
    // the line's own characters, the spaces at the breaks among them.
    let from = line.find("er column created_at").unwrap();
    see(&mut app, &format!("Copied {:?}", &line[from..]));
}

// ---- D0: what opening and switching a patch costs, headless ----

/// Line `k` of hunk `hunk` of [`bench_patch`].
fn bench_line(hunk: usize, k: usize) -> String {
    format!(
        "        let v{} = self.load{}(&mut tx, id, Kind::K{}); // {}",
        (hunk + k) % 16,
        (hunk * 3 + k) % 16,
        (hunk + k * 7) % 16,
        k * 31 + hunk
    )
}

/// A patch of `hunks` hunks of 100 lines each: in every ten lines a `-`
/// pair and a `+` triple.
fn bench_patch(hunks: usize) -> String {
    bench_patch_from(0, hunks)
}

/// [`bench_patch`] with other lines, for another file: from the hunk
/// numbered `first` on in the lines' text.
fn bench_patch_from(first: usize, hunks: usize) -> String {
    bench_hunks(first, hunks, 100)
}

/// `hunks` hunks of `lines` lines each, the first of them the one numbered
/// `first` in the lines' text.
fn bench_hunks(first: usize, hunks: usize, lines: usize) -> String {
    let mut out = String::new();
    for hunk in 0..hunks {
        let start = 1 + hunk * 160;
        let (mut old, mut new) = (0, 0);
        let mut body = String::new();
        for k in 0..lines {
            let line = bench_line(first + hunk, k);
            match k % 10 {
                3 | 4 => {
                    body.push('-');
                    old += 1;
                }
                5..=7 => {
                    body.push('+');
                    new += 1;
                }
                _ => {
                    body.push(' ');
                    old += 1;
                    new += 1;
                }
            }
            body.push_str(&line);
            body.push('\n');
        }
        out.push_str(&format!(
            "@@ -{start},{old} +{start},{new} @@ impl Settlement {{\n"
        ));
        out.push_str(&body);
    }
    out
}

/// What the bench shows: a new view per open, or one view whose patch
/// changes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BenchMode {
    Open,
    Switch,
    /// A new view per open, of a 50-line patch.
    Tiny,
    /// One view whose patch changes between two long files, no row alike.
    Files,
}

thread_local! {
    static BENCH_MODE: std::cell::Cell<BenchMode> = const { std::cell::Cell::new(BenchMode::Open) };
}

static BENCH_SMALL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| bench_patch(1));
static BENCH_MEDIUM: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| bench_patch(30));
static BENCH_HUGE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| bench_patch(50));
static BENCH_TINY: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| bench_hunks(0, 1, 50));
static BENCH_OTHER: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| bench_patch_from(100, 30));

/// One view whose `patch` follows `big`: `on` while it holds, else `off`.
fn switching(
    big: impl Fn() -> bool + 'static,
    on: &'static std::sync::LazyLock<String>,
    off: &'static std::sync::LazyLock<String>,
) -> AnyElement {
    diff_view()
        .layout(DiffLayout::Unified)
        .size_full()
        .patch(move || SharedString::from(String::clone(if big() { on } else { off })))
        .into_element()
}

/// Each press moves on one step: the odd steps show the big patch. Open
/// mode wraps the view one level deeper for the big patch, so the tree
/// changes shape and the view is made again instead of patched.
#[component]
fn DiffBench() -> impl IntoElement {
    let step = signal(0usize);
    let big = move || step.get() % 2 == 1;
    let shown = match BENCH_MODE.get() {
        BenchMode::Open => dynamic(move || {
            if big() {
                view().size_full().child(
                    view().size_full().child(
                        diff_view()
                            .layout(DiffLayout::Unified)
                            .size_full()
                            .patch(BENCH_HUGE.clone()),
                    ),
                )
            } else {
                view().size_full().child(
                    diff_view()
                        .layout(DiffLayout::Unified)
                        .size_full()
                        .patch(BENCH_SMALL.clone()),
                )
            }
        }),
        BenchMode::Tiny => dynamic(move || {
            if big() {
                view().size_full().child(
                    view().size_full().child(
                        diff_view()
                            .layout(DiffLayout::Unified)
                            .size_full()
                            .patch(BENCH_TINY.clone()),
                    ),
                )
            } else {
                view().size_full().child(
                    diff_view()
                        .layout(DiffLayout::Unified)
                        .size_full()
                        .patch(BENCH_TINY.clone()),
                )
            }
        }),
        BenchMode::Files => switching(big, &BENCH_MEDIUM, &BENCH_OTHER),
        BenchMode::Switch => switching(big, &BENCH_MEDIUM, &BENCH_SMALL),
    };
    view()
        .size_full()
        .on_press(move || step.update(|n| *n += 1))
        .child(shown)
}

/// Delivers the frames that tasks wait for, committing after each, until
/// none is awaited (a few at most). Returns the mount items those commits
/// sent.
fn pump_frames(
    core: &mut nsh_core::Core<nsh_core::ApproxTextEngine>,
    phases: &mut Vec<nsh_core::CommitPhases>,
) -> u64 {
    let before = core.work_counts();
    for _ in 0..8 {
        // What the tasks that a frame woke changed is committed too, before
        // the next look at what waits.
        core.run_component_tasks();
        pump_timed(core, phases);
        if !core.wants_frame() {
            break;
        }
        core.run_frame(Instant::now());
    }
    core.work_counts().since(before).mount_items
}

/// Commits until none comes, as `pump` does, timing each commit and its
/// phases. Returns the first commit's time and its work, and the phases of
/// each commit that changed something.
fn pump_timed(
    core: &mut nsh_core::Core<nsh_core::ApproxTextEngine>,
    phases: &mut Vec<nsh_core::CommitPhases>,
) -> Option<(Duration, nsh_core::WorkCounts)> {
    let mut events = Vec::new();
    let mut first = None;
    loop {
        let start = Instant::now();
        let counts = core.work_counts();
        let batch = core.commit();
        if batch.is_some() {
            first.get_or_insert((start.elapsed(), core.work_counts().since(counts)));
            phases.push(core.take_commit_phases());
        }
        core.take_events(&mut events);
        if events.is_empty() {
            return first;
        }
        deliver(core, &mut events);
    }
}

/// Hands the app's components the events `take_events` gave.
fn deliver(
    core: &mut nsh_core::Core<nsh_core::ApproxTextEngine>,
    events: &mut Vec<nsh_core::element::JsEvent>,
) {
    for event in events.drain(..) {
        match event {
            nsh_core::element::JsEvent::Event(id, kind, payload) => {
                core.component_event(id, kind, &payload);
            }
            nsh_core::element::JsEvent::LayoutListener {
                host,
                id,
                listener,
                frame,
            } => core.component_layout(host, id, &listener, frame),
            _ => {}
        }
    }
}

/// `cargo test --release -p nsh-base --test base bench_diff_open_and_switch
/// -- --ignored --nocapture`: a unified DiffView in a 1280 x 820 headless
/// core, with content culling. The open mode opens the 5000-line patch from
/// the 100-line one 15 times (a new view each time), the switch mode swaps
/// the patch of one view between the 100-line and the 3000-line one 20
/// times. Each press prints its time to the last commit, the first
/// commit's time, the work its commits did (`WorkCounts`) and each
/// commit's phases (`CommitPhases`). Each direction's median prints last.
#[test]
#[ignore = "a benchmark; run it in release with --ignored --nocapture"]
fn bench_diff_open_and_switch() {
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    for (mode, presses) in [
        (BenchMode::Open, 30usize),
        (BenchMode::Switch, 20),
        (BenchMode::Tiny, 20),
        (BenchMode::Files, 20),
    ] {
        let name = match mode {
            BenchMode::Open => "open",
            BenchMode::Switch => "switch",
            BenchMode::Tiny => "open50",
            BenchMode::Files => "files",
        };
        BENCH_MODE.set(mode);
        let mut core =
            nsh_core::Core::new(nsh_core::ApproxTextEngine, Size::new(px(1280.0), px(820.0)));
        core.mount_root(&nsh_testing::windowed_root::<DiffBench>());
        let first = core.commit().expect("the first frame");
        let host = first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child,
                    ..
                } => Some(*child),
                _ => None,
            })
            .expect("the root's host");
        pump_timed(&mut core, &mut Vec::new());
        pump_frames(&mut core, &mut Vec::new());
        core.set_phase_timing(true);
        println!(
            "{name}: press | to last commit ms | first commit ms | commits | mount items | layouts | text measures"
        );
        let (mut to_big, mut to_small) = (Vec::new(), Vec::new());
        for press in 0..presses {
            let before = core.work_counts();
            let mut phases = Vec::new();
            let start = Instant::now();
            assert!(core.component_event(
                host,
                nsh_core::EventKind::Press,
                &nsh_core::EventPayload::None
            ));
            let (first_time, first) = pump_timed(&mut core, &mut phases)
                .expect("the press's first commit sent no mount items");
            pump_frames(&mut core, &mut phases);
            let wall = start.elapsed();
            let work = core.work_counts().since(before);
            let to = if press.is_multiple_of(2) {
                "to big"
            } else {
                "to small"
            };
            println!(
                "{press:>3} {to:<9} {:>9.3} | {:>8.3} | {:>3} | {:>6} | {:>6} | {:>6}",
                ms(wall),
                ms(first_time),
                work.commits,
                work.mount_items,
                work.layouts,
                work.text_measures,
            );
            println!(
                "      first commit: mount items {} layouts {} | open total: mount items {} layouts {}",
                first.mount_items, first.layouts, work.mount_items, work.layouts,
            );
            for (j, p) in phases.iter().enumerate() {
                println!(
                    "      commit {j}: apply {:.3} components {:.3} flush {:.3} layout {:.3} cull {:.3} lists {:.3} text {:.3} commands {:.3} mount {:.3}",
                    ms(p.apply),
                    ms(p.components),
                    ms(p.flush),
                    ms(p.layout),
                    ms(p.cull),
                    ms(p.lists),
                    ms(p.text),
                    ms(p.commands),
                    ms(p.mount),
                );
            }
            if press.is_multiple_of(2) {
                to_big.push(wall);
            } else {
                to_small.push(wall);
            }
        }
        let median = |mut v: Vec<Duration>| {
            v.sort();
            v.get(v.len() / 2).map_or(0.0, |d| ms(*d))
        };
        println!(
            "median ms: {name} to big {:.3} | to small {:.3}",
            median(to_big),
            median(to_small),
        );
    }
}

/// `cargo test --release -p nsh-base --test base bench_diff_scroll --
/// --ignored --nocapture`: the 5000-line patch in a unified view of 400
/// points, scrolled down 250 points 30 times. Each step prints its time,
/// until the app is quiet again, and the work it did (`WorkCounts`).
#[test]
#[ignore = "a benchmark; run it in release with --ignored --nocapture"]
fn bench_diff_scroll() {
    let mut app = start(HarnessProps {
        patch: Some(bench_patch(50)),
        layout: DiffLayout::Unified,
        ..texts("", "")
    });
    println!("scroll: step | ms | commits | mount items | layouts | text measures");
    for step in 0..30 {
        let before = app.work_counts().unwrap();
        let start = Instant::now();
        app.scroll("id:diff", px(250.0)).unwrap();
        let wall = start.elapsed().as_secs_f64() * 1e3;
        let work = app.work_counts().unwrap().since(before);
        println!(
            "{step:>3} {wall:>9.3} | {:>3} | {:>6} | {:>6} | {:>6}",
            work.commits, work.mount_items, work.layouts, work.text_measures,
        );
    }
}

/// A patch adding a file of 260 lines: one hunk, a row each.
fn new_file_patch() -> String {
    let mut patch =
        String::from("diff --git a/a.ts b/a.ts\nnew file mode 100644\n--- /dev/null\n+++ b/a.ts\n");
    patch.push_str("@@ -0,0 +1,260 @@\n");
    for i in 1..=260 {
        patch.push_str(&format!("+export const value{i} = {i};\n"));
    }
    patch
}

#[component]
fn NewFile() -> impl IntoElement {
    diff_view()
        .patch(new_file_patch())
        .layout(DiffLayout::Split)
        .soft_wrap(true)
        .size_full()
}

/// The rows a long diff makes as it scrolls are lazy rows of the core,
/// placed absolutely where their lines go: scrolled far down with the
/// app's scroll views culling their content (as apps run, unlike tests),
/// the gutter numbers every line it shows, with no run of lines left
/// without its number.
#[test]
fn a_culled_diff_numbers_every_line_it_scrolls_to() {
    use std::collections::HashMap;

    use nsh_core::NodeId;

    let mut core = nsh_core::Core::new(nsh_core::ApproxTextEngine, Size::new(px(800.), px(400.)));
    core.set_content_culling(true);
    core.mount_root(&nsh_core::element::Root::of::<NewFile>());
    let mut texts: HashMap<NodeId, String> = HashMap::new();
    let mut contents: HashMap<NodeId, f32> = HashMap::new();
    let mut frames: HashMap<NodeId, f32> = HashMap::new();
    let mut settle = |core: &mut nsh_core::Core<nsh_core::ApproxTextEngine>| {
        while let Some(batch) = core.commit() {
            for item in &batch.items {
                match item {
                    MountItem::Text { id, text, .. } => {
                        texts.insert(*id, text.text.clone());
                    }
                    MountItem::Delete { id } => {
                        texts.remove(id);
                    }
                    MountItem::ScrollContent { id, size } => {
                        contents.insert(*id, size.height.0);
                    }
                    MountItem::Frame { id, frame } => {
                        frames.insert(*id, frame.size.height.0);
                    }
                    _ => {}
                }
            }
        }
        let numbers = |texts: &HashMap<NodeId, String>| {
            let mut numbers: Vec<u32> = texts.values().filter_map(|t| t.parse().ok()).collect();
            numbers.sort_unstable();
            numbers.dedup();
            numbers
        };
        // Each scroll view with how far its content reaches past its frame:
        // the sides' horizontal ones are as high as their rows.
        let overflow: Vec<(NodeId, f32)> = contents
            .iter()
            .map(|(&id, &content)| (id, content - frames.get(&id).copied().unwrap_or(content)))
            .collect();
        (numbers(&texts), overflow)
    };
    let (_, overflow) = settle(&mut core);
    // The vertical scroll view: the one whose rows reach furthest past it.
    let (vscroll, height) = overflow
        .into_iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .expect("a scroll view");
    assert!(
        height > 3_000.0,
        "{height} points of rows past the viewport"
    );
    let mut numbers = Vec::new();
    for step in 1..=12 {
        let y = (step as f32 * 300.0).min(height);
        // As a platform does: the offset, then the scroll view's event.
        core.set_scroll_offset(vscroll, point(px(0.), px(y)), u32::MAX);
        core.component_event(
            vscroll,
            nsh_core::EventKind::Scroll,
            &nsh_core::EventPayload::Scroll(point(px(0.), px(y))),
        );
        numbers = settle(&mut core).0;
    }
    let (first, last) = (numbers[0], *numbers.last().unwrap());
    assert!(last >= 150, "the gutter shows lines {first} to {last}");
    assert_eq!(
        numbers,
        (first..=last).collect::<Vec<_>>(),
        "every line between {first} and {last} has its number"
    );
}
