//! `DiffView.revealLine`: the ref scrolls a line of either side into view,
//! where `vertical` puts it (by default only when it is out of view, at
//! the nearer edge), in the split and unified layouts, past annotations
//! above it; collapsed unchanged lines around it expand from the nearer
//! end of their separator, and a patch's line, named by its file's path
//! and its line there, expands a collapsed file. A line the diff does not
//! show does nothing; one asked for before the first layout is revealed
//! once the view has a size.

use std::time::Duration;

use nsh_base::{
    DiffAnnotation, DiffFile, DiffLayout, DiffRevealOptions, DiffSide, DiffView, DiffViewApi,
    DiffViewEvent, diff_view,
};
use nsh_core::{Size, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::{Headless, Screen};

/// A `revealLine` call: its side, line and options.
#[derive(Clone, PartialEq, JsObject)]
struct Call {
    side: DiffSide,
    line: u32,
    options: DiffRevealOptions,
}

fn reveal(side: DiffSide, line: u32, options: DiffRevealOptions) -> Call {
    Call {
        side,
        line,
        options,
    }
}

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    old: String,
    new: String,
    patch: Option<String>,
    inset: EdgeInsets,
    layout: DiffLayout,
    annotations: Vec<DiffAnnotation>,
    /// A button `call-<i>` for each.
    calls: Vec<Call>,
    /// The call made as the view mounts, before its first layout.
    early: Option<usize>,
}

fn texts(old: &str, new: &str) -> HarnessProps {
    HarnessProps {
        old: old.into(),
        new: new.into(),
        patch: None,
        inset: EdgeInsets::default(),
        layout: DiffLayout::Split,
        annotations: Vec::new(),
        calls: Vec::new(),
        early: None,
    }
}

/// `line 1` to `line <count>`, a line each.
fn numbered(count: usize) -> Vec<String> {
    (1..=count).map(|i| format!("line {i}")).collect()
}

/// A hundred lines, every fifth (from the first) changed: every line
/// shows, a row each in the split layout (2000 points of rows).
fn every_fifth() -> HarnessProps {
    let old = numbered(100);
    let new: Vec<String> = old
        .iter()
        .enumerate()
        .map(|(i, l)| {
            if i % 5 == 0 {
                format!("{l} changed")
            } else {
                l.clone()
            }
        })
        .collect();
    texts(&old.join("\n"), &new.join("\n"))
}

/// Two hundred lines, those at `changed` (from 0) changed.
fn changed_at(changed: &[usize]) -> HarnessProps {
    let old = numbered(200);
    let mut new = old.clone();
    for &i in changed {
        new[i] = format!("changed {}", i + 1);
    }
    texts(&old.join("\n"), &new.join("\n"))
}

fn at(alignment: ScrollAlignment) -> DiffRevealOptions {
    DiffRevealOptions::default()
        .vertical(alignment)
        .animated(false)
}

fn nearest() -> DiffRevealOptions {
    at(ScrollAlignment::Nearest)
}

/// A diff view of 800 × 400; the app shows where it scrolled
/// (`Scrolled <y>`), how often it reported a scroll, the file toggled
/// last, and has a button for each call.
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let scrolled = signal(String::from("-"));
    let scrolls = signal(0u32);
    let toggled = signal(String::from("-"));
    let dv = component_ref::<DiffView>();
    let call = move |c: Call| {
        if let Some(api) = dv.api::<DiffViewApi>() {
            api.reveal_line(c.side, c.line, Some(c.options));
        }
    };
    if let Some(early) = props.early {
        let first = props.calls[early].clone();
        nsh_core::element::after_render(move || call(first.clone()));
    }
    let mut el = diff_view()
        .content_inset(props.inset)
        .layout(props.layout)
        .annotations(props.annotations.clone())
        .render_annotation(|a: &DiffAnnotation| {
            view().h(px(55.0)).child(text(format!("Note {}", a.id)))
        })
        .on_scroll(move |e: &DiffViewEvent| {
            if let DiffViewEvent::Scroll(offset, content, _) = e {
                scrolled.set(format!("{} {}", offset.y.0, content.height.0));
                scrolls.update(|n| *n += 1);
            }
        })
        .on_file_toggle(move |f: &DiffFile| toggled.set(format!("{} {}", f.path, f.collapsed)))
        .component_ref(&dv)
        .size_full();
    el = match props.patch.clone() {
        Some(patch) => el.patch(patch),
        None => el.old_value(props.old.clone()).new_value(props.new.clone()),
    };
    let mut buttons =
        view()
            .flex_row()
            .child(
                view()
                    .test_id("toggle-b")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || {
                        if let Some(api) = dv.api::<DiffViewApi>() {
                            api.toggle_file("b.txt".into());
                        }
                    }),
            );
    for (i, c) in props.calls.iter().enumerate() {
        let c = c.clone();
        buttons = buttons.child(
            view()
                .test_id(&format!("call-{i}"))
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || call(c.clone())),
        );
    }
    view()
        .child(view().test_id("diff").w(px(800.0)).h(px(400.0)).child(el))
        .child(text(move || format!("Scrolled {}", scrolled.get())))
        .child(text(move || format!("Scrolls {}", scrolls.get())))
        .child(text(move || format!("Toggled {}", toggled.get())))
        .child(buttons)
}

