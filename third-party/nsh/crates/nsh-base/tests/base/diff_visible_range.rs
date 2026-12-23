//! `DiffView`'s lines in view: `onVisibleRangeChange` reports the lines
//! of each side the viewport shows, as runs of consecutive lines (a
//! patch's counted in their files), once laid out and again when a scroll,
//! a resize, a layout switch, new texts, an expansion or a collapse, or an
//! annotation's height changes them, never twice for the same lines; the
//! ref's `visibleRange()` gives the same.

use std::time::Duration;

use nsh_base::{
    DiffAnnotation, DiffLayout, DiffView, DiffViewApi, DiffViewEvent, DiffVisibleLines,
    DiffVisibleRange, diff_view,
};
use nsh_core::{Size, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::{Headless, Screen};

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    old: String,
    new: String,
    patch: Option<String>,
    annotations: Vec<DiffAnnotation>,
}

fn texts(old: &str, new: &str) -> HarnessProps {
    HarnessProps {
        old: old.into(),
        new: new.into(),
        patch: None,
        annotations: Vec::new(),
    }
}

/// `line 1` to `line <count>`, a line each.
fn numbered(count: usize) -> Vec<String> {
    (1..=count).map(|i| format!("line {i}")).collect()
}

/// A hundred lines, those at `changed` (from 0) changed.
fn changed(changed: impl Fn(usize) -> bool) -> (String, String) {
    let old = numbered(100);
    let new: Vec<String> = old
        .iter()
        .enumerate()
        .map(|(i, l)| {
            if changed(i) {
                format!("{l} changed")
            } else {
                l.clone()
            }
        })
        .collect();
    (old.join("\n"), new.join("\n"))
}

/// Every fifth line (from the first) changed: every line shows, a row
/// each in the split layout (2000 points of rows).
fn every_fifth() -> HarnessProps {
    let (old, new) = changed(|i| i % 5 == 0);
    texts(&old, &new)
}

/// `a.txt`, a hunk of 30 lines (its last changed), and `b.txt`, lines 101
/// to 106 (the last changed): 40 rows with the files' and hunks' headers.
fn two_files() -> HarnessProps {
    let mut patch = String::from("diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n");
    patch.push_str("@@ -1,30 +1,30 @@\n");
    for i in 1..30 {
        patch.push_str(&format!(" a{i}\n"));
    }
    patch.push_str("-a30\n+a30 changed\n");
    patch.push_str("diff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n");
    patch.push_str("@@ -101,6 +101,6 @@\n");
    for i in 101..106 {
        patch.push_str(&format!(" b{i}\n"));
    }
    patch.push_str("-b106\n+b106 changed\n");
    HarnessProps {
        patch: Some(patch),
        ..texts("", "")
    }
}

