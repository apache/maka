use std::cell::Cell;

use super::*;
use crate::{element::Root, prelude::*};

thread_local! {
    static AREA: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

#[component]
fn Area() -> impl IntoElement {
    let area = signal(true);
    AREA.set(Some(area));
    view()
        .child(view().selectable(move || area.get()).child(text("inside")))
        .child(view().child(text("outside")))
}

/// `Element::selectable_view` reaches the platform in the view's props,
/// follows its signal, and views without it get no props for it.
#[test]
fn a_selectable_view_is_a_view_prop() {
    let mut c = core();
    c.mount_root(&Root::of::<Area>());
    let batch = c.commit().unwrap();
    let areas: Vec<_> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::ViewProps { id, props } if props.selectable_view => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(areas.len(), 1, "{:?}", batch.items);
    assert!(
        !batch.items.iter().any(
            |item| matches!(item, MountItem::ViewProps { props, .. } if !props.selectable_view)
        ),
        "views without the flag get no props: {:?}",
        batch.items
    );
    {
        let _entered = c.components.runtime.enter();
        AREA.get().unwrap().set(false);
    }
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(
            |item| matches!(item, MountItem::ViewProps { id, props } if *id == areas[0] && !props.selectable_view)
        ));
}