fn start(props: HarnessProps) -> Headless {
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(px(900.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    })
    .expect("the engine starts");
    app.wait_for("text:Toggled -").unwrap();
    app
}

/// Where the view reported it scrolled last, and its rows' height.
fn scrolled(screen: &Screen) -> Option<(f32, f32)> {
    let shown = screen
        .texts()
        .iter()
        .find_map(|t| t.trim().strip_prefix("Scrolled ").map(str::to_string))?;
    let (y, height) = shown.split_once(' ')?;
    Some((y.parse().ok()?, height.parse().ok()?))
}

/// Waits until the view reports it scrolled to `y`.
fn wait_scrolled(app: &mut Headless, y: f32) {
    app.wait_until(
        &format!("scrolled to {y}"),
        Duration::from_secs(5),
        move |s| scrolled(s).is_some_and(|(at, _)| (at - y).abs() < 0.5),
    )
    .unwrap_or_else(|e| panic!("{e}; reported: {:?}", scrolled(app.screen())));
}

fn scrolls(app: &Headless) -> u32 {
    app.screen()
        .texts()
        .iter()
        .find_map(|t| t.trim().strip_prefix("Scrolls "))
        .expect("the count shows")
        .parse()
        .unwrap()
}

/// Presses `call-<i>` and checks the view did not scroll.
fn stays(app: &mut Headless, i: usize) {
    let before = scrolls(app);
    let at = scrolled(app.screen());
    app.press(&format!("id:call-{i}")).unwrap();
    app.wait(Duration::from_millis(200)).unwrap();
    assert_eq!(scrolls(app), before, "call {i} scrolled");
    assert_eq!(scrolled(app.screen()), at);
}

fn see(app: &mut Headless, text: &str) {
    app.wait_for(&format!("text:{text}")).unwrap();
}

#[test]
fn a_line_scrolls_to_the_nearer_edge_only_when_out_of_view() {
    let mut app = start(HarnessProps {
        calls: vec![
            // Row 50 (1000 to 1020) is below the view: its bottom at the
            // view's.
            reveal(DiffSide::New, 50, nearest()),
            // Row 45 is in view then.
            reveal(DiffSide::Old, 45, nearest()),
            // Row 10 is above: its top at the view's.
            reveal(DiffSide::New, 10, nearest()),
            reveal(DiffSide::New, 50, at(ScrollAlignment::Center)),
            reveal(DiffSide::New, 50, at(ScrollAlignment::Start)),
            reveal(DiffSide::New, 50, at(ScrollAlignment::End)),
        ],
        ..every_fifth()
    });
    see(&mut app, "Scrolled 0 2000");
    app.press("id:call-0").unwrap();
    wait_scrolled(&mut app, 620.0);
    stays(&mut app, 1);
    app.press("id:call-2").unwrap();
    wait_scrolled(&mut app, 200.0);
    app.press("id:call-3").unwrap();
    wait_scrolled(&mut app, 1000.0 + 10.0 - 200.0);
    app.press("id:call-4").unwrap();
    wait_scrolled(&mut app, 1000.0);
    app.press("id:call-5").unwrap();
    wait_scrolled(&mut app, 620.0);
}

