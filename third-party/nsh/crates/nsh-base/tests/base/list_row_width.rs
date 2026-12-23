//! A list whose rows take their width from a signal that starts narrow and
//! gets the page's width after its first layout, jumped once with an instant
//! `scroll_to_index` in the same commit (#6061): the rows the first window
//! measured narrow (very tall) left it, and their cells were laid out again
//! at the new width while free. The list takes those sizes, so the jump
//! lands among rows of their real heights and fills the viewport; with the
//! narrow sizes kept it mounted the one row of the target.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// The rows' first width: their content box is 1 pt wide, which wraps the
/// approximate engine's text at every character, as a platform's wraps at
/// every word at 0 (the approximate engine does not wrap at 0).
const NARROW: f32 = 33.0;

#[component]
fn App() -> impl IntoElement {
    nsh_core::element::desktop::window()
        .id("main")
        .content(|| view().flex_1().child(page()))
}

fn page() -> impl IntoElement {
    let list_ref = element_ref();
    let ready = signal(false);
    let row_width = signal(NARROW);
    let positioned = Rc::new(Cell::new(false));
    {
        let positioned = Rc::clone(&positioned);
        effect(move || {
            if ready.get() && !positioned.replace(true) {
                list_ref.scroll_to_index(25, Percentage(1.0 / 3.0), px(8.0), false);
            }
        });
    }
    view()
        .flex_1()
        .on_layout(move |bounds: &Bounds<Points>| {
            if bounds.size.width.0 > 0.0 && row_width.get_untracked() == NARROW {
                row_width.set(bounds.size.width.0);
            }
        })
        .child(
            view()
                .h(px(140.0))
                .flex_row()
                .flex_wrap()
                .gap(px(4.0))
                .children((0..120).map(|i| view().size(px(12.0)).test_id(&format!("blk-{i}")))),
        )
        .child(
            list(move || 50_usize, move |at| row(at.index(), row_width))
                .test_id("rows")
                .element_ref(&list_ref)
                .flex_1()
                .w_full()
                .scrollbar(false)
                .on_layout(move |bounds: &Bounds<Points>| {
                    if bounds.size.width.0 > 0.0
                        && bounds.size.height.0 > 0.0
                        && !ready.get_untracked()
                    {
                        ready.set(true);
                    }
                }),
        )
}

fn row(index: usize, width: Signal<f32>) -> impl IntoElement {
    let extra = " wrapped copy".repeat(index % 5);
    view()
        .test_id(&format!("row-{index}"))
        .w(move || px(width.get()))
        .px(px(16.0))
        .py(px(8.0 + (index % 3) as f32 * 4.0))
        .child(text(format!(
            "Row {index} with text that wraps according to the current width{extra}"
        )))
}

#[test]
fn rows_laid_out_again_out_of_the_window_fill_it_after_a_jump() {
    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<App>())).unwrap();
    app.wait_for("id:rows").unwrap();
    app.wait(Duration::from_secs(2)).unwrap();
    let screen = app.screen();
    let list = screen.layout("id:rows").unwrap().unwrap().bounds;
    let (top, bottom) = (list.origin.y.0, list.origin.y.0 + list.size.height.0);
    let mut visible = Vec::new();
    for i in 0..50 {
        if let Some(l) = screen.layout(&format!("id:row-{i}")).unwrap() {
            let (y, h) = (l.bounds.origin.y.0, l.bounds.size.height.0);
            if y < bottom && y + h > top && !l.hidden {
                visible.push(i);
            }
        }
    }
    assert!(visible.contains(&25), "row 25 is in view: {visible:?}");
    assert!(
        visible.len() >= 8,
        "rows of their real heights fill the viewport: {visible:?}"
    );
}
