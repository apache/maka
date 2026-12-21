//! A `dynamic` region that runs twice before the core applies its patches
//! keeps its native nodes, as one run does (#6188).

use std::time::Duration;

use nsh_core::{element::Root, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::{Headless, windowed_root};

/// 100 rows in a scroll view, all made by one `dynamic` that reads two
/// signals. Pressing a row marks it; `write` is how the press writes.
fn rows(write: fn(Signal<u32>, Signal<String>, u32)) -> impl IntoElement {
    let picked = signal(0u32);
    let note = signal(String::new());
    view().flex_1().child(dynamic(move || {
        let (p, _) = (picked.get(), note.get());
        scroll()
            .test_id("rows")
            .flex_1()
            .children((0..100u32).map(move |i| {
                let label = if i == p {
                    format!("Row {i} ✓")
                } else {
                    format!("Row {i}")
                };
                view()
                    .test_id(&format!("row-{i}"))
                    .h(px(40.0))
                    .on_press(move || write(picked, note, i))
                    .child(text(label))
            }))
    }))
}

#[component]
fn OneWrite() -> impl IntoElement {
    rows(|picked, _, i| picked.set(i))
}

#[component]
fn TwoWrites() -> impl IntoElement {
    rows(|picked, note, i| {
        picked.set(i);
        note.set(format!("row {i}"));
    })
}

/// Scrolls 1000 points down and presses row 30: the scroll view and row 30
/// stay the same nodes and the scroll view can still scroll back.
fn press_after_scrolling(root: Root) {
    let mut config = EngineConfig::new(root);
    config.viewport = nsh_core::geometry::size(px(400.0), px(300.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for_within("Row 0 ✓", Duration::from_secs(5))
        .unwrap();
    app.scroll("id:rows", px(1000.0)).unwrap();
    let scroll_before = app.screen().id("id:rows").unwrap();
    let row_before = app.screen().id("id:row-30").unwrap();
    app.press("id:row-30").unwrap();
    app.wait_for("Row 30 ✓").unwrap();
    assert_eq!(app.screen().id("id:rows").unwrap(), scroll_before);
    assert_eq!(app.screen().id("id:row-30").unwrap(), row_before);
    app.scroll("id:rows", px(-10.0)).unwrap();
}

#[test]
fn a_region_run_once_keeps_its_nodes() {
    press_after_scrolling(windowed_root::<OneWrite>());
}

#[test]
fn a_region_run_twice_in_one_turn_keeps_its_nodes() {
    press_after_scrolling(windowed_root::<TwoWrites>());
}