#[test]
fn the_default_animates_to_the_nearer_edge() {
    let mut app = start(HarnessProps {
        calls: vec![reveal(DiffSide::New, 50, DiffRevealOptions::default())],
        ..every_fifth()
    });
    see(&mut app, "Scrolled 0 2000");
    app.press("id:call-0").unwrap();
    wait_scrolled(&mut app, 620.0);
}

#[test]
fn unified_rows_put_each_change_s_deleted_line_first() {
    let mut app = start(HarnessProps {
        layout: DiffLayout::Unified,
        calls: vec![
            // New line 52: 52 rows and the 11 deleted rows of the changes
            // at 0, 5, … 50 above it.
            reveal(DiffSide::New, 52, at(ScrollAlignment::Start)),
            // Old line 50, deleted: 50 rows and 10 deleted rows above.
            reveal(DiffSide::Old, 50, at(ScrollAlignment::Start)),
            // An unchanged line by its old number: the row of new line 52.
            reveal(DiffSide::Old, 52, at(ScrollAlignment::Start)),
        ],
        ..every_fifth()
    });
    see(&mut app, "Scrolled 0 2400");
    app.press("id:call-0").unwrap();
    wait_scrolled(&mut app, 63.0 * 20.0);
    app.press("id:call-1").unwrap();
    wait_scrolled(&mut app, 60.0 * 20.0);
    app.press("id:call-2").unwrap();
    wait_scrolled(&mut app, 63.0 * 20.0);
}

#[test]
fn annotations_above_the_line_move_it_down() {
    let mut app = start(HarnessProps {
        annotations: vec![annotation("a", DiffSide::New, 10)],
        calls: vec![reveal(DiffSide::New, 50, at(ScrollAlignment::Start))],
        ..every_fifth()
    });
    see(&mut app, "Note a");
    app.wait_until("the annotation laid out", Duration::from_secs(5), |s| {
        scrolled(s).is_some_and(|(_, height)| height > 2000.0)
    })
    .unwrap();
    let extra = scrolled(app.screen()).unwrap().1 - 2000.0;
    app.press("id:call-0").unwrap();
    wait_scrolled(&mut app, 1000.0 + extra);
}

fn annotation(id: &str, side: DiffSide, line: u32) -> DiffAnnotation {
    let mut a = DiffAnnotation::default();
    a.id = id.to_string().into();
    a.side = side;
    a.line = line;
    a
}

#[test]
fn a_collapsed_line_expands_its_separator_from_the_nearer_end() {
    // Changes at lines 10 and 190: 7 lines collapsed above the first, 173
    // between them, 6 below the last.
    let mut app = start(HarnessProps {
        calls: vec![
            // Nearer the change above: lines from it down to line 50 and 3
            // past it (51 to 53) show; 133 stay collapsed.
            reveal(DiffSide::New, 50, nearest()),
            // Nearer the change below: from line 147 down.
            reveal(DiffSide::Old, 150, at(ScrollAlignment::Start)),
            // Above the first change: from it up to line 2 (3 before line 5).
            reveal(DiffSide::New, 5, at(ScrollAlignment::Start)),
            // Below the last: from it down to line 198.
            reveal(DiffSide::New, 195, at(ScrollAlignment::Start)),
        ],
        ..changed_at(&[10, 190])
    });
    see(&mut app, "⋯ 7");
    see(&mut app, "⋯ 173");
    see(&mut app, "⋯ 6");
    app.press("id:call-0").unwrap();
    see(&mut app, "⋯ 133");
    // The separator, 3 context rows and the change's row above line 11:
    // line 50 is row 44, its bottom at the view's.
    wait_scrolled(&mut app, 45.0 * 20.0 - 400.0);
    see(&mut app, "line 51");
    see(&mut app, "line 54");
    assert!(!app.shows("line 55"));
    app.press("id:call-1").unwrap();
    // 133 less the 40 lines 147 to 186 shown above the context.
    see(&mut app, "⋯ 93");
    see(&mut app, "line 148");
    assert!(!app.shows("⋯ 133"));
    app.press("id:call-2").unwrap();
    see(&mut app, "⋯ 2");
    see(&mut app, "line 3");
    // The first separator, then line 2: line 5 is row 4.
    wait_scrolled(&mut app, 4.0 * 20.0);
    app.press("id:call-3").unwrap();
    // The last gap is 191 to 199: one line would stay collapsed, so it
    // shows whole.
    see(&mut app, "line 199");
    see(&mut app, "line 200");
    assert!(!app.shows("⋯ 6"));
}