/// `path:start-end` runs, space separated.
fn runs(list: &[DiffVisibleLines]) -> String {
    list.iter()
        .map(|r| match &r.path {
            Some(path) => format!("{path}:{}-{}", r.start, r.end),
            None => format!("{}-{}", r.start, r.end),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn range_text(r: &DiffVisibleRange) -> String {
    format!("old {} new {}", runs(&r.old), runs(&r.new))
}

/// A diff view of 800 × 400 (300 once shrunk); the app shows the lines
/// reported last (`Visible …`), how many reports came, what the ref gives
/// (`Read …`) and the rows' height, with buttons for the changes.
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let visible = signal(String::from("-"));
    let reports = signal(0u32);
    let read = signal(String::from("-"));
    let content = signal(0.0f32);
    let height = signal(px(400.0));
    let layout = signal(DiffLayout::Split);
    let old = signal(props.old.clone());
    let new = signal(props.new.clone());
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
        .layout(move || layout.get())
        .annotations(props.annotations.clone())
        .render_annotation(|a: &DiffAnnotation| {
            view().h(px(55.0)).child(text(format!("Note {}", a.id)))
        })
        .on_visible_range_change(move |r: &DiffVisibleRange| {
            visible.set(range_text(r));
            reports.update(|n| *n += 1);
        })
        .on_scroll(move |e: &DiffViewEvent| {
            if let DiffViewEvent::Scroll(_, size, _) = e {
                content.set(size.height.0);
            }
        })
        .component_ref(&dv)
        .size_full();
    el = match props.patch.clone() {
        Some(patch) => el.patch(patch),
        None => el
            .old_value(move || SharedString::from(old.get()))
            .new_value(move || SharedString::from(new.get())),
    };
    let scroll = |y: f32| -> Box<dyn Fn(&DiffViewApi)> {
        Box::new(move |a| a.set_scroll_offset(point(px(0.0), px(y))))
    };
    view()
        .child(
            view()
                .test_id("diff")
                .w(px(800.0))
                .h(move || Length::from(height.get()))
                .child(el),
        )
        .child(text(move || format!("Visible {}", visible.get())))
        .child(text(move || format!("Reports {}", reports.get())))
        .child(text(move || format!("Read {}", read.get())))
        .child(text(move || format!("Content {}", content.get())))
        .child(
            view()
                .flex_row()
                .child(button("scroll-100", scroll(100.0)))
                .child(button("scroll-105", scroll(105.0)))
                .child(button("scroll-107", scroll(107.0)))
                .child(button("scroll-400", scroll(400.0)))
                .child(button(
                    "read",
                    Box::new(move |a| read.set(range_text(&a.visible_range()))),
                ))
                .child(button("shrink", Box::new(move |_| height.set(px(300.0)))))
                .child(button(
                    "unified",
                    Box::new(move |_| layout.set(DiffLayout::Unified)),
                ))
                .child(button(
                    "retext",
                    Box::new(move |_| {
                        let (o, n) = changed(|i| i == 20 || i == 80);
                        batch(|| {
                            old.set(o);
                            new.set(n);
                        })
                    }),
                ))
                .child(button("expand-1", Box::new(|a| a.expand(1, None, None))))
                .child(button("collapse-all", Box::new(|a| a.collapse_all())))
                .child(button(
                    "toggle-b",
                    Box::new(|a| a.toggle_file("b.txt".into())),
                )),
        )
}

fn start(props: HarnessProps) -> Headless {
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(px(900.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    })
    .expect("the engine starts");
    app.wait_for("text:Read -").unwrap();
    app
}

fn shown(screen: &Screen, prefix: &str) -> Option<String> {
    screen
        .texts()
        .iter()
        .find_map(|t| t.trim().strip_prefix(prefix).map(str::to_string))
}

/// Waits until the view reports `lines` (`old … new …`).
fn reported(app: &mut Headless, lines: &str) {
    let want = lines.to_string();
    app.wait_until(
        &format!("reported {lines}"),
        Duration::from_secs(5),
        move |s| shown(s, "Visible ").as_deref() == Some(want.as_str()),
    )
    .unwrap_or_else(|e| panic!("{e}; reported: {:?}", shown(app.screen(), "Visible ")));
}

fn reports(app: &Headless) -> u32 {
    shown(app.screen(), "Reports ")
        .expect("the count shows")
        .parse()
        .unwrap()
}

/// Presses `id` and checks that nothing more is reported.
fn quiet(app: &mut Headless, id: &str) {
    let before = reports(app);
    app.press(&format!("id:{id}")).unwrap();
    app.wait(Duration::from_millis(200)).unwrap();
    assert_eq!(reports(app), before, "{id} reported again");
}

#[test]
fn a_scroll_reports_the_lines_in_view_once_per_change() {
    let mut app = start(every_fifth());
    // Once laid out: rows 0 to 19 of 20 points in a viewport of 400.
    reported(&mut app, "old 0-19 new 0-19");
    assert_eq!(reports(&app), 1);
    // Rows 5 to 24: row 25 starts at the bottom edge, out of view.
    app.press("id:scroll-100").unwrap();
    reported(&mut app, "old 5-24 new 5-24");
    // Row 25 partly in view.
    app.press("id:scroll-105").unwrap();
    reported(&mut app, "old 5-25 new 5-25");
    let after = reports(&app);
    // The same rows: no report, for any number of points scrolled.
    quiet(&mut app, "scroll-107");
    quiet(&mut app, "scroll-105");
    assert_eq!(reports(&app), after);
    // The ref gives what was reported.
    app.press("id:read").unwrap();
    app.wait_for("text:Read old 5-25 new 5-25").unwrap();
}

#[test]
fn a_resize_and_a_layout_switch_report_new_lines() {
    let mut app = start(every_fifth());
    reported(&mut app, "old 0-19 new 0-19");
    app.press("id:shrink").unwrap();
    reported(&mut app, "old 0-14 new 0-14");
    // Unified, rows 0 to 14 are three changes' deleted and added rows and
    // the unchanged lines between them.
    app.press("id:unified").unwrap();
    reported(&mut app, "old 0-11 new 0-11");
    app.press("id:read").unwrap();
    app.wait_for("text:Read old 0-11 new 0-11").unwrap();
}

#[test]
fn collapsed_lines_split_the_runs_and_an_expansion_reports() {
    let mut app = start(every_fifth());
    reported(&mut app, "old 0-19 new 0-19");
    // New texts: changes at lines 20 and 80, 3 lines of context around
    // each, the rest collapsed: every row shows, in two runs a side.
    app.press("id:retext").unwrap();
    reported(&mut app, "old 17-23 77-83 new 17-23 77-83");
    // The lines between the changes shown: rows 0 to 19 are the first
    // separator and lines 17 to 35.
    app.press("id:expand-1").unwrap();
    reported(&mut app, "old 17-35 new 17-35");
    app.press("id:collapse-all").unwrap();
    reported(&mut app, "old 17-23 77-83 new 17-23 77-83");
    // Nothing changed: nothing reported.
    quiet(&mut app, "collapse-all");
}

#[test]
fn annotations_above_push_lines_out_of_view() {
    let mut note = DiffAnnotation::default();
    note.id = "a".into();
    note.line = 2;
    let mut app = start(HarnessProps {
        annotations: vec![note],
        ..every_fifth()
    });
    app.wait_until("the annotation laid out", Duration::from_secs(5), |s| {
        shown(s, "Content ")
            .and_then(|c| c.parse::<f32>().ok())
            .is_some_and(|c| c > 2000.0)
    })
    .unwrap();
    let extra: f32 = shown(app.screen(), "Content ")
        .unwrap()
        .parse::<f32>()
        .unwrap()
        - 2000.0;
    // Row k (past the annotation's) starts at 20k + extra: those starting
    // above 400 show.
    let last = ((400.0 - extra) / 20.0).ceil() as u32 - 1;
    reported(&mut app, &format!("old 0-{last} new 0-{last}"));
    assert!(last < 19);
}

#[test]
fn a_patch_s_lines_count_in_their_files() {
    let mut app = start(two_files());
    // a.txt's header and hunk header, then its lines 1 to 18.
    reported(&mut app, "old a.txt:0-17 new a.txt:0-17");
    // The bottom: a.txt's lines 19 to 30, then b.txt's 101 to 106 after
    // its headers.
    app.press("id:scroll-400").unwrap();
    reported(
        &mut app,
        "old a.txt:18-29 b.txt:100-105 new a.txt:18-29 b.txt:100-105",
    );
    // b.txt collapsed: the rows are 660 points, scrolled to the end (260):
    // rows 13 to 32, a.txt's lines 12 to 30 and b.txt's header.
    app.press("id:toggle-b").unwrap();
    reported(&mut app, "old a.txt:11-29 new a.txt:11-29");
}
