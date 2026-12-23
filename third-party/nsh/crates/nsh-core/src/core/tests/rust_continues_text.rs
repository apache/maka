use std::cell::Cell;

use super::*;
use crate::{element::Root, prelude::*};

thread_local! {
    static CONTINUES: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

#[component]
fn Wrapped() -> impl IntoElement {
    let continues = signal(true);
    CONTINUES.set(Some(continues));
    view().selectable(true).children([
        text("a long li").select_text(),
        text("ne wrapped")
            .select_text()
            .continues_text(move || continues.get()),
    ])
}

/// `Element::continues_text` reaches the platform in the text's view
/// props and follows its signal; the part it continues gets none.
#[test]
fn a_continued_text_is_a_view_prop() {
    let mut c = core();
    c.mount_root(&Root::of::<Wrapped>());
    let batch = c.commit().unwrap();
    let parts: Vec<_> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::ViewProps { id, props } if props.continues_text => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(parts.len(), 1, "{:?}", batch.items);
    let second = batch.items.iter().find_map(|item| match item {
        MountItem::Text { id, text, .. } if text.text == "ne wrapped" => Some(*id),
        _ => None,
    });
    assert_eq!(second, Some(parts[0]), "{:?}", batch.items);
    {
        let _entered = c.components.runtime.enter();
        CONTINUES.get().unwrap().set(false);
    }
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(
            |item| matches!(item, MountItem::ViewProps { id, props } if *id == parts[0] && !props.continues_text)
        ));
}