#[test]
fn a_line_the_diff_does_not_have_does_nothing() {
    let mut app = start(HarnessProps {
        calls: vec![
            reveal(DiffSide::New, 200, nearest()),
            reveal(DiffSide::Old, u32::MAX, nearest()),
            // A path is not read with two texts.
            reveal(DiffSide::New, 199, nearest().path("elsewhere.txt")),
        ],
        ..changed_at(&[10])
    });
    see(&mut app, "⋯ 186");
    stays(&mut app, 0);
    stays(&mut app, 1);
    see(&mut app, "⋯ 186");
    app.press("id:call-2").unwrap();
    see(&mut app, "line 200");
    assert!(!app.shows("⋯ 186"));
}

/// `a.txt`, a hunk of 30 lines (its last changed), and `b.txt`, lines 101
/// to 106 (the last changed): 40 rows of 20 with the files' headers and
/// the hunks' headers.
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

#[test]
fn a_patch_s_line_counts_in_its_file() {
    let mut app = start(HarnessProps {
        calls: vec![
            // b.txt's line 103 is row 36 (720 to 740).
            reveal(DiffSide::New, 102, nearest().path("b.txt")),
            reveal(DiffSide::Old, 2, at(ScrollAlignment::Start).path("a.txt")),
            // Not in b.txt's hunk; no path; a file the patch does not have.
            reveal(DiffSide::New, 10, nearest().path("b.txt")),
            reveal(DiffSide::New, 102, nearest()),
            reveal(DiffSide::New, 102, nearest().path("c.txt")),
        ],
        ..two_files()
    });
    see(&mut app, "Scrolled 0 800");
    app.press("id:call-0").unwrap();
    wait_scrolled(&mut app, 740.0 - 400.0);
    // a.txt's line 3 is row 4.
    app.press("id:call-1").unwrap();
    wait_scrolled(&mut app, 80.0);
    stays(&mut app, 2);
    stays(&mut app, 3);
    stays(&mut app, 4);
}

#[test]
fn a_patch_s_collapsed_file_expands() {
    let mut app = start(HarnessProps {
        calls: vec![reveal(
            DiffSide::New,
            102,
            at(ScrollAlignment::End).path("b.txt"),
        )],
        ..two_files()
    });
    see(&mut app, "Scrolled 0 800");
    app.press("id:toggle-b").unwrap();
    see(&mut app, "Toggled b.txt true");
    see(&mut app, "Scrolled 0 660");
    app.press("id:call-0").unwrap();
    see(&mut app, "Toggled b.txt false");
    wait_scrolled(&mut app, 740.0 - 400.0);
    see(&mut app, "b103");
}

#[test]
fn a_line_asked_for_before_the_first_layout_shows_once_laid_out() {
    let mut app = start(HarnessProps {
        calls: vec![reveal(DiffSide::New, 50, nearest())],
        early: Some(0),
        ..changed_at(&[10])
    });
    // Expanded down from the change to line 53: line 50 is row 44, its
    // bottom at the view's.
    wait_scrolled(&mut app, 45.0 * 20.0 - 400.0);
    see(&mut app, "line 51");
}

#[test]
fn nearest_keeps_both_edges_clear_of_floating_controls() {
    let mut app = start(HarnessProps {
        inset: EdgeInsets {
            top: px(40.0),
            bottom: px(60.0),
            ..EdgeInsets::default()
        },
        calls: vec![
            reveal(DiffSide::New, 15, nearest()),
            reveal(DiffSide::Old, 1, nearest()),
            reveal(DiffSide::Old, 0, nearest()),
        ],
        ..every_fifth()
    });
    see(&mut app, "Scrolled 0 2100");
    app.press("id:call-0").unwrap();
    wait_scrolled(&mut app, 20.0);
    stays(&mut app, 1);
    app.press("id:call-2").unwrap();
    wait_scrolled(&mut app, 0.0);
}
