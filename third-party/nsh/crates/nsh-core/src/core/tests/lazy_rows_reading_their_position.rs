use std::cell::Cell;

use super::*;
use crate::{element::Root, prelude::*};

thread_local! {
    static ITEMS: Cell<Option<Signal<Vec<u32>>>> = const { Cell::new(None) };
    static EXTRA: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

/// 33 rows 20 wide, each `mr-1 last:mr-0`, in a row of a horizontal
/// scroll view 100 wide: an `each` that culls, so row 32 (past
/// `EAGER_ROWS`) waits as a placeholder. Beside the scroll view, two
/// views shown while `EXTRA` holds.
#[component]
fn StripOfRows() -> impl IntoElement {
    let items = signal((0..33u32).collect::<Vec<_>>());
    let extra = signal(true);
    ITEMS.with(|i| i.set(Some(items)));
    EXTRA.with(|e| e.set(Some(extra)));
    view()
        .child(
            scroll()
                .horizontal()
                .scrollbar(false)
                .w(px(100.0))
                .h(px(20.0))
                .child(view().flex_row().child(each(
                    items,
                    |n| *n,
                    |_, _| {
                        view()
                            .w(px(20.0))
                            .h(px(20.0))
                            .app_class(Some(SharedString::from("mr-1 last:mr-0")))
                    },
                ))),
        )
        .child(dynamic(move || {
            extra
                .get()
                .then(|| view().child(view().h(px(1.0))).child(view().h(px(1.0))))
        }))
}

/// The width of the row holding the strip's rows: 20 each, and 4
/// between two of them when only the last one reads `last:`.
fn strip_width(c: &Core<FakeEngine>, scroller: NodeId) -> f32 {
    let content = c.nodes[c.key(scroller).unwrap() as usize].children[0];
    c.measure(c.nodes[content as usize].id)
        .unwrap()
        .frame
        .size
        .width
        .0
}

/// A placeholder replaced in place by its row (`replace_placeholder_node_in_place`)
/// as its parent's last element: the parent's settled positions name the
/// row now, not the placeholder's key, which is free (here, and not
/// handed out again before the next row comes).
#[test]
fn a_last_row_made_in_its_placeholders_place_then_a_row_after_it() {
    let mut c = core();
    c.mount_root(&Root::new::<StripOfRows>(|| ()));
    let mut scroller = None;
    for _ in 0..3 {
        if let Some(batch) = c.commit() {
            for item in &batch.items {
                if let MountItem::Create { id, kind } = item
                    && *kind == ViewKind::Scroll
                {
                    scroller = Some(*id);
                }
            }
        }
    }
    let scroller = scroller.unwrap();
    // Scrolled to its end: row 32 is made in its placeholder's place.
    c.set_scroll_offset(scroller, point(Points(560.0), Points::ZERO), 0);
    for _ in 0..4 {
        c.commit();
        if !c.has_due_answers() {
            break;
        }
    }
    assert_eq!(strip_width(&c, scroller), 33.0 * 20.0 + 32.0 * 4.0);
    // Views elsewhere go: their keys are the next handed out.
    let extra = EXTRA.with(Cell::get).unwrap();
    {
        let _entered = c.components.runtime.enter();
        extra.set(false);
    }
    c.commit();
    // A row after the last: the old last row takes its margin.
    let items = ITEMS.with(Cell::get).unwrap();
    {
        let _entered = c.components.runtime.enter();
        items.set((0..34u32).collect());
    }
    for _ in 0..4 {
        c.commit();
        if !c.has_due_answers() {
            break;
        }
    }
    assert_eq!(strip_width(&c, scroller), 34.0 * 20.0 + 33.0 * 4.0);
}
