use super::*;
use crate::{element::Root, prelude::*};

#[derive(Clone, PartialEq, Props)]
struct ProviderProps {
    #[prop(lazy)]
    children: Children,
}

#[component]
fn Provider(props: ProviderProps) -> impl IntoElement {
    provide_context("provided");
    let open = signal(false);
    view()
        .on_press(move || open.set(true))
        .child(when(open, move || props.children))
}

#[component]
fn Consumer() -> impl IntoElement {
    text(use_context::<&'static str>().unwrap_or("missing"))
}

#[component]
fn App() -> impl IntoElement {
    provider().child(consumer())
}

#[derive(Clone, PartialEq, Props)]
struct GroupProps {
    children: Children,
}

/// A provider whose children are not lazy: placed at once.
#[component]
fn Group(props: GroupProps) -> impl IntoElement {
    provide_context("grouped");
    view().child(props.children)
}

#[component]
fn GroupApp() -> impl IntoElement {
    view().child(group().child(consumer()).child(consumer()))
}

#[test]
fn rust_children_of_a_nested_component_read_its_context() {
    // The consumers are made by `GroupApp`'s view but placed by
    // `Group`'s: they wait for it, and read what it provides.
    let mut c = core();
    c.mount_root(&Root::of::<GroupApp>());
    let batch = c.commit().unwrap();
    let texts: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["grouped", "grouped"]);
}

#[test]
fn rust_lazy_children_inherit_the_context_where_they_are_placed() {
    let mut c = core();
    c.mount_root(&Root::of::<App>());
    let batch = c.commit().unwrap();
    let trigger = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .unwrap();
    c.component_event(trigger, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let texts: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["provided"]);
}
