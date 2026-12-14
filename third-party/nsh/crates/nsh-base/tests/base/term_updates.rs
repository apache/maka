//! `Terminal` draws a line in few nodes, and a write that changes every
//! line remakes only those: the workload of several terminals rewriting
//! their screens in place (#5622).

use std::sync::{Arc, Mutex};

use nsh_base::{Terminal, TerminalApi, terminal};
use nsh_core::{MountItem, Size, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// Frame `frame` of the #5622 probe: 16 lines, each three times a colored
/// `abcdefgh` and eight digits in the default color.
fn frame(frame: usize) -> String {
    let rows: Vec<String> = (0..16)
        .map(|row| {
            let color = 31 + (row + frame) % 7;
            let digits = format!("{:08}", frame * 16 + row);
            format!("\x1b[{color}mabcdefgh\x1b[0m{digits}").repeat(3)
        })
        .collect();
    format!("\x1b[H{}\x1b[0m", rows.join("\r\n"))
}

/// A terminal 16 rows high, and a button that writes the next frame.
#[component]
fn Probe() -> impl IntoElement {
    let term_ref = component_ref::<Terminal>();
    let written = signal(0usize);
    view()
        .child(
            view().w(px(640.0)).h(px(18.0 * 16.5)).child(
                terminal()
                    .font_family("monospace")
                    .component_ref(&term_ref)
                    .flex_1(),
            ),
        )
        .child(
            view()
                .test_id("write")
                .w(px(40.0))
                .h(px(20.0))
                .on_press(move || {
                    let Some(api) = term_ref.api::<TerminalApi>() else {
                        return;
                    };
                    let n = written.get_untracked();
                    api.write(frame(n));
                    written.set(n + 1);
                }),
        )
        .child(text(move || format!("Written {}", written.get())))
}

/// What the writes sent: nodes made and removed, and all mount items.
#[derive(Default, Debug)]
struct Counts {
    created: usize,
    removed: usize,
    items: usize,
}

#[test]
fn a_rewritten_screen_takes_few_nodes_per_line_and_remakes_only_its_text() {
    let config = EngineConfig {
        viewport: Size::new(px(800.0), px(600.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Probe>())
    };
    let mut app = Headless::start(config).expect("the engine starts");
    let counts = Arc::new(Mutex::new(Counts::default()));
    let into = counts.clone();
    app.observe(move |_, batch| {
        let mut c = into.lock().unwrap();
        for item in &batch.items {
            c.items += 1;
            match item {
                MountItem::Create { .. } => c.created += 1,
                MountItem::Remove { .. } => c.removed += 1,
                _ => {}
            }
        }
    });
    app.wait_for("id:write").unwrap();
    app.press("id:write").unwrap();
    app.wait_for("text:Written 1").unwrap();
    app.wait_for("text:abcdefgh00000015abcdefgh00000015abcdefgh00000015")
        .unwrap();
    let nodes = app.screen().layout_nodes().len();
    *counts.lock().unwrap() = Counts::default();
    let work = app.work_counts().unwrap();
    for n in 2..=6 {
        app.press("id:write").unwrap();
        app.wait_for(&format!("text:Written {n}")).unwrap();
    }
    let c = counts.lock().unwrap();
    let work = app.work_counts().unwrap().since(work);
    eprintln!("layout nodes: {nodes}; five rewrites: {c:?}; {work:?}");
    // Per line: its row and its one segment's text (the runs are spans of
    // it), with no layer for backgrounds or text between them; the rest is
    // the terminal's box, its list, input sink and the harness.
    assert!(nodes <= 64, "{nodes} layout nodes for 16 lines");
    // A rewrite changes the lines' texts in place: no node made or removed.
    assert_eq!((c.created, c.removed), (0, 0), "{c:?}");
    assert!(
        c.items <= 5 * 17,
        "a text item per line and the label: {c:?}"
    );
}
