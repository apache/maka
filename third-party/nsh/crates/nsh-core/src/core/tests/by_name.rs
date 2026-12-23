use super::*;
use crate::{
    element::{ComponentElement, Registry, Root},
    prelude::*,
};

#[component]
fn Later() -> impl IntoElement {
    text("later")
}

#[component]
fn Page() -> impl IntoElement {
    view()
        .child(text("first"))
        .child(ComponentElement::<Later>::named(()))
}

/// A component made by name shows nothing until a set registers it,
/// then it is made where it was mounted.
#[test]
fn a_component_made_by_name_is_made_when_its_set_registers_it() {
    let mut c = core();
    c.mount_root(&Root::new::<Page>(|| ()));
    let batch = c.commit().unwrap();
    assert_eq!(super::views::texts(&batch), ["first"]);
    let mut registry = Registry::new();
    registry.register::<Later>();
    c.extend_components(registry);
    let batch = c.commit().unwrap();
    assert_eq!(super::views::texts(&batch), ["later"]);
}

/// Registered already (a native runtime): made at once.
#[test]
fn a_registered_component_made_by_name_is_made_at_once() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Later>();
    c.set_components(registry);
    c.mount_root(&Root::new::<Page>(|| ()));
    let batch = c.commit().unwrap();
    assert_eq!(super::views::texts(&batch), ["first", "later"]);
}

/// What the caller provides.
#[derive(Clone)]
struct Mark(&'static str);

/// What the component that places it provides.
#[derive(Clone)]
struct Place(&'static str);

/// What both provide.
#[derive(Clone)]
struct Both(&'static str);

/// Shows the caller's mark, its placer's and the one of both it reads.
#[component]
fn Reader() -> impl IntoElement {
    let mark = use_context::<Mark>().map_or("none", |m| m.0);
    let place = use_context::<Place>().map_or("none", |p| p.0);
    let both = use_context::<Both>().map_or("none", |b| b.0);
    text(format!("{mark} {place} {both}"))
}

#[derive(Clone, PartialEq, Props)]
struct SheetProps {
    children: Children,
}

/// Receives content and places it in a scope of its own.
#[component]
fn Sheet(props: SheetProps) -> impl IntoElement {
    provide_context(Place("sheet"));
    provide_context(Both("sheet"));
    view().child(props.children)
}

thread_local! {
    /// The page the caller pushed, for the stack above it to place.
    static PUSHED: std::cell::RefCell<Option<AnyElement>> = const { std::cell::RefCell::new(None) };
}

#[derive(Clone, Copy, Default)]
struct Pushed(bool);

/// Places the page its [`Pusher`] pushed.
#[component]
fn Stack() -> impl IntoElement {
    let pushed = global::<Pushed>();
    view().child(pusher()).child(when(
        move || pushed.get().0,
        || {
            // The run that places the page provides its own.
            provide_context(Place("stack"));
            provide_context(Both("stack"));
            PUSHED.with(|p| p.borrow_mut().take()).unwrap()
        },
    ))
}

thread_local! {
    static NAMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn reader_el() -> AnyElement {
    if NAMED.with(|n| n.get()) {
        ComponentElement::<Reader>::named(()).into_element()
    } else {
        reader().into_element()
    }
}

/// Builds a page when pressed, which the stack above it places.
#[component]
fn Pusher() -> impl IntoElement {
    provide_context(Mark("caller"));
    provide_context(Both("caller"));
    let pushed = global::<Pushed>();
    view().on_press(move || {
        PUSHED.with(|p| *p.borrow_mut() = Some(reader_el()));
        pushed.set(Pushed(true));
    })
}

/// Hands what it builds to a component below it.
#[component]
fn InSheet() -> impl IntoElement {
    provide_context(Mark("caller"));
    provide_context(Both("caller"));
    sheet().child(reader_el())
}

/// The texts `root` shows: once mounted, then once its control is
/// pressed (`press`), then once a late set registers [`Reader`] (made by
/// name, not registered at first).
fn run(named: bool, registered: bool, root: Root, press: bool) -> Vec<String> {
    NAMED.with(|n| n.set(named));
    let mut c = core();
    if registered {
        let mut registry = Registry::new();
        registry.register::<Reader>();
        c.set_components(registry);
    }
    c.mount_root(&root);
    let batch = c.commit().unwrap();
    let mut texts = super::views::texts(&batch);
    if press {
        let id = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
                _ => None,
            })
            .unwrap();
        c.component_event(id, EventKind::Press, &EventPayload::None);
        texts.extend(super::views::texts(&c.commit().unwrap()));
    }
    if named && !registered {
        let mut registry = Registry::new();
        registry.register::<Reader>();
        c.extend_components(registry);
        texts.extend(super::views::texts(&c.commit().unwrap()));
    }
    texts
}

/// A component element reads the context of where it is placed, then
/// what only the code that built it sees: made by type or by name, at
/// once or once its set registers it later, whether a component below
/// that code places it or one above. Where both provide a type, the
/// placement's wins.
#[test]
fn a_component_reads_the_context_where_its_element_is_built() {
    for (named, registered) in [(false, false), (true, true), (true, false)] {
        let case = format!("named: {named}, registered: {registered}");
        assert_eq!(
            run(named, registered, Root::of::<InSheet>(), false),
            ["caller sheet sheet"],
            "{case}"
        );
        assert_eq!(
            run(named, registered, Root::of::<Stack>(), true),
            ["caller stack stack"],
            "{case}"
        );
    }
}
