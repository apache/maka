use std::{cell::Cell, rc::Rc};

use serde_json::json;

use super::*;
use crate::{
    Prop,
    element::{Component, Props, Registry, Root, Scope},
    prelude::*,
};

pub(super) fn texts(batch: &MountBatch) -> Vec<String> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.text.clone()),
            _ => None,
        })
        .collect()
}

pub(super) fn root_host(batch: &MountBatch) -> NodeId {
    batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Insert {
                parent: ROOT_ID,
                child,
                ..
            } => Some(*child),
            _ => None,
        })
        .expect("the root's host is in the root view")
}

/// The node showing text `content`.
fn text_node(batch: &MountBatch, content: &str) -> NodeId {
    batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { id, text, .. } if text.text == content => Some(*id),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no text {content:?}"))
}

/// The native parent of node `id`.
fn native_parent<M: TextEngine>(c: &Core<M>, id: NodeId) -> Option<NodeId> {
    let key = c.key(id).expect("a node");
    let parent = c.nodes[key as usize].parent;
    (parent != NO_KEY).then(|| c.nodes[parent as usize].id)
}

/// Counts presses: the text is a binding, nothing renders again.
#[derive(Default)]
struct Counter;

#[derive(Clone, PartialEq, Props)]
struct CounterProps {
    #[prop(default = "Taps".into())]
    label: crate::element::Prop<SharedString>,
}

#[derive(Event)]
enum CounterEvent {
    Tap(u32),
}

impl Component for Counter {
    type Props = CounterProps;
    type Event = CounterEvent;

    fn view(props: CounterProps, cx: Scope<CounterEvent>) -> impl IntoElement {
        let count = signal(0);
        view()
            .p_2()
            .on_press(move |_: &()| {
                count.update(|n| *n += 1);
                cx.emit(CounterEvent::Tap(count.get_untracked()));
            })
            .child(text(move || {
                format!("{} {}", props.label.get(), count.get())
            }))
            .child(text("static"))
    }
}

#[test]
fn a_view_runs_once_and_its_bindings_send_only_what_changed() {
    let mut c = core();
    c.mount_root(&Root::new::<Counter>(|| CounterProps {
        label: "Hits".into(),
    }));
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["Hits 0", "static"]);
    let host = root_host(&batch);
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["Hits 1"], "one text changed");
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Create { .. } | MountItem::Delete { .. })),
        "no node made or freed: {:?}",
        batch.items
    );
}

/// Two listeners of one event on one element, and of a nested
/// component's events, each noting itself.
#[component]
fn Twice() -> impl IntoElement {
    let log = signal(String::new());
    let note = move |c: char| log.update(|l| l.push(c));
    view()
        .on_press(move || note('a'))
        .on_press(move || note('b'))
        .child(
            Counter::element(CounterProps::default())
                .on_event(move |_: &CounterEvent| note('c'))
                .on_event(move |_: &CounterEvent| note('d')),
        )
        .child(text(move || format!("log {}", log.get())))
}

#[test]
fn every_listener_of_an_event_runs_in_order() {
    let mut c = core();
    c.mount_root(&Root::new::<Twice>(|| ()));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    let counter = native_parent(&c, text_node(&batch, "Taps 0")).unwrap();
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["log ab"]);
    assert!(c.component_event(counter, EventKind::Press, &EventPayload::None));
    assert!(texts(&c.commit().unwrap()).contains(&"log abcd".to_owned()));
}

#[derive(Event)]
enum ChooserEvent {
    Press,
    Pick(u32),
    Placed { at: u32 },
}

/// Emits each of its events on a press: a press, the pick 7, the
/// placement at 9.
#[component]
fn Chooser(cx: Scope<ChooserEvent>) -> impl IntoElement {
    view().child(text("choose")).on_press(move || {
        cx.emit(ChooserEvent::Press);
        cx.emit(ChooserEvent::Pick(7));
        cx.emit(ChooserEvent::Placed { at: 9 });
    })
}

/// A [`Chooser`] heard through its events' listener methods.
#[component]
fn Chosen() -> impl IntoElement {
    let log = signal(String::new());
    let note = move |s: String| log.update(|l| l.push_str(&s));
    view()
        .child(
            chooser()
                .on_press(move || note("press ".into()))
                .on_press(move |_: &()| note("again ".into()))
                .on_pick(move |index: &u32| note(format!("pick {index} ")))
                .on_placed(move |event: &ChooserEvent| {
                    if let ChooserEvent::Placed { at } = event {
                        note(format!("placed {at}"));
                    }
                }),
        )
        .child(text(move || format!("log {}", log.get())))
}

#[test]
fn a_components_listener_methods_hear_their_event_and_its_data() {
    let mut c = core();
    c.mount_root(&Root::new::<Chosen>(|| ()));
    let batch = c.commit().unwrap();
    let chooser = native_parent(&c, text_node(&batch, "choose")).unwrap();
    assert!(c.component_event(chooser, EventKind::Press, &EventPayload::None));
    assert_eq!(
        texts(&c.commit().unwrap()),
        ["log press again pick 7 placed 9"]
    );
}

#[derive(Event)]
enum WatchedEvent {
    Heard(bool),
}

/// Reports on a press whether anyone hears it, and shows it.
#[component]
fn Watcher(cx: Scope<WatchedEvent>) -> impl IntoElement {
    let heard = signal(None::<bool>);
    view()
        .child(text("watch"))
        .on_press(move || {
            let listened = cx.has_listeners();
            heard.set(Some(listened));
            cx.emit(WatchedEvent::Heard(listened));
        })
        .child(text(move || match heard.get() {
            Some(listened) => format!("listened {listened}"),
            None => "listened ?".to_owned(),
        }))
}

/// A [`Watcher`] with a listener on its event.
#[component]
fn Heard() -> impl IntoElement {
    view().child(watcher().on_heard(move |_: &bool| {}))
}

/// A [`Watcher`] nobody listens to, and the same watched again once a
/// listener comes and goes ([`ToggleWatched`]).
#[component]
fn Unheard() -> impl IntoElement {
    view().child(watcher())
}

#[component]
fn ToggleWatched() -> impl IntoElement {
    let on = signal(true);
    view()
        .child(dynamic(move || {
            if on.get() {
                watcher().on_heard(move |_: &bool| {}).into_element()
            } else {
                watcher().into_element()
            }
        }))
        .child(text("toggle").on_press(move || on.update(|v| *v = !*v)))
}

#[test]
fn has_listeners_tracks_the_registered_handlers() {
    let mut c = core();
    c.mount_root(&Root::new::<Heard>(|| ()));
    let batch = c.commit().unwrap();
    let watch = native_parent(&c, text_node(&batch, "watch")).unwrap();
    assert!(c.component_event(watch, EventKind::Press, &EventPayload::None));
    assert!(texts(&c.commit().unwrap()).contains(&"listened true".to_owned()));

    let mut c = core();
    c.mount_root(&Root::new::<Unheard>(|| ()));
    let batch = c.commit().unwrap();
    let watch = native_parent(&c, text_node(&batch, "watch")).unwrap();
    assert!(c.component_event(watch, EventKind::Press, &EventPayload::None));
    assert!(texts(&c.commit().unwrap()).contains(&"listened false".to_owned()));

    let mut c = core();
    c.mount_root(&Root::new::<ToggleWatched>(|| ()));
    let batch = c.commit().unwrap();
    let toggle = text_node(&batch, "toggle");
    let watch = native_parent(&c, text_node(&batch, "watch")).unwrap();
    assert!(c.component_event(watch, EventKind::Press, &EventPayload::None));
    assert!(texts(&c.commit().unwrap()).contains(&"listened true".to_owned()));
    assert!(c.component_event(toggle, EventKind::Press, &EventPayload::None));
    // The toggle took the listener away (and remade the watcher): the
    // new watcher's press now finds none.
    let watch = match c.commit() {
        Some(batch) => native_parent(&c, text_node(&batch, "watch")).unwrap_or(watch),
        None => watch,
    };
    assert!(c.component_event(watch, EventKind::Press, &EventPayload::None));
    assert!(texts(&c.commit().unwrap()).contains(&"listened false".to_owned()));
}

/// A region made again with what it read: its pressable text is kept
/// (the same node), its listener the new run's.
#[component]
fn Rerun() -> impl IntoElement {
    let log = signal(String::new());
    let run = signal(0);
    view()
        .child(dynamic(move || {
            let at = run.get();
            text("tap").on_press(move || log.update(|l| l.push_str(&at.to_string())))
        }))
        .child(text("again").on_press(move || run.update(|r| *r += 1)))
        .child(text(move || format!("log {}", log.get())))
}

#[test]
fn a_node_made_again_hears_only_its_new_listeners() {
    let mut c = core();
    c.mount_root(&Root::new::<Rerun>(|| ()));
    let batch = c.commit().unwrap();
    let (tap, again) = (text_node(&batch, "tap"), text_node(&batch, "again"));
    for _ in 0..3 {
        assert!(c.component_event(again, EventKind::Press, &EventPayload::None));
        let _ = c.commit();
    }
    assert!(c.component_event(tap, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["log 3"]);
}

/// Rebuilds a text with fresh bindings, then with static values, then
/// without its optional style and label.
#[component]
fn ReboundText() -> impl IntoElement {
    let run = signal(0_u8);
    let current = signal(None::<Signal<bool>>);
    view()
        .child(text("break").on_press(move || {
            current.get_untracked().unwrap().set(true);
        }))
        .child(text("switch").on_press(move || run.update(|n| *n += 1)))
        .child(dynamic(move || {
            let at = run.get();
            if at >= 4 {
                return text("fine").into_element();
            }
            if at == 3 {
                return text("fine")
                    .text_color(rgb(0x808080))
                    .label("fine")
                    .into_element();
            }
            let bad = signal(false);
            current.set(Some(bad));
            text(move || if bad.get() { "bad" } else { "fine" })
                .text_color(move || {
                    if bad.get() {
                        rgb(0xff0000)
                    } else {
                        rgb(0x808080)
                    }
                })
                .style_when(bad, |s| s.opacity(0.5))
                .label(move || if bad.get() { "bad" } else { "fine" })
                .into_element()
        }))
}

#[test]
fn reused_nodes_diff_against_their_latest_bound_values() {
    let mut c = core();
    c.mount_root(&Root::of::<ReboundText>());
    let batch = c.commit().unwrap();
    let (break_it, switch, line) = (
        text_node(&batch, "break"),
        text_node(&batch, "switch"),
        text_node(&batch, "fine"),
    );
    assert!(c.component_event(switch, EventKind::Press, &EventPayload::None));
    assert!(
        c.commit().is_none(),
        "unchanged bindings send no mount items"
    );
    for _ in 0..2 {
        assert!(c.component_event(break_it, EventKind::Press, &EventPayload::None));
        let batch = c.commit().unwrap();
        assert!(batch.items.iter().any(|i| matches!(i,
                MountItem::Text { id, text, .. }
                    if *id == line && text.text == "bad" && text.spans[0].style.color == crate::Color(0xff0000ff)
            )));
        assert!(batch.items.iter().any(|i| matches!(i,
                MountItem::AccessibilityLabel { id, label } if *id == line && label.as_deref() == Some("bad")
            )));

        assert!(c.component_event(switch, EventKind::Press, &EventPayload::None));
        let batch = c.commit().expect("the new run resets the bound values");
        assert!(batch.items.iter().any(|i| matches!(i,
                MountItem::Text { id, text, .. }
                    if *id == line && text.text == "fine" && text.spans[0].style.color == crate::Color(0x808080ff)
            )), "the reused text resets its content and color: {:?}", batch.items);
        assert!(batch.items.iter().any(|i| matches!(i,
                MountItem::AccessibilityLabel { id, label } if *id == line && label.as_deref() == Some("fine")
            )));
        assert_eq!(view_style_of(&batch, line).unwrap().opacity, 1.0);
        assert!(
            !batch
                .items
                .iter()
                .any(|i| matches!(i, MountItem::Create { .. } | MountItem::Delete { .. })),
            "the node is reused"
        );
    }
    // Static values remain cheap, including after the binding was removed.
    assert!(c.component_event(switch, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(i,
        MountItem::AccessibilityLabel { id, label } if *id == line && label.is_none()
    )));
    assert!(c.component_event(switch, EventKind::Press, &EventPayload::None));
    assert!(c.commit().is_none(), "unchanged values send no mount items");
}

#[test]
fn a_prop_from_js_reaches_only_what_reads_it() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Counter>();
    c.set_components(registry);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Counter>().into()),
            },
            Op::SetProp {
                id: 2,
                prop: rust_prop::<CounterProps>("label", Some(json!("Hits"))),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    assert_eq!(texts(&c.commit().unwrap()), ["Hits 0", "static"]);
    c.apply(Op::SetProp {
        id: 2,
        prop: rust_prop::<CounterProps>("label", Some(json!("Runs"))),
    })
    .unwrap();
    assert_eq!(texts(&c.commit().unwrap()), ["Runs 0"]);
    // Its events reach JS.
    assert!(c.component_event(2, EventKind::Press, &EventPayload::None));
    c.commit();
    let events = js_events(&mut c);
    assert!(events.iter().any(|(id, kind, payload)| *id == 2
            && *kind == EventKind::NativeEvent
            && matches!(payload, EventPayload::Native { name, data } if &**name == "tap" && *data == json!({ "value": 1 }))));
}

/// Shows one branch or the other.
#[derive(Default)]
struct Toggle;

#[derive(Clone, PartialEq, Props)]
struct ToggleProps {}

thread_local! {
    static CLEANED: Cell<u32> = const { Cell::new(0) };
}

impl Component for Toggle {
    type Props = ToggleProps;
    type Event = NoEvent;

    fn view(_: ToggleProps, _: Scope<NoEvent>) -> impl IntoElement {
        let on = signal(false);
        view()
            .on_press(move |_: &()| on.update(|v| *v = !*v))
            .child(text("before"))
            .child(
                when(on, || {
                    cleanup(|| CLEANED.with(|c| c.set(c.get() + 1)));
                    text("on")
                })
                .otherwise(|| text("off")),
            )
            .child(text("after"))
    }
}

/// The texts under `parent`, in order (by the inserts of `batch` and
/// those before).
fn order(c: &Core<FakeEngine>, parent: NodeId) -> Vec<String> {
    let key = c.key(parent).unwrap();
    c.nodes[key as usize]
        .children
        .iter()
        .filter_map(|&k| {
            let node = &c.nodes[k as usize];
            node.children
                .first()
                .map(|&raw| c.nodes[raw as usize].text.clone())
                .or_else(|| c.folded_text(c.key(node.id).unwrap()).map(str::to_owned))
        })
        .collect()
}

#[test]
fn if_makes_the_branch_it_flips_to_in_place_and_drops_the_other() {
    let mut c = core();
    c.mount_root(&Root::new::<Toggle>(|| ToggleProps {}));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    assert_eq!(order(&c, host), ["before", "off", "after"]);
    c.component_event(host, EventKind::Press, &EventPayload::None);
    c.commit();
    assert_eq!(order(&c, host), ["before", "on", "after"]);
    c.component_event(host, EventKind::Press, &EventPayload::None);
    c.commit();
    assert_eq!(order(&c, host), ["before", "off", "after"]);
    assert_eq!(CLEANED.with(Cell::get), 1, "the branch's cleanup ran");
}

/// What the first row of a page has.
#[derive(Clone, Copy, Debug, PartialEq)]
enum First {
    Plain,
    Ref,
    Alert,
    Focus,
    /// A plain row; the page after animates the layout once it rendered.
    Animated,
}

thread_local! {
    static PAGE_ROWS: Cell<usize> = const { Cell::new(0) };
    static PAGE_FIRST: Cell<First> = const { Cell::new(First::Plain) };
}

/// Two pages, the first of `PAGE_ROWS` rows.
#[component]
fn Pages() -> impl IntoElement {
    let second = signal(false);
    view()
        .on_press(move |_: &()| second.update(|v| *v = !*v))
        .child(
            when(second, || {
                if PAGE_FIRST.get() == First::Animated {
                    crate::element::after_render(|| {
                        crate::element::animate_layout(crate::LayoutAnimation {
                            create: None,
                            update: None,
                            delete: Some(crate::LayoutTransition::new(
                                crate::LayoutCurve::EaseOut,
                                150.0,
                            )),
                        });
                    });
                }
                view().child(text("second"))
            })
            .otherwise(|| {
                let row = element_ref();
                view().child(each(
                    || (0..PAGE_ROWS.get()).collect::<Vec<_>>(),
                    |i: &usize| *i,
                    move |i, _| {
                        let el = view().child(text(move || format!("row {}", i.get())));
                        match PAGE_FIRST.get() {
                            _ if i.get_untracked() > 0 => el,
                            First::Plain | First::Animated => el,
                            First::Ref => el.element_ref(&row),
                            First::Alert => el.role(crate::AccessibilityRole::Alert),
                            First::Focus => el.focusable(true).on_blur(|_: &_| {}),
                        }
                    },
                ))
            }),
        )
}

/// Flips the pages and returns the counts of `Remove` and `Delete` items of
/// the commit, and whether it left a page to release.
fn flip_page(c: &mut Core<FakeEngine>, host: NodeId) -> (usize, usize, bool) {
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let (removed, deleted) = gone(&batch);
    (removed, deleted, c.has_parted_pages())
}

fn gone(batch: &MountBatch) -> (usize, usize) {
    let count = |f: fn(&MountItem) -> bool| batch.items.iter().filter(|i| f(i)).count();
    (
        count(|i| matches!(i, MountItem::Remove { .. })),
        count(|i| matches!(i, MountItem::Delete { .. })),
    )
}

fn mount_pages(rows: usize, first: First, parting: bool) -> (Core<FakeEngine>, NodeId) {
    PAGE_ROWS.set(rows);
    PAGE_FIRST.set(first);
    let mut c = core();
    c.set_page_parting(parting);
    c.mount_root(&Root::of::<Pages>());
    let host = root_host(&c.commit().unwrap());
    (c, host)
}

#[test]
fn a_large_page_replaced_is_released_by_the_commit_after() {
    let (mut c, host) = mount_pages(100, First::Plain, true);
    let nodes = c.nodes.len();
    // The page's view becomes the next page's; its 100 rows of a view and
    // a text leave it.
    assert_eq!(flip_page(&mut c, host), (100, 0, true));
    let batch = c.commit().expect("the release");
    assert_eq!(gone(&batch), (0, 200));
    assert_eq!(batch.items.len(), 200, "nothing else changes");
    assert!(!c.has_parted_pages());
    assert!(c.commit().is_none(), "nothing is left to do");
    assert!(c.components.regions.len() <= 2, "its regions went");
    let second = c.nodes.len();
    // There and back again: nothing is kept of either page.
    for _ in 0..3 {
        flip_page(&mut c, host);
        c.commit();
        assert_eq!(c.nodes.len(), nodes);
        flip_page(&mut c, host);
        c.commit();
    }
    // Flipped back by the commit that releases it: a new page all the same.
    c.component_event(host, EventKind::Press, &EventPayload::None);
    c.commit();
    c.component_event(host, EventKind::Press, &EventPayload::None);
    c.commit();
    assert!(c.has_parted_pages());
    c.commit();
    assert_eq!(c.nodes.len(), second);
}

#[test]
fn what_can_be_told_apart_from_a_plain_page_is_released_at_once() {
    // Small, not asked for, or one something may still look at.
    for (rows, first, parting) in [
        (10, First::Plain, true),
        (100, First::Plain, false),
        (100, First::Ref, true),
        (100, First::Alert, true),
        (100, First::Focus, true),
        (100, First::Animated, true),
    ] {
        let (mut c, host) = mount_pages(rows, first, parting);
        if first == First::Focus {
            let row = c
                .nodes
                .iter()
                .find(|n| n.1.events.contains(EventKind::Blur));
            let row = row.expect("the row that hears a blur").1.id;
            c.set_states(row, crate::tailwind::state::FOCUSED);
            c.commit();
        }
        let (removed, deleted, left) = flip_page(&mut c, host);
        assert_eq!((deleted, left), (2 * rows, false), "{rows} {first:?}");
        // The animation comes once the page was parted with.
        let parted = if first == First::Animated { rows } else { 0 };
        assert_eq!(removed, parted, "{rows} {first:?}");
    }
}

/// A focusable view and a large page beside it, which leave together.
#[component]
fn FocusBesidePage() -> impl IntoElement {
    let on = signal(true);
    view()
        .on_press(move |_: &()| on.set(false))
        .child(when(on, || view().focusable(true).on_blur(|_: &_| {})))
        .child(when(on, || {
            view().children((0..100).map(|i| view().child(text(format!("row {i}")))))
        }))
}

#[test]
fn a_large_page_leaves_after_the_view_with_the_focus() {
    let mut c = core();
    c.set_page_parting(true);
    c.mount_root(&Root::of::<FocusBesidePage>());
    let host = root_host(&c.commit().unwrap());
    let focused = c
        .nodes
        .iter()
        .find(|n| n.1.events.contains(EventKind::Blur));
    let focused = focused.expect("the view that hears a blur").1.id;
    c.set_states(focused, crate::tailwind::state::FOCUSED);
    c.commit();
    // The focused view is freed first: the page is asked about a focus
    // whose node is gone.
    let (_, deleted, left) = flip_page(&mut c, host);
    assert_eq!((deleted, left), (1, true));
    let batch = c.commit().expect("the release");
    assert_eq!(gone(&batch), (0, 201));
    assert!(c.focus.is_none());
}

/// Flips its branch there and back in one listener: each branch is a
/// component with a prop.
#[derive(Default)]
struct Flicker;

#[derive(Clone, PartialEq, Props)]
struct FlickerProps {}

impl Component for Flicker {
    type Props = FlickerProps;
    type Event = NoEvent;

    fn view(_: FlickerProps, _: Scope<NoEvent>) -> impl IntoElement {
        let on = signal(false);
        view()
            .on_press(move |_: &()| {
                on.set(true);
                on.set(false);
            })
            .child(
                when(on, || Counter::element(CounterProps { label: "On".into() })).otherwise(
                    || {
                        Counter::element(CounterProps {
                            label: "Off".into(),
                        })
                    },
                ),
            )
    }
}

#[test]
fn a_region_run_replaced_before_it_applied_is_never_applied() {
    let mut c = core();
    c.mount_root(&Root::new::<Flicker>(|| FlickerProps {}));
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["Off 0", "static"]);
    let host = root_host(&batch);
    // The "on" run's props went with it before the core applied it:
    // only the "off" run applies, to the same counter.
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let texts = c.commit().map(|batch| texts(&batch)).unwrap_or_default();
    assert!(!texts.iter().any(|t| t.starts_with("On")), "{texts:?}");
}

#[component]
fn RetainedLayoutListener() -> impl IntoElement {
    let count = signal(0_u32);
    let listener: Listener<Bounds<Points>> =
        (move |_: &Bounds<Points>| count.update(|n| *n += 1)).into();
    view().child(dynamic(move || {
        let current = count.get();
        let measured = signal(0.0_f32);
        view()
            .w(px(100.0))
            .h(px(40.0))
            .on_layout(listener.clone())
            .on_layout(move |frame: &Bounds<Points>| measured.set(frame.size.width.0))
            .child(text(move || {
                format!("count {current} width {}", measured.get())
            }))
    }))
}

#[test]
fn a_retained_layout_listener_is_not_reinitialized_with_a_new_runs_listener() {
    let mut c = core();
    c.mount_root(&Root::new::<RetainedLayoutListener>(|| ()));
    c.commit().unwrap();
    let mut shown = Vec::new();
    // Bounded: a replay to the retained listener would keep increasing
    // count and queueing another run, despite an unchanged frame.
    for _ in 0..8 {
        for (id, kind, payload) in js_events(&mut c) {
            c.component_event(id, kind, &payload);
        }
        if let Some(batch) = c.commit() {
            shown.extend(texts(&batch));
        }
    }
    assert_eq!(last_with(&shown, "count"), "count 1 width 100");
    assert!(js_events(&mut c).is_empty());
    assert!(c.commit().is_none());
}

/// A box whose layout flips a region in it; the region's node writes a
/// signal of its own run as it lays out, and logs the run.
#[component]
fn LayoutRerun() -> impl IntoElement {
    let width = signal(100.0_f32);
    let wide = signal(false);
    let log = signal(String::new());
    view()
        .child(text("grow").on_press(move || width.update(|w| *w += 100.0)))
        .child(
            view()
                .w(move || px(width.get()))
                .h(px(40.0))
                .on_layout(move |b: &Bounds<Points>| wide.set(b.size.width.0 > 150.0))
                .child(dynamic(move || {
                    let is_wide = wide.get();
                    let size = signal(0.0_f32);
                    view()
                        .w_full()
                        .h(px(20.0))
                        .on_layout(move |b: &Bounds<Points>| {
                            log.update(|l| l.push_str(if is_wide { "W" } else { "n" }));
                            size.set(b.size.width.0);
                        })
                        .child(text(move || format!("wide {is_wide} inner {}", size.get())))
                })),
        )
        .child(text(move || format!("log {}", log.get())))
}

/// Hands the core's events to the components and commits, as the
/// engine does, until nothing changes: the texts the batches set, in
/// order.
fn settle(c: &mut Core<FakeEngine>) -> Vec<String> {
    let mut texts_set = Vec::new();
    loop {
        for (id, kind, payload) in js_events(c) {
            c.component_event(id, kind, &payload);
        }
        let Some(batch) = c.commit() else {
            return texts_set;
        };
        texts_set.extend(texts(&batch));
    }
}

/// The last of `texts` starting with `prefix`.
fn last_with<'a>(texts: &'a [String], prefix: &str) -> &'a str {
    texts
        .iter()
        .rev()
        .find(|t| t.starts_with(prefix))
        .unwrap_or_else(|| panic!("no {prefix:?} in {texts:?}"))
}

#[test]
fn a_layout_queued_for_a_replaced_runs_node_does_not_reach_its_listener() {
    let mut c = core();
    c.mount_root(&Root::new::<LayoutRerun>(|| ()));
    let batch = c.commit().unwrap();
    let grow = text_node(&batch, "grow");
    let set = settle(&mut c);
    assert_eq!(last_with(&set, "wide"), "wide false inner 100");
    assert_eq!(last_with(&set, "log"), "log n");
    // The box's layout and the region's node's come in one pass: the
    // box's flips the region, whose old run goes (its `size` with it)
    // before the old node's layout is handed out. That listener no
    // longer runs; the new run's hears the node's frame once it is
    // mounted.
    assert!(c.component_event(grow, EventKind::Press, &EventPayload::None));
    let set = settle(&mut c);
    assert_eq!(last_with(&set, "wide"), "wide true inner 200");
    assert_eq!(last_with(&set, "log"), "log nW");
}

/// A list of rows by key.
#[derive(Default)]
struct Rows;

#[derive(Clone, PartialEq, Props)]
struct RowsProps {}

thread_local! {
    static MADE: Cell<u32> = const { Cell::new(0) };
    static ITEMS: Cell<Option<Signal<Vec<u32>>>> = const { Cell::new(None) };
}

impl Component for Rows {
    type Props = RowsProps;
    type Event = NoEvent;

    fn view(_: RowsProps, _: Scope<NoEvent>) -> impl IntoElement {
        let items = signal(vec![1, 2, 3]);
        ITEMS.with(|i| i.set(Some(items)));
        view().child(each(
            items,
            |n| *n,
            |item, index| {
                MADE.with(|m| m.set(m.get() + 1));
                text(move || format!("{}@{}", item.get(), index.get()))
            },
        ))
    }
}

#[test]
fn each_keeps_the_rows_that_stay_and_makes_only_new_ones() {
    let mut c = core();
    c.mount_root(&Root::new::<Rows>(|| RowsProps {}));
    let batch = c.commit().unwrap();
    // The rows are the root view's children: the host's.
    let list = root_host(&batch);
    assert_eq!(order(&c, list), ["1@0", "2@1", "3@2"]);
    let one = text_node(&batch, "1@0");
    let items = ITEMS.with(Cell::get).unwrap();
    {
        let _entered = c.components.runtime.enter();
        items.set(vec![3, 1, 4]);
    }
    let batch = c.commit().unwrap();
    assert_eq!(order(&c, list), ["3@0", "1@1", "4@2"]);
    assert_eq!(MADE.with(Cell::get), 4, "one new row");
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Create { id, .. } if *id == one)),
        "row 1 kept its node"
    );
}

thread_local! {
    static MANY: Cell<u32> = const { Cell::new(0) };
}

/// `MANY` rows of an `each`, then a view after them.
#[derive(Default)]
struct ManyRows;

impl Component for ManyRows {
    type Props = RowsProps;
    type Event = NoEvent;

    fn view(_: RowsProps, _: Scope<NoEvent>) -> impl IntoElement {
        let items = signal((0..MANY.with(Cell::get)).collect::<Vec<_>>());
        view()
            .child(text("before"))
            .child(each(
                items,
                |n| *n,
                |item, _| text(move || item.get().to_string()),
            ))
            .child(text("after"))
    }
}

/// An `each` mounted goes in before what follows it in order: placed
/// from the last, each row went before the one placed last and moved
/// every row placed so far, the square of the rows.
#[test]
fn an_each_mounts_its_rows_in_order_before_what_follows() {
    let work = |rows: u32| {
        MANY.with(|m| m.set(rows));
        let mut c = core();
        c.mount_root(&Root::new::<ManyRows>(|| RowsProps {}));
        let batch = c.commit().unwrap();
        let host = root_host(&batch);
        let order = order(&c, host);
        assert_eq!(order.len(), rows as usize + 2);
        assert_eq!(order[1], "0");
        assert_eq!(order[rows as usize], (rows - 1).to_string());
        assert_eq!(order[rows as usize + 1], "after");
        c.components.shift_work.get()
    };
    let (few, many) = (work(400), work(1_600));
    // Four times the rows: about four times the work (sixteen before).
    assert!(
        many <= few * 6,
        "{few} children moved for 400 rows, {many} for 1,600"
    );
}

/// Rows that look alike.
#[derive(Default)]
struct AlikeRows;

impl Component for AlikeRows {
    type Props = RowsProps;
    type Event = NoEvent;

    fn view(_: RowsProps, _: Scope<NoEvent>) -> impl IntoElement {
        let items = signal(vec![1, 2, 3]);
        ITEMS.with(|i| i.set(Some(items)));
        view().child(each(
            items,
            |n| *n,
            |item, _| {
                view()
                    .h(px(20.0))
                    .flex_row()
                    .child(text(item.get_untracked().to_string()))
            },
        ))
    }
}

#[test]
fn rows_that_look_alike_keep_one_set_of_declarations() {
    let mut c = core();
    c.mount_root(&Root::new::<AlikeRows>(|| RowsProps {}));
    c.commit().unwrap();
    let kept = |c: &Core<FakeEngine>| {
        c.components
            .kept_styles()
            .into_iter()
            .cloned()
            .collect::<Vec<_>>()
    };
    let styles = kept(&c);
    assert_eq!(styles.len(), 3, "one style per row");
    assert!(styles.iter().all(|s| s.shares_declarations(&styles[0])));
    // Rows made after the first commit share them too.
    let items = ITEMS.with(Cell::get).unwrap();
    {
        let _entered = c.components.runtime.enter();
        items.set(vec![1, 2, 3, 4]);
    }
    c.commit().unwrap();
    let styles = kept(&c);
    assert_eq!(styles.len(), 4);
    assert!(styles.iter().all(|s| s.shares_declarations(&styles[0])));
}

/// A list whose rows are regions: row 2 shows nothing until `LATE`.
#[derive(Default)]
struct RegionRows;

thread_local! {
    static REGION_ITEMS: Cell<Option<Signal<Vec<u32>>>> = const { Cell::new(None) };
    static LATE: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

impl Component for RegionRows {
    type Props = RowsProps;
    type Event = NoEvent;

    fn view(_: RowsProps, _: Scope<NoEvent>) -> impl IntoElement {
        let items = signal(vec![1, 2]);
        let late = signal(false);
        REGION_ITEMS.with(|i| i.set(Some(items)));
        LATE.with(|l| l.set(Some(late)));
        view().child(each(
            items,
            |n| *n,
            move |item, index| {
                dynamic(move || {
                    let n = item.get();
                    (n != 2 || late.get()).then(|| text(format!("{n}@{}", index.get())))
                })
            },
        ))
    }
}

#[test]
fn each_keeps_rows_whose_root_is_a_region() {
    let mut c = core();
    c.mount_root(&Root::new::<RegionRows>(|| RowsProps {}));
    let batch = c.commit().unwrap();
    let list = root_host(&batch);
    assert_eq!(order(&c, list), ["1@0"]);
    let items = REGION_ITEMS.with(Cell::get).unwrap();
    let late = LATE.with(Cell::get).unwrap();
    // Row 1 stays and its region runs again (its index moved); row 2
    // stays, still empty.
    {
        let _entered = c.components.runtime.enter();
        items.set(vec![3, 1, 2]);
    }
    c.commit();
    assert_eq!(order(&c, list), ["3@0", "1@1"]);
    // Row 2's region, kept empty, shows its row now.
    {
        let _entered = c.components.runtime.enter();
        late.set(true);
    }
    c.commit();
    assert_eq!(order(&c, list), ["3@0", "1@1", "2@2"]);
    // Rows kept as they are, a new one after them.
    {
        let _entered = c.components.runtime.enter();
        items.set(vec![3, 1, 2, 4]);
    }
    c.commit();
    assert_eq!(order(&c, list), ["3@0", "1@1", "2@2", "4@3"]);
}

thread_local! {
    /// The rows `ScrolledRows` made, by item.
    static MADE_ROWS: std::cell::RefCell<Vec<u32>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 200 rows 20 high in a scroll view 100 high.
#[component]
fn ScrolledRows() -> impl IntoElement {
    let items = signal((0..200u32).collect::<Vec<_>>());
    scroll().h(px(100.0)).child(view().child(each(
        items,
        |n| *n,
        |item, _| {
            let n = item.get_untracked();
            MADE_ROWS.with(|m| m.borrow_mut().push(n));
            view().h(px(20.0)).child(text(format!("row {n}")))
        },
    )))
}

/// 100 rows in a zoomable scroll view, which culls nothing.
#[component]
fn ZoomedRows() -> impl IntoElement {
    let items = signal((0..100u32).collect::<Vec<_>>());
    scroll()
        .h(px(100.0))
        .zoom_range(1.0, 3.0)
        .child(view().child(each(
            items,
            |n| *n,
            |item, _| {
                let n = item.get_untracked();
                MADE_ROWS.with(|m| m.borrow_mut().push(n));
                view().h(px(20.0)).child(text(format!("row {n}")))
            },
        )))
}

#[test]
fn each_in_a_scroll_view_that_culls_nothing_makes_every_row() {
    MADE_ROWS.with(|m| m.borrow_mut().clear());
    let mut c = core();
    c.mount_root(&Root::new::<ZoomedRows>(|| ()));
    c.commit();
    let mut made = MADE_ROWS.with(|m| m.borrow().clone());
    made.sort_unstable();
    assert_eq!(made, (0..100).collect::<Vec<_>>());
    assert!(!c.has_due_answers());
}

#[test]
fn each_in_a_scroll_view_makes_rows_as_they_come_near() {
    MADE_ROWS.with(|m| m.borrow_mut().clear());
    let mut c = core();
    c.mount_root(&Root::new::<ScrolledRows>(|| ()));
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
    // The first rows fill the viewport and more: the others wait.
    let made = MADE_ROWS.with(|m| m.borrow().clone());
    assert_eq!(made, (0..32).collect::<Vec<_>>());
    // The rows that wait are sized like those made: the content is as
    // long as all the rows.
    let content = c.measure(scroller).unwrap();
    assert!(content.frame.size.height.0 > 0.0);
    // Scrolled to row 100: the rows around it are made.
    c.set_scroll_offset(scroller, point(Points::ZERO, Points(2000.0)), 0);
    for _ in 0..4 {
        c.commit();
        if !c.has_due_answers() {
            break;
        }
    }
    let made = MADE_ROWS.with(|m| m.borrow().clone());
    assert!(made.contains(&100) && made.contains(&104), "{made:?}");
    assert!(made.len() < 200, "{}", made.len());
    assert!(!c.has_due_answers());
}

thread_local! {
    static GROUP: Cell<Option<Signal<Vec<u32>>>> = const { Cell::new(None) };
    static OTHERS: Cell<Option<Signal<Vec<u32>>>> = const { Cell::new(None) };
    /// How often the core asked the order watch for its elements.
    static LOOKS: Cell<u32> = const { Cell::new(0) };
    static HEARD: std::cell::RefCell<Vec<Vec<usize>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A group of three keyed rows whose order a watch follows, beside
/// three keyed rows of no group.
#[component]
fn WatchedRows() -> impl IntoElement {
    let refs: Rc<Vec<crate::element::ElementRef>> =
        Rc::new((0..3).map(|_| element_ref()).collect());
    let group = signal(vec![1u32, 2, 3]);
    let others = signal(vec![1u32, 2, 3]);
    GROUP.with(|g| g.set(Some(group)));
    OTHERS.with(|o| o.set(Some(others)));
    let listed = refs.clone();
    let _ = crate::element::watch_order(
        move || {
            LOOKS.with(|l| l.set(l.get() + 1));
            listed.to_vec()
        },
        |order| HEARD.with(|h| h.borrow_mut().push(order.to_vec())),
    );
    view()
        .child(view().child(each(
            group,
            |n| *n,
            move |item, _| view().element_ref(&refs[item.get_untracked() as usize - 1]),
        )))
        .child(view().child(each(
            others,
            |n| *n,
            |item, _| text(move || item.get().to_string()),
        )))
}

#[test]
fn an_order_watch_looks_again_only_at_moves_among_its_elements() {
    let mut c = core();
    c.mount_root(&Root::new::<WatchedRows>(|| ()));
    c.commit().unwrap();
    let looks = LOOKS.with(Cell::get);
    assert!(looks >= 1, "looked at as it is made");
    assert!(HEARD.with(|h| h.borrow().is_empty()), "in order already");
    let (group, others) = (
        GROUP.with(Cell::get).unwrap(),
        OTHERS.with(Cell::get).unwrap(),
    );
    // Rows of no group reordered: the watch is not asked.
    {
        let _entered = c.components.runtime.enter();
        others.set(vec![3, 1, 2]);
    }
    c.commit().unwrap();
    assert_eq!(LOOKS.with(Cell::get), looks, "a move outside the group");
    assert!(HEARD.with(|h| h.borrow().is_empty()));
    // The group's rows reordered: the handler hears the tree's order.
    {
        let _entered = c.components.runtime.enter();
        group.set(vec![3, 1, 2]);
    }
    c.commit().unwrap();
    assert_eq!(LOOKS.with(Cell::get), looks + 1, "a move inside the group");
    assert_eq!(HEARD.with(|h| h.borrow().clone()), [vec![2, 0, 1]]);
}

thread_local! {
    static OPEN: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
    static AWAY: std::cell::RefCell<Vec<Vec<bool>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[derive(Clone, PartialEq, Props)]
struct FlapProps {
    open: crate::element::Prop<bool>,
    children: Children,
}

/// Places its children, made whether or not it does, in a view of its own
/// while open.
#[component]
fn Flap(props: FlapProps) -> impl IntoElement {
    view().child(when(props.open, move || view().child(props.children)))
}

/// Two watched elements beside one a flap shows.
#[component]
fn FlappedRows() -> impl IntoElement {
    let refs: Vec<crate::element::ElementRef> = (0..3).map(|_| element_ref()).collect();
    let open = signal(true);
    OPEN.with(|o| o.set(Some(open)));
    let (listed, seen) = (refs.clone(), std::cell::RefCell::new(vec![false; 3]));
    let _ = crate::element::watch_placement(
        move || listed.clone(),
        move |_, away| {
            if *seen.borrow() == away {
                return false;
            }
            *seen.borrow_mut() = away.to_vec();
            AWAY.with(|a| a.borrow_mut().push(away.to_vec()));
            true
        },
    );
    view()
        .child(view().element_ref(&refs[0]))
        .child(flap().open(open).child(view().element_ref(&refs[1])))
        .child(view().element_ref(&refs[2]))
}

#[test]
fn a_placement_watch_hears_an_element_leave_with_a_released_wrapper_and_come_back() {
    let mut c = core();
    c.mount_root(&Root::new::<FlappedRows>(|| ()));
    c.commit().unwrap();
    assert!(AWAY.with(|a| a.borrow().is_empty()), "all in the tree");
    for shown in [false, true] {
        {
            let _entered = c.components.runtime.enter();
            OPEN.with(Cell::get).unwrap().set(shown);
        }
        c.commit().unwrap();
    }
    assert_eq!(
        AWAY.with(|a| a.borrow().clone()),
        [vec![false, true, false], vec![false; 3]]
    );
}

thread_local! {
    static STOPS: Cell<Option<[crate::element::ElementRef; 2]>> = const { Cell::new(None) };
}

/// A flapped element and one that takes the focus only while the first is
/// out of the tree, as a group's stop moves on.
#[component]
fn FlappedStop() -> impl IntoElement {
    let refs = [element_ref(), element_ref()];
    let (open, away) = (signal(true), signal(false));
    OPEN.with(|o| o.set(Some(open)));
    STOPS.with(|s| s.set(Some(refs)));
    let _ = crate::element::watch_placement(
        move || refs.to_vec(),
        move |_, out| {
            let changed = away.get_untracked() != out[0];
            away.set(out[0]);
            changed
        },
    );
    view()
        .child(flap().open(open).child(view().element_ref(&refs[0])))
        .child(view().element_ref(&refs[1]).focusable(away))
}

/// An element, and an input that is enabled only once the first is laid out
/// wide.
#[component]
fn MeasuredStop() -> impl IntoElement {
    let refs = [element_ref(), element_ref()];
    let (open, wide) = (signal(true), signal(false));
    OPEN.with(|o| o.set(Some(open)));
    STOPS.with(|s| s.set(Some(refs)));
    crate::element::watch_measure(
        move || refs[0].node(),
        move |m, _| {
            let now = m.frame.size.width > px(50.0);
            if wide.get_untracked() != now {
                wide.set(now);
            }
        },
    );
    view()
        .child(
            view()
                .element_ref(&refs[0])
                .focusable(true)
                .h(px(10.0))
                .w(move || if open.get() { px(10.0) } else { px(100.0) }),
        )
        .child(input().element_ref(&refs[1]).disabled(move || !wide.get()))
}

/// Mounts `C`, closes it and runs `ask` in the same commit: the ids of its
/// two stops and the batch.
fn close_and<C: crate::element::Component<Props = ()>>(
    ask: impl FnOnce([crate::element::ElementRef; 2]),
) -> ([NodeId; 2], Vec<MountItem>) {
    let mut c = core();
    c.mount_root(&Root::new::<C>(|| ()));
    c.commit().unwrap();
    let stops = STOPS.with(Cell::get).unwrap();
    let ids = {
        let _entered = c.components.runtime.enter();
        let ids = stops.map(|s| s.node().unwrap());
        OPEN.with(Cell::get).unwrap().set(false);
        ask(stops);
        ids
    };
    (ids, c.commit().unwrap().items)
}

/// The commands of `items`, in order.
fn commands(items: &[MountItem]) -> Vec<(NodeId, crate::Command)> {
    items
        .iter()
        .filter_map(|i| match i {
            MountItem::Command { id, command } => Some((*id, command.clone())),
            _ => None,
        })
        .collect()
}

/// Whether view `id` takes the focus as its focus comes, by the items before.
fn takes_focus_in_time(items: &[MountItem], id: NodeId) -> bool {
    let focus = items
        .iter()
        .position(|i| {
            matches!(i, MountItem::Command { id: to, command: crate::Command::Focus } if *to == id)
        })
        .expect("the focus goes out");
    items[..focus]
        .iter()
        .rev()
        .find_map(|i| match i {
            MountItem::ViewProps { id: to, props } if *to == id => Some(props.focus_stop(true)),
            _ => None,
        })
        .unwrap_or(false)
}

/// The platforms take a batch's items in order, and refuse a focus to a view
/// that does not take it yet: what a later round of the commit makes of the
/// view goes out before its focus.
#[test]
fn a_focused_view_is_told_first_that_it_takes_the_focus() {
    // What an order watch changes, at the end of the round.
    let ([_, next], items) = close_and::<FlappedStop>(|[_, next]| next.focus());
    assert!(takes_focus_in_time(&items, next), "{items:?}");
    // What the layout changes.
    let ([_, field], items) = close_and::<MeasuredStop>(|[_, field]| field.focus());
    assert!(takes_focus_in_time(&items, field), "{items:?}");
}

/// The commands go out as the app gave them, the last word on the focus last.
#[test]
fn a_focus_waiting_for_its_view_keeps_its_place_among_the_commands() {
    use crate::Command;
    let ([first, field], items) = close_and::<MeasuredStop>(|[first, field]| {
        field.focus();
        field.set_selection(1, 2);
        first.focus();
        field.blur();
    });
    assert!(takes_focus_in_time(&items, field), "{items:?}");
    assert_eq!(
        commands(&items),
        [
            (field, Command::Focus),
            (field, Command::SetSelection { start: 1, end: 2 }),
            (first, Command::Focus),
            (field, Command::Blur),
        ]
    );
}

thread_local! {
    static ACTIVE_ROW: Cell<Option<Signal<Option<usize>>>> = const { Cell::new(None) };
    static ROWS: Cell<Option<Signal<Vec<u32>>>> = const { Cell::new(None) };
}

/// A field naming the row of a list that is active, by the rows'
/// refs, the rows rendered after it.
#[component]
fn ActiveRow() -> impl IntoElement {
    let refs: Rc<Vec<crate::element::ElementRef>> =
        Rc::new((0..3).map(|_| element_ref()).collect());
    let list = element_ref();
    let active = signal(Some(0usize));
    let rows = signal(vec![0u32, 1, 2]);
    ACTIVE_ROW.with(|a| a.set(Some(active)));
    ROWS.with(|r| r.set(Some(rows)));
    let named = refs.clone();
    view()
        .child(
            view()
                .label("field")
                .accessibility_active_descendant(move || active.get().map(|i| named[i]))
                .accessibility_controls(Some(list)),
        )
        .child(view().label("list").element_ref(&list).child(each(
            rows,
            |n| *n,
            move |item, _| {
                let n = item.get_untracked();
                view()
                    .label(format!("row{n}"))
                    .element_ref(&refs[n as usize])
            },
        )))
}

/// The ids of the views by their labels, as `batch` gives them.
fn ids_by_label(batch: &MountBatch) -> std::collections::HashMap<String, NodeId> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::ViewProps { id, props } => {
                Some((props.accessibility.label.as_deref()?.to_owned(), *id))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn rust_refs_name_active_descendants() {
    let mut c = core();
    c.mount_root(&Root::new::<ActiveRow>(|| ()));
    let batch = c.commit().unwrap();
    let ids = ids_by_label(&batch);
    let field = ids["field"];
    assert_eq!(
        super::relations_in(&batch, field),
        Some((Some(ids["row0"]), Some(ids["list"]))),
        "rows rendered after the field are named in the same batch"
    );
    let (active, rows) = (
        ACTIVE_ROW.with(Cell::get).unwrap(),
        ROWS.with(Cell::get).unwrap(),
    );
    {
        let _entered = c.components.runtime.enter();
        active.set(Some(2));
    }
    let batch = c.commit().unwrap();
    assert_eq!(
        super::relations_in(&batch, field),
        Some((Some(ids["row2"]), Some(ids["list"])))
    );
    // The row named goes: the field names none, with no change of its
    // own.
    {
        let _entered = c.components.runtime.enter();
        rows.set(vec![0, 1]);
    }
    let batch = c.commit().unwrap();
    assert_eq!(
        super::relations_in(&batch, field),
        Some((None, Some(ids["list"])))
    );
    {
        let _entered = c.components.runtime.enter();
        active.set(None);
    }
    assert_eq!(
        c.commit().and_then(|b| super::relations_in(&b, field)),
        None
    );
}

/// Made with `#[component]`: reads the appearance and a timer.
#[component]
fn Clock(_props: (), cx: Scope<NoEvent>) -> impl IntoElement {
    let ticks = signal(0);
    set_timeout(std::time::Duration::ZERO, move || ticks.set(1));
    let _ = cx.insets();
    view().child(text(move || {
        format!(
            "{} {} {}",
            if dark() { "dark" } else { "light" },
            ticks.get(),
            tokens().number("radius").unwrap()
        )
    }))
}

#[test]
fn a_function_component_reads_the_environment_and_its_timers_run() {
    let mut c = core();
    c.mount_root(&Root::new::<Clock>(|| ()));
    let batch = c.commit().unwrap();
    let shown = texts(&batch);
    assert!(shown[0].starts_with("light 0 "), "{shown:?}");
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        dark: true,
        ..Default::default()
    });
    let batch = c.commit().unwrap();
    assert!(
        texts(&batch)[0].starts_with("dark 0 "),
        "{:?}",
        texts(&batch)
    );
}

thread_local! {
    static ACCENT_RUNS: Cell<u32> = const { Cell::new(0) };
}

#[component]
fn Accent() -> impl IntoElement {
    effect(move || {
        accent_color();
        ACCENT_RUNS.with(|n| n.set(n.get() + 1));
    });
    text(move || match accent_color() {
        Some(accent) => format!("{} {}", accent.light.to_hex(), accent.dark.to_hex()),
        None => "none".into(),
    })
}

#[test]
fn the_accent_color_follows_the_system_and_notifies_only_its_readers() {
    ACCENT_RUNS.with(|n| n.set(0));
    let mut c = core();
    c.mount_root(&Root::new::<Accent>(|| ()));
    assert_eq!(texts(&c.commit().unwrap()), ["none"]);
    let mut environment = crate::element::Environment {
        accent_color: Some(AdaptiveColor::rgb(0x005fb8, 0x60cdff)),
        ..Default::default()
    };
    c.set_environment(environment);
    assert_eq!(texts(&c.commit().unwrap()), ["#005FB8 #60CDFF"]);
    assert_eq!(ACCENT_RUNS.with(Cell::get), 2);
    // Another part of the environment leaves its readers be.
    environment.font_scale = 1.5;
    c.set_environment(environment);
    c.commit();
    assert_eq!(ACCENT_RUNS.with(Cell::get), 2);
    environment.accent_color = None;
    c.set_environment(environment);
    assert_eq!(texts(&c.commit().unwrap()), ["none"]);
}

thread_local! {
    static SIZE_CLASS_RUNS: Cell<u32> = const { Cell::new(0) };
}

#[component]
fn SizeClasses() -> impl IntoElement {
    effect(move || {
        horizontal_size_class();
        SIZE_CLASS_RUNS.with(|n| n.set(n.get() + 1));
    });
    text(move || format!("{:?} {:?}", horizontal_size_class(), vertical_size_class()))
}

#[test]
fn size_classes_follow_each_axis_and_native_traits_without_redundant_notifications() {
    SIZE_CLASS_RUNS.with(|n| n.set(0));
    let mut c = core();
    let mut environment = crate::element::Environment {
        window: crate::geometry::size_pt(390.0, 844.0),
        ..Default::default()
    };
    c.set_environment(environment);
    c.mount_root(&Root::new::<SizeClasses>(|| ()));
    assert_eq!(texts(&c.commit().unwrap()), ["Compact Regular"]);
    environment.window.width = px(599.0);
    c.set_environment(environment);
    c.commit();
    assert_eq!(SIZE_CLASS_RUNS.with(Cell::get), 1);
    environment.window = crate::geometry::size_pt(600.0, 599.0);
    c.set_environment(environment);
    assert_eq!(texts(&c.commit().unwrap()), ["Regular Compact"]);
    assert_eq!(SIZE_CLASS_RUNS.with(Cell::get), 2);
    // UIKit's classes win even when the size would classify differently.
    environment.horizontal_size_class = Some(SizeClass::Compact);
    environment.vertical_size_class = Some(SizeClass::Regular);
    c.set_environment(environment);
    assert_eq!(texts(&c.commit().unwrap()), ["Compact Regular"]);
    environment.window = crate::geometry::size_pt(900.0, 900.0);
    c.set_environment(environment);
    c.commit();
    assert_eq!(SIZE_CLASS_RUNS.with(Cell::get), 3);
    environment.horizontal_size_class = None;
    c.set_environment(environment);
    assert_eq!(texts(&c.commit().unwrap()), ["Regular Regular"]);
}

thread_local! {
    static WAKE_RUNS: Cell<u32> = const { Cell::new(0) };
}

/// Shows how many times the system woke; its effect counts its runs.
#[component]
fn Waker() -> impl IntoElement {
    effect(move || {
        wake_count();
        WAKE_RUNS.with(|n| n.set(n.get() + 1));
    });
    text(move || format!("woke {}", wake_count()))
}

#[test]
fn an_effect_reading_the_wake_count_runs_again_on_each_wake_only() {
    WAKE_RUNS.with(|n| n.set(0));
    let mut c = core();
    c.mount_root(&Root::new::<Waker>(|| ()));
    assert_eq!(texts(&c.commit().unwrap()), ["woke 0"]);
    assert_eq!(WAKE_RUNS.with(Cell::get), 1);
    // Another part of the environment changes: the effect stays.
    c.set_environment(crate::element::Environment {
        dark: true,
        ..Default::default()
    });
    c.commit();
    assert_eq!(WAKE_RUNS.with(Cell::get), 1);
    c.set_environment(crate::element::Environment {
        dark: true,
        wake_count: 1,
        ..Default::default()
    });
    assert_eq!(texts(&c.commit().unwrap()), ["woke 1"]);
    assert_eq!(WAKE_RUNS.with(Cell::get), 2);
}

thread_local! {
    static RESERVED_RUNS: Cell<u32> = const { Cell::new(0) };
}

/// Shows the regions the device reserves; its effect counts its runs.
#[component]
fn Reserved() -> impl IntoElement {
    effect(move || {
        reserved_regions();
        RESERVED_RUNS.with(|n| n.set(n.get() + 1));
    });
    text(move || {
        let regions = reserved_regions();
        let shown: Vec<String> = regions
            .iter()
            .map(|r| format!("{} {}", r.kind.name(), r.bounds.right().0))
            .collect();
        format!("reserved [{}]", shown.join(", "))
    })
}

#[test]
fn the_reserved_regions_reach_components_and_notify_only_when_they_change() {
    use crate::platform::{ReservedRegion, ReservedRegionKind, ReservedRegions};
    RESERVED_RUNS.with(|n| n.set(0));
    let mut c = core();
    c.mount_root(&Root::new::<Reserved>(|| ()));
    assert_eq!(texts(&c.commit().unwrap()), ["reserved []"]);
    // Another part of the environment changes: the effect stays.
    let mut environment = crate::element::Environment {
        dark: true,
        ..Default::default()
    };
    c.set_environment(environment);
    c.commit();
    assert_eq!(RESERVED_RUNS.with(Cell::get), 1);
    // A partly folded display: its fold down the middle.
    let fold = ReservedRegion::new(
        ReservedRegionKind::Division,
        crate::geometry::Bounds::new(
            crate::geometry::point(px(460.0), px(0.0)),
            crate::geometry::size(px(31.0), px(669.0)),
        ),
    );
    environment.reserved_regions = ReservedRegions::new([fold]);
    c.set_environment(environment);
    assert_eq!(texts(&c.commit().unwrap()), ["reserved [division 491]"]);
    assert_eq!(RESERVED_RUNS.with(Cell::get), 2);
    // Fully open again.
    environment.reserved_regions = ReservedRegions::NONE;
    c.set_environment(environment);
    assert_eq!(texts(&c.commit().unwrap()), ["reserved []"]);
    assert_eq!(RESERVED_RUNS.with(Cell::get), 3);
}

#[test]
fn reserved_regions_keep_the_first_eight() {
    use crate::platform::{ReservedRegion, ReservedRegions};
    let regions = ReservedRegions::new((0..10).map(|i| ReservedRegion {
        bounds: crate::geometry::Bounds::new(
            crate::geometry::point(px(i as f32), px(0.0)),
            crate::geometry::size(px(1.0), px(1.0)),
        ),
        ..Default::default()
    }));
    assert_eq!(regions.len(), ReservedRegions::CAPACITY);
    assert_eq!(regions.as_slice()[7].bounds.origin.x, px(7.0));
    assert!(ReservedRegions::default().is_empty());
}

thread_local! {
    static NETWORK_RUNS: Cell<u32> = const { Cell::new(0) };
}

/// Shows how the device reaches the network; its effect counts its runs.
#[component]
fn NetworkLabel() -> impl IntoElement {
    effect(move || {
        network();
        NETWORK_RUNS.with(|n| n.set(n.get() + 1));
    });
    text(move || {
        let n = network();
        format!(
            "{} {} expensive={} constrained={} cellular={}",
            if n.online() { "online" } else { "offline" },
            n.kind.name(),
            n.expensive,
            n.constrained,
            n.cellular_data.name()
        )
    })
}

#[test]
fn an_effect_reading_the_network_runs_again_when_the_route_changes_only() {
    use crate::platform::{CellularData, Network, NetworkKind};
    NETWORK_RUNS.with(|n| n.set(0));
    let mut c = core();
    c.mount_root(&Root::new::<NetworkLabel>(|| ()));
    // Before the platform says: unknown, which counts as online.
    assert_eq!(
        texts(&c.commit().unwrap()),
        ["online unknown expensive=false constrained=false cellular=unknown"]
    );
    assert_eq!(NETWORK_RUNS.with(Cell::get), 1);
    // Another part of the environment changes: the effect stays.
    c.set_environment(crate::element::Environment {
        dark: true,
        ..Default::default()
    });
    c.commit();
    assert_eq!(NETWORK_RUNS.with(Cell::get), 1);
    let offline = crate::element::Environment {
        dark: true,
        network: Network::new(NetworkKind::None).cellular_data(CellularData::Unknown),
        ..Default::default()
    };
    c.set_environment(offline);
    assert_eq!(
        texts(&c.commit().unwrap()),
        ["offline none expensive=false constrained=false cellular=unknown"]
    );
    assert_eq!(NETWORK_RUNS.with(Cell::get), 2);
    // The same route reported again changes nothing.
    c.set_environment(offline);
    c.commit();
    assert_eq!(NETWORK_RUNS.with(Cell::get), 2);
    // The user allowed wireless data, and the phone joined cellular in
    // Low Data Mode.
    c.set_environment(crate::element::Environment {
        dark: true,
        network: Network::new(NetworkKind::Cellular)
            .expensive(true)
            .constrained(true)
            .cellular_data(CellularData::NotRestricted),
        ..Default::default()
    });
    assert_eq!(
        texts(&c.commit().unwrap()),
        ["online cellular expensive=true constrained=true cellular=notRestricted"]
    );
    assert_eq!(NETWORK_RUNS.with(Cell::get), 3);
}

thread_local! {
    static INTROS: Cell<u32> = const { Cell::new(0) };
}

#[derive(Clone, PartialEq, Props)]
struct IntroProps {
    label: SharedString,
}

/// Counts its views: what a component does as it is made (an entrance)
/// happens each time.
#[component]
fn Intro(props: IntroProps) -> impl IntoElement {
    INTROS.with(|n| n.set(n.get() + 1));
    text(props.label)
}

/// Shows an `Intro` for the tab chosen; a press switches tabs.
#[component]
fn Tabs() -> impl IntoElement {
    let first = signal(true);
    view()
        .on_press(move |_: &()| first.update(|f| *f = !*f))
        .child(dynamic(move || {
            intro().label(if first.get() { "one" } else { "two" })
        }))
}

#[test]
fn a_component_a_region_makes_again_runs_again() {
    INTROS.with(|n| n.set(0));
    let mut c = core();
    c.mount_root(&Root::new::<Tabs>(|| ()));
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["one"]);
    let host = root_host(&batch);
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["two"]);
    assert_eq!(INTROS.with(Cell::get), 2);
}

/// Shows "late" 10 ms after it is made.
#[component]
fn Later() -> impl IntoElement {
    let shown = signal("soon");
    set_timeout(std::time::Duration::from_millis(10), move || {
        shown.set("late")
    });
    text(move || shown.get())
}

#[test]
fn the_core_keeps_its_tasks_timers() {
    // No tokio runtime: the core fires its tasks' timers itself, and
    // tells the engine when to wake for the next.
    let mut c = core();
    c.mount_root(&Root::new::<Later>(|| ()));
    assert_eq!(texts(&c.commit().unwrap()), ["soon"]);
    c.run_component_tasks();
    let due = c.next_task_timer().expect("a timer waits");
    assert!(due > std::time::Instant::now());
    std::thread::sleep(due.saturating_duration_since(std::time::Instant::now()));
    c.run_component_tasks();
    assert_eq!(texts(&c.commit().unwrap()), ["late"]);
    assert_eq!(c.next_task_timer(), None);
}

/// A timeout days away, cleared by a press.
#[component]
fn Reminder() -> impl IntoElement {
    let pending = stored(Some(set_timeout(
        std::time::Duration::from_secs(3 * 24 * 60 * 60),
        || {},
    )));
    view().size_10().on_press(move |_: &()| {
        if let Some(timeout) = pending.with(Option::take) {
            timeout.cancel();
        }
    })
}

#[test]
fn a_cleared_timeout_leaves_the_cores_timers() {
    // The engine would otherwise wake for it days later, and an app that
    // keeps setting and clearing such timeouts would pile them up.
    let mut c = core();
    c.mount_root(&Root::new::<Reminder>(|| ()));
    let host = root_host(&c.commit().unwrap());
    c.run_component_tasks();
    assert!(c.next_task_timer().is_some());
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    c.run_component_tasks();
    assert_eq!(c.next_task_timer(), None);
}

/// A waker that counts its wakes.
#[derive(Default)]
struct Probe(std::sync::atomic::AtomicU32);

impl Probe {
    fn wakes(&self) -> u32 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl std::task::Wake for Probe {
    fn wake(self: std::sync::Arc<Self>) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

#[test]
fn a_dropped_delay_lets_go_of_its_waker() {
    use std::{future::Future, sync::Arc, task::Context};

    let c = core();
    let _entered = c.components.runtime.enter();
    let first = Arc::new(Probe::default());
    let second = Arc::new(Probe::default());
    let mut delay = Box::pin(timer(std::time::Duration::from_secs(3 * 24 * 60 * 60)));
    let waker = std::task::Waker::from(first.clone());
    assert!(
        delay
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
    );
    drop(waker);
    let due = c.next_task_timer().expect("the delay waits");
    assert_eq!(Arc::strong_count(&first), 2);
    // Polled again by another waker (a `select`): that one is woken.
    let waker = std::task::Waker::from(second.clone());
    assert!(
        delay
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
    );
    drop(waker);
    assert_eq!(Arc::strong_count(&first), 1);
    assert_eq!(Arc::strong_count(&second), 2);
    assert_eq!(c.next_task_timer(), Some(due));
    drop(delay);
    assert_eq!(c.next_task_timer(), None);
    assert_eq!(Arc::strong_count(&second), 1);
    // Nothing is left to wake when its time comes.
    c.components.executor.fire_timers(due);
    assert_eq!((first.wakes(), second.wakes()), (0, 0));
    // Still awaited in `background` too.
    fn send<T: Send>() {}
    send::<crate::element::Delay>();
}

#[test]
fn a_delay_wakes_the_last_waker_it_was_polled_with() {
    use std::{future::Future, sync::Arc, task::Context};

    let c = core();
    let _entered = c.components.runtime.enter();
    let first = Arc::new(Probe::default());
    let second = Arc::new(Probe::default());
    let mut delay = std::pin::pin!(timer(std::time::Duration::from_secs(60)));
    for probe in [&first, &second] {
        let waker = std::task::Waker::from(probe.clone());
        assert!(
            delay
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
    }
    let due = c.next_task_timer().expect("the delay waits");
    c.components.executor.fire_timers(due);
    assert_eq!((first.wakes(), second.wakes()), (0, 1));
    assert_eq!(c.next_task_timer(), None);
}

/// A box bordered while a signal holds.
#[component]
fn Framed() -> impl IntoElement {
    let on = signal(false);
    view()
        .size_10()
        .on_press(move |_: &()| on.set(true))
        .style_when(on, |s| s.border_1().border_color(rgb(0xff0000)))
}

#[test]
fn a_bound_style_layer_draws_its_border() {
    let mut c = core();
    c.mount_root(&Root::new::<Framed>(|| ()));
    let host = root_host(&c.commit().unwrap());
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let style = batch.items.iter().find_map(|i| match i {
        MountItem::ViewStyle { style, .. } if style.borders.widths.top > Points::ZERO => {
            Some(style.clone())
        }
        _ => None,
    });
    assert!(style.is_some(), "{:#?}", batch.items);
}

#[component]
fn OptionalGlassTint() -> impl IntoElement {
    let step = stored(0_u8);
    let tint = signal(Some(AdaptiveColor::rgb(0xff0000, 0x00ff00)));
    view()
        .size_10()
        .glass_effect(crate::GlassEffect::Regular)
        .backdrop_blur(px(12.0))
        .glass_tint_color(rgb(0xaabbcc))
        .glass_tint_color(tint)
        .on_press(move |_: &()| {
            step.with(|value| *value += 1);
            tint.set(match step.get() {
                1 => None,
                2 => Some(AdaptiveColor::TRANSPARENT),
                _ => Some(AdaptiveColor::rgb(0x0000ff, 0xffff00)),
            });
        })
}

#[test]
fn an_optional_tint_restores_native_default_without_losing_glass() {
    for dark in [false, true] {
        let mut c = core();
        c.set_class_environment(crate::tailwind::ClassEnvironment {
            dark,
            ..Default::default()
        });
        c.mount_root(&Root::new::<OptionalGlassTint>(|| ()));
        let mut batch = c.commit().unwrap();
        let host = root_host(&batch);
        let expected = [
            Some(if dark {
                Color(0x00ff00ff)
            } else {
                Color(0xff0000ff)
            }),
            None,
            Some(Color::TRANSPARENT),
            Some(if dark {
                Color(0xffff00ff)
            } else {
                Color(0x0000ffff)
            }),
        ];
        for (step, tint) in expected.into_iter().enumerate() {
            if step != 0 {
                assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
                batch = c.commit().unwrap();
            }
            let style = view_style_of(&batch, host).unwrap();
            assert_eq!(style.glass_tint_color, tint, "dark={dark}, step={step}");
            assert_eq!(style.glass_effect, crate::GlassEffect::Regular);
            assert_eq!(
                style.effects.as_ref().unwrap().backdrop_filters,
                [crate::Filter::Blur(px(12.0))]
            );
        }
    }
}

/// A track whose color moves between two theme colors natively.
#[component]
fn Track() -> impl IntoElement {
    let on = animated_value(0.0);
    let off_color = AdaptiveColor {
        light: rgb(0xeeeeee).into(),
        dark: rgb(0x222222).into(),
    };
    view().size_10().bind_background(&on.interpolate_colors(
        &[0.0, 1.0],
        &[off_color, AdaptiveColor::from(rgb(0x00ff00))],
    ))
}

#[test]
fn interpolated_theme_colors_follow_the_appearance() {
    let colors = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Animation(
                crate::animation::AnimationOp::CreateInterpolate { output, .. }
                | crate::animation::AnimationOp::SetOutput { output, .. },
            ) => Some(output.clone()),
            _ => None,
        })
    };
    let mut c = core();
    c.mount_root(&Root::new::<Track>(|| ()));
    assert_eq!(
        colors(&c.commit().unwrap()),
        Some(crate::animation::Output::Colors(vec![
            0xeeeeeeff, 0x00ff00ff
        ]))
    );
    c.set_environment(crate::element::Environment {
        dark: true,
        ..Default::default()
    });
    // The same node, the dark colors: no view is made again.
    let batch = c.commit().unwrap();
    assert_eq!(
        colors(&batch),
        Some(crate::animation::Output::Colors(vec![
            0x222222ff, 0x00ff00ff
        ]))
    );
    assert!(!batch.items.iter().any(|i| matches!(
        i,
        MountItem::Animation(crate::animation::AnimationOp::CreateInterpolate { .. })
    )));
}

/// Three tracks sharing their light colors: two theme colors with
/// other dark ones, and a constant one.
#[component]
fn SharedLight() -> impl IntoElement {
    let on = animated_value(0.0);
    let green = AdaptiveColor::from(rgb(0x00ff00));
    let track = |dark| {
        let off = AdaptiveColor {
            light: rgb(0x000000).into(),
            dark,
        };
        view()
            .size_10()
            .bind_background(&on.interpolate_colors(&[0.0, 1.0], &[off, green]))
    };
    view()
        .child(track(rgb(0xffffff).into()))
        .child(track(rgb(0x808080).into()))
        .child(track(rgb(0x000000).into()))
}

#[test]
fn color_interpolations_sharing_their_light_colors_are_apart() {
    let outputs = |batch: &MountBatch| {
        let mut outputs: Vec<_> = batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Animation(
                    crate::animation::AnimationOp::CreateInterpolate { output, .. }
                    | crate::animation::AnimationOp::SetOutput { output, .. },
                ) => Some(output.clone()),
                _ => None,
            })
            .collect();
        outputs.sort_by_key(|o| format!("{o:?}"));
        outputs
    };
    let colors = |off: u32| crate::animation::Output::Colors(vec![off, 0x00ff00ff]);
    let mut c = core();
    c.mount_root(&Root::new::<SharedLight>(|| ()));
    assert_eq!(outputs(&c.commit().unwrap()), vec![colors(0x000000ff); 3]);
    c.set_environment(crate::element::Environment {
        dark: true,
        ..Default::default()
    });
    assert_eq!(
        outputs(&c.commit().unwrap()),
        [colors(0x808080ff), colors(0xffffffff)]
    );
}

/// A style bound to a signal.
#[derive(Default)]
struct Lamp;

#[derive(Clone, PartialEq, Props)]
struct LampProps {}

impl Component for Lamp {
    type Props = LampProps;
    type Event = NoEvent;

    fn view(_: LampProps, _: Scope<NoEvent>) -> impl IntoElement {
        let on = signal(false);
        view()
            .on_press(move |_: &()| on.update(|v| *v = !*v))
            .w(px(10.0))
            .bg(move || {
                if on.get() {
                    rgb(0xff0000)
                } else {
                    rgb(0x0000ff)
                }
            })
            .style_when(on, |s| s.opacity(0.5))
    }
}

#[test]
fn bound_styles_change_alone() {
    let mut c = core();
    c.mount_root(&Root::new::<Lamp>(|| LampProps {}));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    let style = view_style_of(&batch, host).unwrap();
    assert_eq!(style.background_color, crate::style::Color(0x0000_ffff));
    assert_eq!(style.opacity, 1.0);
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let style = view_style_of(&batch, host).unwrap();
    assert_eq!(style.background_color, crate::style::Color(0xff00_00ff));
    assert_eq!(style.opacity, 0.5);
    let _ = Rc::new(());
}

/// Its own rows in a list, from a signal: a press on a row removes it,
/// one on "add" appends one. A row's text says when it is the last.
#[derive(Default)]
struct Mailbox;

#[derive(Clone, PartialEq, Props)]
struct MailboxProps {
    #[prop(default)]
    rows: crate::element::Prop<u32>,
}

impl Component for Mailbox {
    type Props = MailboxProps;
    type Event = NoEvent;

    fn view(props: MailboxProps, _: Scope<NoEvent>) -> impl IntoElement {
        let rows = signal(
            (0..props.rows.get_untracked())
                .map(|i| format!("mail {i}"))
                .collect::<Vec<_>>(),
        );
        view()
            .flex_1()
            .child(view().h(px(20.0)).label("add").on_press(move |_: &()| {
                rows.update(|r| {
                    let n = r.len();
                    r.push(format!("new {n}"));
                });
            }))
            .child(
                list(
                    move || rows.with(Vec::len),
                    move |at| {
                        view()
                            .h(px(40.0))
                            .on_press(move |_: &()| {
                                rows.update(|r| {
                                    r.remove(at.index());
                                });
                            })
                            // Indexing: a row's bindings never read
                            // past the rows.
                            .child(text(move || {
                                let row = rows.with(|r| r[at.index()].clone());
                                let last = if at.is_last() { " (last)" } else { "" };
                                format!("{row}{last}")
                            }))
                    },
                )
                .estimated_item_size(px(40.0))
                .keys(move || rows.get())
                .flex_1(),
            )
    }
}

fn mailbox(rows: u32) -> (Core<FakeEngine>, MountBatch) {
    let mut c = core();
    c.mount_root(&Root::new::<Mailbox>(move || MailboxProps {
        rows: rows.into(),
    }));
    let batch = c.commit().unwrap();
    (c, batch)
}

fn pressable(batch: &MountBatch) -> Vec<NodeId> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .collect()
}

/// The row view holding the text `text` shows.
fn row_showing(batch: &MountBatch, text: &str) -> NodeId {
    let shown = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { id, text: t, .. } if t.text == text => Some(*id),
            _ => None,
        })
        .expect("the text shows");
    batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == shown => Some(*parent),
            _ => None,
        })
        .expect("in a row")
}

fn creates(batch: &MountBatch) -> usize {
    batch
        .items
        .iter()
        .filter(|i| matches!(i, MountItem::Create { .. }))
        .count()
}

#[test]
fn a_views_list_splices_and_its_cells_keep_their_rows() {
    let (mut c, mut batch) = mailbox(100);
    // The overscan's views that waited for the budget come in the
    // commits that follow: the list settles before the splice.
    for _ in 0..8 {
        let Some(more) = c.commit() else { break };
        batch.items.extend(more.items);
    }
    assert!(c.commit().is_none(), "the list settles within 8 commits");
    let shown = texts(&batch);
    assert!(shown.contains(&"mail 0".to_owned()), "{shown:?}");
    assert!(shown.len() < 100, "virtualized: {}", shown.len());
    // A press on the last row bound removes it: the list splices, the
    // other cells keep their content (their rows did not change:
    // nothing to send) and the freed cell shows the row coming into
    // view. Named by its text: the order cells are made in may change.
    let last = row_showing(&batch, &format!("mail {}", shown.len() - 1));
    assert!(c.component_event(last, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), [format!("mail {}", shown.len())]);
    assert_eq!(creates(&batch), 0, "{:?}", batch.items);
}

#[test]
fn a_views_list_grows_in_place() {
    let (mut c, batch) = mailbox(3);
    let mut shown = texts(&batch);
    shown.sort();
    assert_eq!(shown, ["mail 0", "mail 1", "mail 2 (last)"]);
    let add = pressable(&batch)[0];
    assert!(c.component_event(add, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    // The old last row's text changes; a cell comes for the new one.
    let mut shown = texts(&batch);
    shown.sort();
    assert_eq!(shown, ["mail 2", "new 3 (last)"]);
}

#[derive(Clone, PartialEq, Props)]
struct ReplacedListProps {
    #[prop(default)]
    refresh_replacement: crate::element::Prop<bool>,
}

#[component]
fn ReplacedList(props: ReplacedListProps) -> impl IntoElement {
    let refresh_replacement = props.refresh_replacement.get_untracked();
    let rows = signal(vec![(0, "old")]);
    let replacement = signal(false);
    view()
        .flex_1()
        .child(view().h(px(20.0)).on_press(move || {
            // Queue an update from the old binding before replacing its scope.
            rows.set(vec![(0, "new")]);
            replacement.set(true);
        }))
        .child(dynamic(move || {
            let replaced = replacement.get();
            let source = if replaced { "second" } else { "first" };
            let list = list(
                move || rows.with(Vec::len),
                move |at| {
                    text(move || rows.with(|r| format!("{source}: {}", r[at.index()].1)))
                        .h(px(40.0))
                },
            )
            .keys(move || rows.with(|r| r.iter().map(|row| row.0).collect::<Vec<_>>()))
            .flex_1();
            let refresh = (replaced && refresh_replacement).then(|| {
                // Runs after the new list binds, before its reused cells render.
                dynamic(move || rows.set(vec![(0, "latest")]))
            });
            let mut children = vec![list.into_element()];
            children.extend(refresh);
            children
        }))
}

#[test]
fn replacing_a_lists_row_scope_while_its_rows_update_keeps_the_visible_row() {
    let mut c = core();
    c.mount_root(&Root::of::<ReplacedList>());
    let initial = c.commit().unwrap();
    assert_eq!(texts(&initial), ["first: old"]);
    let replace = pressable(&initial)[0];
    assert!(c.component_event(replace, EventKind::Press, &EventPayload::None));
    let updated = c.commit().unwrap();
    assert_eq!(texts(&updated), ["second: new"]);
}

#[test]
fn a_replacement_lists_own_patch_keeps_the_visible_row() {
    let mut c = core();
    c.mount_root(&Root::new::<ReplacedList>(|| ReplacedListProps {
        refresh_replacement: true.into(),
    }));
    let initial = c.commit().unwrap();
    assert_eq!(texts(&initial), ["first: old"]);
    let replace = pressable(&initial)[0];
    assert!(c.component_event(replace, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["second: latest"]);
}

#[component]
fn ReplacedListLayout() -> impl IntoElement {
    let padding = signal(0.0);
    let replacement = signal(false);
    view()
        .flex_1()
        .child(view().on_press(move || {
            padding.set(100.0);
            replacement.set(true);
        }))
        .child(view().on_press(move || padding.set(100.0)))
        .child(dynamic(move || {
            let replaced = replacement.get();
            let list = list(1, move |_| {
                text(if replaced { "new" } else { "old" }).h(px(40.0))
            })
            .flex_1();
            if replaced {
                list.content_padding_top(px(0.0))
            } else {
                list.content_padding_top(move || px(padding.get()))
            }
        }))
}

#[test]
fn a_replacement_list_uses_its_own_layout() {
    for commit_old_padding in [false, true] {
        let mut c = core();
        c.mount_root(&Root::of::<ReplacedListLayout>());
        let initial = c.commit().unwrap();
        let buttons = pressable(&initial);
        if commit_old_padding {
            assert!(c.component_event(buttons[1], EventKind::Press, &EventPayload::None));
            c.commit().unwrap();
        }
        assert!(c.component_event(buttons[0], EventKind::Press, &EventPayload::None));
        let updated = c.commit().unwrap();
        let row = text_node(&updated, "new");
        let cell = native_parent(&c, row).unwrap();
        let key = c.key(cell).unwrap();
        assert_eq!(c.nodes[key as usize].frame.origin.y, px(0.0));
    }
}

#[test]
fn a_views_list_cells_show_other_rows_through_their_bindings() {
    let (mut c, batch) = mailbox(1000);
    let list = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Create {
                id,
                kind: crate::ViewKind::Scroll,
            } => Some(*id),
            _ => None,
        })
        .expect("a list");
    c.set_scroll_offset(list, point(px(0.0), px(10_000.0)), u32::MAX);
    c.commit().unwrap();
    // Scrolling on: the cells are reused and their content stays; only
    // the texts change.
    c.set_scroll_offset(list, point(px(0.0), px(20_000.0)), u32::MAX);
    let batch = c.commit().unwrap();
    assert_eq!(creates(&batch), 0, "{:?}", batch.items);
    let shown = texts(&batch);
    assert!(shown.contains(&"mail 500".to_owned()), "{shown:?}");
}

#[test]
fn a_views_list_drops_the_rows_that_went_past_its_end() {
    let (mut c, batch) = mailbox(3);
    // The row of the last text.
    let text = text_node(&batch, "mail 2 (last)");
    let last = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == text => Some(*parent),
            _ => None,
        })
        .expect("the last row");
    assert!(c.component_event(last, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["mail 1 (last)"]);
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { .. })),
        "the gone row's nodes: {:?}",
        batch.items
    );
}

/// A list whose top padding is a signal; a press on it flips it.
#[derive(Default)]
struct Padded;

#[derive(Clone, PartialEq, Props)]
struct PaddedProps {}

impl Component for Padded {
    type Props = PaddedProps;
    type Event = NoEvent;

    fn view(_: PaddedProps, _: Scope<NoEvent>) -> impl IntoElement {
        let padded = signal(false);
        view()
            .flex_1()
            .on_press(move |_: &()| padded.update(|p| *p = !*p))
            .child(
                list(3, |at| text(format!("row {}", at.index())).h(px(40.0)))
                    .content_padding_top(move || if padded.get() { 10.0_f32 } else { 0.0 })
                    .flex_1(),
            )
    }
}

#[test]
fn a_views_list_layout_is_a_binding() {
    let mut c = core();
    c.mount_root(&Root::new::<Padded>(|| PaddedProps {}));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    // The rows move down; nothing is made again.
    assert_eq!(creates(&batch), 0, "{:?}", batch.items);
    let moved: Vec<f32> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Frame { frame, .. } => Some(frame.origin.y.0),
            _ => None,
        })
        .collect();
    assert!(moved.contains(&10.0), "{:?}", batch.items);
}

thread_local! {
    /// How many times `Fresh` was made on this thread.
    static FRESH: Cell<u32> = const { Cell::new(0) };
}

/// Content with a state of its own: the how-manieth it was made.
#[derive(Default)]
struct Fresh;

#[derive(Clone, PartialEq, Props)]
struct FreshProps {}

impl Component for Fresh {
    type Props = FreshProps;
    type Event = NoEvent;

    fn view(_: FreshProps, _: Scope<NoEvent>) -> impl IntoElement {
        let n = FRESH.with(|f| {
            f.set(f.get() + 1);
            f.get()
        });
        view().child(text(format!("fresh {n}")))
    }
}

/// Places its (lazy) children while open.
#[derive(Default)]
struct Pocket;

#[derive(Clone, PartialEq, Props)]
struct PocketProps {
    #[prop(default)]
    open: crate::element::Prop<bool>,
    #[prop(lazy)]
    children: Children,
}

impl Component for Pocket {
    type Props = PocketProps;
    type Event = NoEvent;

    fn view(props: PocketProps, _: Scope<NoEvent>) -> impl IntoElement {
        let children = props.children;
        view().child(when(props.open, move || view().p_2().child(children)))
    }
}

/// Places its children.
#[derive(Default)]
struct Holder;

#[derive(Clone, PartialEq, Props)]
struct HolderProps {
    children: Children,
}

impl Component for Holder {
    type Props = HolderProps;
    type Event = NoEvent;

    fn view(props: HolderProps, _: Scope<NoEvent>) -> impl IntoElement {
        view().child(props.children)
    }
}

/// A label (a component whose root is a text).
#[component]
fn Label() -> impl IntoElement {
    text("label")
}

/// Shows a label (a component), a text and a holder of a text while
/// open, as a holder's content; a press closes.
#[component]
fn Shutter() -> impl IntoElement {
    let open = signal(true);
    view().on_press(move || open.set(false)).child(
        Holder::element(HolderProps {
            children: Children::default(),
        })
        .child(when(open, || {
            vec![
                label().into_element(),
                text("plain").into_element(),
                Holder::element(HolderProps {
                    children: Children::default(),
                })
                .child(text("inside"))
                .into_element(),
            ]
        })),
    )
}

#[test]
fn content_leaving_a_nested_component_is_only_deleted() {
    let mut c = core();
    c.mount_root(&Root::new::<Shutter>(|| ()));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    // Deleting a view detaches it natively: no `Remove` before.
    let count = |f: fn(&MountItem) -> bool| batch.items.iter().filter(|i| f(i)).count();
    let removes = count(|i| matches!(i, MountItem::Remove { .. }));
    let deletes = count(|i| matches!(i, MountItem::Delete { .. }));
    assert_eq!((removes, deletes), (0, 4), "{:?}", batch.items);
    let holder = c
        .components
        .instances
        .values()
        .find(|i| !i.js_children.is_empty());
    assert!(holder.is_none(), "no holder keeps what left it");
}

/// Wraps each of its children in a view of its own, placing them from
/// a signal of them.
#[derive(Default)]
struct Wraps;

#[derive(Clone, PartialEq, Props)]
struct WrapsProps {
    children: Children,
}

impl Component for Wraps {
    type Props = WrapsProps;
    type Event = NoEvent;

    fn view(props: WrapsProps, _: Scope<NoEvent>) -> impl IntoElement {
        view().children_each(props.children, |child, _| view().p_1().child(child))
    }
}

/// A list whose rows are wrapping components, each given a text while
/// `shown`; a press hides the texts, then replaces the row.
#[component]
fn WrappedRows() -> impl IntoElement {
    let items = signal(vec![1]);
    let shown = signal(true);
    view()
        .on_press(move || {
            shown.set(false);
            items.set(vec![2]);
        })
        .child(each(
            items,
            |n| *n,
            move |item, _| {
                Wraps::element(WrapsProps {
                    children: Children::default(),
                })
                .child(when(shown, move || text(format!("row {}", item.get()))))
            },
        ))
}

#[test]
fn content_leaves_a_nested_component_whose_row_went_in_the_same_commit() {
    let mut c = core();
    c.mount_root(&Root::new::<WrappedRows>(|| ()));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    let row = text_node(&batch, "row 1");
    // The text's region queues its patch first; the row then goes, and
    // the wrapping component's view with it, before the commit applies
    // either.
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert!(c.key(row).is_err(), "the text went");
    assert!(texts(&batch).is_empty(), "{:?}", batch.items);
    let wrapping = c
        .components
        .instances
        .values()
        .find(|i| !i.js_children.is_empty());
    assert!(wrapping.is_none(), "no component keeps what left it");
}

/// JSX text straight in a component's children (`<Button>Open</Button>`):
/// JS sends a raw text run, kept without a node until a use needs one.
/// The component places it, so it gets its node.
#[test]
fn a_raw_text_child_of_a_component_is_placed() {
    let mut c = core();
    let mut registry = crate::element::Registry::new();
    registry.register::<Holder>();
    c.set_components(registry);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Holder>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::CreateText {
                id: 4,
                text: "Open".into(),
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
        ],
    );
    // Placed where the view places its children (its node made: no
    // invalid op), a text outside a `Text` that shows nothing, as in a
    // `View`.
    let _ = c.commit();
    assert_eq!(c.components.instances[&2].js_children, [4]);
    let at = native_parent(&c, 4).expect("placed");
    assert_eq!(c.nodes[c.key(at).unwrap() as usize].kind, Kind::View);
    // It leaves as any child does.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 4,
        }],
    );
    let _ = c.commit();
    assert!(c.components.instances[&2].js_children.is_empty());
}

/// Passes its children on to a holder while shown; a press hides and
/// shows the holder.
#[derive(Default)]
struct Forward;

#[derive(Clone, PartialEq, Props)]
struct ForwardProps {
    children: Children,
}

impl Component for Forward {
    type Props = ForwardProps;
    type Event = NoEvent;

    fn view(props: ForwardProps, _: Scope<NoEvent>) -> impl IntoElement {
        let shown = signal(true);
        let children = props.children;
        view()
            .on_press(move || shown.update(|s| *s = !*s))
            .child(when(shown, move || {
                Holder::element(HolderProps {
                    children: Children::default(),
                })
                .child(text("first"))
                .child(children)
            }))
    }
}

/// Gives a forward three texts, the middle one in a region; a press
/// toggles it.
#[derive(Default)]
struct Relay;

#[derive(Clone, PartialEq, Props)]
struct RelayProps {}

impl Component for Relay {
    type Props = RelayProps;
    type Event = NoEvent;

    fn view(_: RelayProps, _: Scope<NoEvent>) -> impl IntoElement {
        let middle = signal(false);
        view().on_press(move || middle.update(|m| *m = !*m)).child(
            Forward::element(ForwardProps {
                children: Children::default(),
            })
            .child(text("a"))
            .child(when(middle, || text("b")))
            .child(text("c")),
        )
    }
}

/// The ids of the native children of `id`.
fn native_children<M: TextEngine>(c: &Core<M>, id: NodeId) -> Vec<NodeId> {
    let key = c.key(id).expect("a node");
    c.nodes[key as usize]
        .children
        .iter()
        .map(|&k| c.nodes[k as usize].id)
        .collect()
}

#[test]
fn children_passed_on_to_a_nested_component_are_placed_by_it() {
    let mut c = core();
    c.mount_root(&Root::new::<Relay>(|| RelayProps {}));
    let batch = c.commit().unwrap();
    let relay = root_host(&batch);
    let [first, a, cc] = ["first", "a", "c"].map(|t| text_node(&batch, t));
    let holder = native_parent(&c, a).expect("placed");
    assert_eq!(native_children(&c, holder), [first, a, cc]);
    let forward = native_parent(&c, holder).expect("in the forward");
    assert_eq!(native_parent(&c, forward), Some(relay));
    // Content joining the forward's children goes in its place there.
    assert!(c.component_event(relay, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let b = text_node(&batch, "b");
    assert_eq!(native_children(&c, holder), [first, a, b, cc]);
    // The holder goes: the children it was passed leave it, kept.
    assert!(c.component_event(forward, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    for id in [a, b, cc] {
        assert_eq!(native_parent(&c, id), None);
        assert!(
            batch
                .items
                .iter()
                .any(|i| matches!(i, MountItem::Remove { id: r } if *r == id)),
            "{id} is removed: {:?}",
            batch.items
        );
        assert!(
            !batch
                .items
                .iter()
                .any(|i| matches!(i, MountItem::Delete { id: d } if *d == id)),
            "{id} stays"
        );
    }
    // Shown again: a new holder places them.
    assert!(c.component_event(forward, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let holder = native_parent(&c, a).expect("placed again");
    let first = text_node(&batch, "first");
    assert_eq!(native_children(&c, holder), [first, a, b, cc]);
    // Leaving the content, a child leaves the holder.
    assert!(c.component_event(relay, EventKind::Press, &EventPayload::None));
    c.commit();
    assert_eq!(native_children(&c, holder), [first, a, cc]);
}

#[test]
fn content_passed_on_two_deep_leaves_every_level() {
    let mut c = core();
    c.mount_root(&Root::new::<Relay>(|| RelayProps {}));
    let batch = c.commit().unwrap();
    let relay = root_host(&batch);
    assert!(c.component_event(relay, EventKind::Press, &EventPayload::None));
    let b = text_node(&c.commit().unwrap(), "b");
    let holding = |c: &Core<FakeEngine>| {
        c.components
            .instances
            .iter()
            .filter(|(_, i)| i.js_children.contains(&b))
            .count()
    };
    assert_eq!(holding(&c), 2, "the forward's and the holder's");
    assert!(c.component_event(relay, EventKind::Press, &EventPayload::None));
    c.commit().unwrap();
    assert!(c.key(b).is_err(), "released");
    assert_eq!(holding(&c), 0, "no component keeps it");
}

#[test]
fn positional_js_children_a_component_places_are_styled_before_the_commit_reads_them() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Forward>();
    c.set_components(registry);
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        Op::SetProp {
            id: 2,
            prop: Prop::Component(std::any::type_name::<Forward>().into()),
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    for id in [6, 8, 10] {
        ops.extend([
            Op::Create { id, tag: Tag::View },
            class_op(id, "w-10 h-4 last:fixed"),
            Op::Insert {
                parent: 2,
                child: id,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    // Placed by the component as it renders, in the commit: the last
    // is `position: fixed` in that same commit.
    c.commit();
    for id in [6, 8, 10] {
        assert_eq!(
            c.nodes[c.key(id).unwrap() as usize].fixed_view,
            id == 10,
            "{id}"
        );
    }
}

#[test]
fn js_children_through_a_forward() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Forward>();
    c.set_components(registry);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Forward>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let first = text_node(&batch, "first");
    let holder = native_parent(&c, 6).expect("placed");
    assert_eq!(native_children(&c, holder), [first, 6]);
    // Hide.
    assert!(c.component_event(2, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(native_parent(&c, 6), None, "{:?}", batch.items);
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id: 6 })),
        "{:?}",
        batch.items
    );
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id: 6 }))
    );
    // While hidden: JS adds 8, removes 6.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 2,
                child: 8,
                before: None,
            },
            Op::Remove {
                parent: 2,
                child: 6,
            },
        ],
    );
    let batch = c.commit();
    assert_eq!(
        native_parent(&c, 8),
        None,
        "hidden: {:?}",
        batch.map(|b| b.items)
    );
    assert_eq!(native_parent(&c, 6), None);
    // Show.
    assert!(c.component_event(2, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let first = text_node(&batch, "first");
    let holder = native_parent(&c, 8).expect("placed again");
    assert_eq!(native_children(&c, holder), [first, 8], "{:?}", batch.items);
    // JS inserts 6 before 8, then moves 8 before 6.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 6,
            before: Some(8),
        }],
    );
    c.commit();
    assert_eq!(native_children(&c, holder), [first, 6, 8]);
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 8,
            before: Some(6),
        }],
    );
    c.commit();
    assert_eq!(native_children(&c, holder), [first, 8, 6]);
    // The host goes; JS's children stay.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: ROOT_ID,
                child: 2,
            },
            Op::Release { id: 2 },
        ],
    );
    let batch = c.commit().unwrap();
    for id in [6, 8] {
        assert!(c.key(id).is_ok());
        assert_eq!(native_parent(&c, id), None, "{id}: {:?}", batch.items);
        assert!(
            !batch
                .items
                .iter()
                .any(|i| matches!(i, MountItem::Delete { id: d } if *d == id))
        );
    }
    assert!(c.components.instances.is_empty());
    // JS re-inserts 6 into root: fine.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: ROOT_ID,
            child: 6,
            before: None,
        }],
    );
    c.commit();
    assert_eq!(native_parent(&c, 6), Some(ROOT_ID));
}

/// Shows whether it has children, and places them while shown; a press
/// hides and shows them.
#[derive(Default)]
struct Shy;

#[derive(Clone, PartialEq, Props)]
struct ShyProps {
    children: crate::element::Prop<Children>,
}

impl Component for Shy {
    type Props = ShyProps;
    type Event = NoEvent;

    fn view(props: ShyProps, _: Scope<NoEvent>) -> impl IntoElement {
        let shown = signal(true);
        let children = props.children;
        view()
            .on_press(move || shown.update(|s| *s = !*s))
            .child(text(move || format!("empty {}", children.get().is_empty())))
            .child(when(shown, move || view().child(children.get_untracked())))
    }
}

/// Passes its children on to a shy one.
#[component]
fn PassOn(props: HolderProps) -> impl IntoElement {
    view().child(
        Shy::element(ShyProps {
            children: Default::default(),
        })
        .child(props.children),
    )
}

/// Gives a pass-on one text while on; a press turns it off.
#[component]
fn Giver() -> impl IntoElement {
    let on = signal(true);
    view()
        .on_press(move || on.update(|o| *o = !*o))
        .child(pass_on().child(when(on, || text("given"))))
}

#[test]
fn a_deep_component_knows_when_its_only_child_left() {
    let mut c = core();
    c.mount_root(&Root::new::<Giver>(|| ()));
    let batch = c.commit().unwrap();
    let giver = root_host(&batch);
    let shy = native_parent(&c, text_node(&batch, "empty false")).unwrap();
    assert!(c.component_event(giver, EventKind::Press, &EventPayload::None));
    assert!(texts(&c.commit().unwrap()).contains(&"empty true".to_owned()));
    // Hidden and shown again, it places nothing.
    for _ in 0..2 {
        assert!(c.component_event(shy, EventKind::Press, &EventPayload::None));
        let _ = c.commit();
    }
    let dead = c
        .components
        .instances
        .values()
        .flat_map(|i| &i.js_children)
        .filter(|&&id| c.key(id).is_err())
        .count();
    assert_eq!(dead, 0, "no released child");
}

thread_local! {
    static PLAQUE_TAPS: Cell<u32> = const { Cell::new(0) };
}

/// A counter as its view's root, dimmed, hearing its taps.
#[derive(Default)]
struct Plaque;

#[derive(Clone, PartialEq, Props)]
struct PlaqueProps {}

impl Component for Plaque {
    type Props = PlaqueProps;
    type Event = NoEvent;

    fn view(_: PlaqueProps, _: Scope<NoEvent>) -> impl IntoElement {
        Counter::element(CounterProps {
            label: "Plaque".into(),
        })
        .opacity(0.5)
        .on_event(|e: &CounterEvent| {
            let CounterEvent::Tap(n) = e;
            PLAQUE_TAPS.with(|t| t.set(*n));
        })
    }
}

/// A plaque as its view's root: two components deep.
#[derive(Default)]
struct Shelf;

#[derive(Clone, PartialEq, Props)]
struct ShelfProps {}

impl Component for Shelf {
    type Props = ShelfProps;
    type Event = NoEvent;

    fn view(_: ShelfProps, _: Scope<NoEvent>) -> impl IntoElement {
        Plaque::element(PlaqueProps {}).bg(rgb(0xff0000))
    }
}

#[test]
fn a_component_rooted_in_another_shares_its_host() {
    let mut c = core();
    c.mount_root(&Root::new::<Counter>(|| CounterProps {
        label: "Plaque".into(),
    }));
    let alone = creates(&c.commit().unwrap());
    for deep in [false, true] {
        let mut c = core();
        if deep {
            c.mount_root(&Root::new::<Shelf>(|| ShelfProps {}));
        } else {
            c.mount_root(&Root::new::<Plaque>(|| PlaqueProps {}));
        }
        let batch = c.commit().unwrap();
        // The counter's view makes the host: no view of its own.
        assert_eq!(creates(&batch), alone, "{:?}", batch.items);
        let host = root_host(&batch);
        let style = view_style_of(&batch, host).expect("styled");
        assert_eq!(style.opacity, 0.5, "the styles the view gives it");
        if deep {
            assert_ne!(style.background_color, crate::Color::TRANSPARENT);
        }
        assert_eq!(texts(&batch), ["Plaque 0", "static"]);
        let text = text_node(&batch, "Plaque 0");
        assert_eq!(native_parent(&c, text), Some(host));
        // Its listener runs on the host, its events reach the view.
        assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
        let batch = c.commit().unwrap();
        assert_eq!(texts(&batch), ["Plaque 1"]);
        assert_eq!(PLAQUE_TAPS.with(Cell::get), 1);
        PLAQUE_TAPS.with(|t| t.set(0));
        assert!(
            batch.items.iter().all(|i| match i {
                MountItem::Insert { parent, child, .. } =>
                    c.key(*parent).is_ok() && c.key(*child).is_ok(),
                _ => true,
            }),
            "only nodes' own ids"
        );
    }
}

/// A press target with no look: presses, its selection for screen
/// readers, and the app's styles.
#[derive(Default)]
struct Key;

#[derive(Clone, PartialEq, Props)]
struct KeyProps {
    #[prop(default)]
    selected: crate::element::Prop<bool>,
}

impl Component for Key {
    type Props = KeyProps;
    type Event = NoEvent;

    fn view(props: KeyProps, _: Scope<NoEvent>) -> impl IntoElement {
        let selected = props.selected;
        view()
            .size_10()
            .accessibility_state(move || crate::AccessibilityState {
                selected: selected.get(),
                ..crate::AccessibilityState::default()
            })
            .on_press(|| {})
    }
}

/// Two keys in a row, styled per state as an app styles a `Button`.
#[derive(Default)]
struct Keys;

#[derive(Clone, PartialEq, Props)]
struct KeysProps {}

impl Component for Keys {
    type Props = KeysProps;
    type Event = NoEvent;

    fn view(_: KeysProps, _: Scope<NoEvent>) -> impl IntoElement {
        let key = |selected: bool| {
            Key::element(KeyProps {
                selected: selected.into(),
            })
            .bg(rgb(0x0000ff))
            .selected(|s| s.bg(rgb(0x00ff00)))
            .hover(|s| s.opacity(0.5))
            .active(|s| s.bg(rgb(0xff0000)))
        };
        view().flex_row().child(key(false)).child(key(true))
    }
}

#[test]
fn a_nested_components_state_styles_follow_its_roots_states() {
    use crate::tailwind::state::{HOVERED, PRESSED};
    let mut c = core();
    c.mount_root(&Root::new::<Keys>(|| KeysProps {}));
    let batch = c.commit().unwrap();
    // The keys' roots report presses and hovers to the core.
    let tracked = |id: NodeId| {
        batch.items.iter().any(|i| {
            matches!(i, MountItem::TrackStates { id: v, states }
                    if *v == id && states & (PRESSED | HOVERED) == PRESSED | HOVERED)
        })
    };
    let roots: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::TrackStates { id, .. } if tracked(*id) => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(roots.len(), 2, "{:?}", batch.items);
    let is_selected = |id: NodeId| {
        batch.items.iter().any(|i| {
            matches!(i, MountItem::ViewProps { id: v, props }
                    if *v == id && props.accessibility.state.selected)
        })
    };
    let (selected, plain) = match is_selected(roots[0]) {
        true => (roots[0], roots[1]),
        false => (roots[1], roots[0]),
    };
    let background = |batch: &MountBatch, id| view_style_of(batch, id).map(|s| s.background_color);
    assert_eq!(background(&batch, plain), Some(crate::Color(0x0000ffff)));
    assert_eq!(
        background(&batch, selected),
        Some(crate::Color(0x00ff00ff)),
        "selected:"
    );
    c.set_states(plain, PRESSED | HOVERED);
    let batch = c.commit().unwrap();
    let style = view_style_of(&batch, plain).expect("restyled");
    assert_eq!(style.background_color, crate::Color(0xff0000ff), "active:");
    assert_eq!(style.opacity, 0.5, "hover:");
    c.set_states(plain, 0);
    let batch = c.commit().unwrap();
    assert_eq!(background(&batch, plain), Some(crate::Color(0x0000ffff)));
}

/// A key a test names: the id goes on the key's root, as TSX's
/// `testID` on a component does.
#[derive(Default)]
struct NamedKey;

#[derive(Clone, PartialEq, Props)]
struct NamedKeyProps {}

impl Component for NamedKey {
    type Props = NamedKeyProps;
    type Event = NoEvent;

    fn view(_: NamedKeyProps, _: Scope<NoEvent>) -> impl IntoElement {
        view()
            .flex_row()
            .child(
                Key::element(KeyProps {
                    selected: false.into(),
                })
                .test_id("save"),
            )
            .child(OwnId::element(OwnIdProps {}).test_id("given"))
    }
}

/// A component whose root names itself; each press of it changes its
/// own label (an update of the root's own attributes).
#[derive(Default)]
struct OwnId;

#[derive(Clone, PartialEq, Props)]
struct OwnIdProps {}

impl Component for OwnId {
    type Props = OwnIdProps;
    type Event = NoEvent;

    fn view(_: OwnIdProps, _: Scope<NoEvent>) -> impl IntoElement {
        let presses = signal(0u32);
        view()
            .size_10()
            .test_id("own")
            .label(move || SharedString::from(format!("pressed {}", presses.get())))
            .on_press(move || presses.update(|n| *n += 1))
            .child(view().label(move || SharedString::from(format!("child {}", presses.get()))))
    }
}

#[test]
fn a_nested_components_test_id_is_on_its_root() {
    let mut c = core();
    c.mount_root(&Root::new::<NamedKey>(|| NamedKeyProps {}));
    let batch = c.commit().unwrap();
    let named: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some("save") => {
                Some(*id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(named.len(), 1, "{:?}", batch.items);
    // The key's root: the view that hears presses.
    assert!(c.component_event(named[0], EventKind::Press, &EventPayload::None));
    // A test id given to a component is over its root's own.
    let ids: Vec<&str> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::ViewProps { props, .. } => props.test_id.as_deref(),
            _ => None,
        })
        .collect();
    assert!(ids.contains(&"given") && !ids.contains(&"own"), "{ids:?}");
}

/// [`OwnId`] given `"a"`, then `"b"`, then no id: a step per press of
/// `next`.
#[derive(Default)]
struct Renamed;

#[derive(Clone, PartialEq, Props)]
struct RenamedProps {}

impl Component for Renamed {
    type Props = RenamedProps;
    type Event = NoEvent;

    fn view(_: RenamedProps, _: Scope<NoEvent>) -> impl IntoElement {
        let step = signal(0u8);
        view()
            .child(
                view()
                    .size_10()
                    .test_id("next")
                    .on_press(move || step.update(|s| *s += 1)),
            )
            .child(dynamic(move || {
                let own = OwnId::element(OwnIdProps {});
                match step.get() {
                    0 => own.test_id("a"),
                    1 => own.test_id("b"),
                    _ => own,
                }
            }))
    }
}

#[test]
fn a_given_test_id_stays_over_the_roots_updates_and_the_own_comes_back() {
    let ids = |batch: &MountBatch| -> Vec<(NodeId, Option<String>)> {
        batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::ViewProps { id, props } => {
                    Some((*id, props.test_id.as_deref().map(str::to_owned)))
                }
                _ => None,
            })
            .collect()
    };
    let named = |sent: &[(NodeId, Option<String>)], name: &str| {
        sent.iter()
            .find(|(_, t)| t.as_deref() == Some(name))
            .map(|(id, _)| *id)
    };
    let mut c = core();
    c.mount_root(&Root::new::<Renamed>(|| RenamedProps {}));
    let first = ids(&c.commit().unwrap());
    let next = named(&first, "next").unwrap();
    let root = named(&first, "a").expect("the id given it");
    assert!(named(&first, "own").is_none(), "{first:?}");
    // The root's own label changes: the label goes, and the id it was
    // given neither goes again nor gives way to its own.
    assert!(c.component_event(root, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::AccessibilityLabel { id, .. } if *id == root)),
        "{:?}",
        batch.items
    );
    assert_eq!(ids(&batch), [], "{:?}", batch.items);
    // A second root update must not resend the given id after the child
    // changed its own attributes in the previous commit.
    assert!(c.component_event(root, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(ids(&batch), [], "{:?}", batch.items);
    // Another id given.
    assert!(c.component_event(next, EventKind::Press, &EventPayload::None));
    let sent = ids(&c.commit().unwrap());
    assert!(named(&sent, "b").is_some(), "{sent:?}");
    // None given: the root's own.
    assert!(c.component_event(next, EventKind::Press, &EventPayload::None));
    let sent = ids(&c.commit().unwrap());
    assert!(named(&sent, "own").is_some(), "{sent:?}");
}

/// A page whose header's colors are typed styles, theme colors among
/// them.
#[derive(Default)]
struct Page;

#[derive(Clone, PartialEq, Props)]
struct PageProps {}

impl Component for Page {
    type Props = PageProps;
    type Event = NoEvent;

    // The core's own stack and screen: `nsh_base`'s wrap them.
    #[allow(deprecated)]
    fn view(_: PageProps, _: Scope<NoEvent>) -> impl IntoElement {
        stack().flex_1().child(
            screen()
                .title("Page")
                .header_style_with(|s| {
                    s.bg(AdaptiveColor::rgb(0xffffff, 0x000000))
                        .text_color(rgb(0x00ff00))
                        .tint_color(rgb(0x0000ff))
                })
                .child(view().flex_1()),
        )
    }
}

#[test]
fn typed_header_styles_reach_the_screens_config() {
    let mut c = core();
    c.mount_root(&Root::new::<Page>(|| PageProps {}));
    let config = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
    };
    let first = config(&c.commit().unwrap()).expect("a screen");
    assert_eq!(first.background_color, Some(crate::Color(0xffffffff)));
    assert_eq!(first.title_color, Some(crate::Color(0x00ff00ff)));
    assert_eq!(first.tint_color, Some(crate::Color(0x0000ffff)));
    // Dark appearance: the theme color switches natively.
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        dark: true,
        ..Default::default()
    });
    let dark = config(&c.commit().unwrap()).expect("restyled");
    assert_eq!(dark.background_color, Some(crate::Color(0x000000ff)));
}

/// A screen whose `header_style` is typed while `TYPED` is set.
#[derive(Default)]
struct TypedHeaderPage;

#[derive(Clone, PartialEq, Props)]
struct TypedHeaderPageProps {}

thread_local! {
    static TYPED: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

impl Component for TypedHeaderPage {
    type Props = TypedHeaderPageProps;
    type Event = NoEvent;

    // The core's own stack and screen: `nsh_base`'s wrap them.
    #[allow(deprecated)]
    fn view(_: TypedHeaderPageProps, _: Scope<NoEvent>) -> impl IntoElement {
        let typed = signal(true);
        TYPED.with(|s| s.set(Some(typed)));
        stack().flex_1().child(
            screen()
                .title("Page")
                .header_style(move || {
                    if typed.get() {
                        crate::element::Style::from(
                            crate::element::StyleRefinement::default().bg(rgb(0x00ff00)),
                        )
                    } else {
                        crate::element::Style::default()
                    }
                })
                .child(view().flex_1()),
        )
    }
}

/// A `header_style` that stops carrying typed styles takes their colors
/// off the header: the class list they made is no longer set.
#[test]
fn a_header_style_without_typed_styles_clears_the_headers_typed_colors() {
    let mut c = core();
    c.mount_root(&Root::new::<TypedHeaderPage>(|| TypedHeaderPageProps {}));
    let config = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
    };
    let first = config(&c.commit().unwrap()).expect("a screen");
    assert_eq!(first.background_color, Some(crate::Color(0x00ff00ff)));
    let typed = TYPED.with(Cell::get).expect("mounted");
    {
        let _entered = c.components.runtime.enter();
        typed.set(false);
    }
    let batch = c.commit().expect("the header's colors went");
    let plain = config(&batch).expect("updated");
    assert_eq!(plain.background_color, None);
}

/// A screen whose header hairline follows `SHADOW`.
#[derive(Default)]
struct ShadowPage;

#[derive(Clone, PartialEq, Props)]
struct ShadowPageProps {}

thread_local! {
    static SHADOW: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

impl Component for ShadowPage {
    type Props = ShadowPageProps;
    type Event = NoEvent;

    // The core's own stack and screen: `nsh_base`'s wrap them.
    #[allow(deprecated)]
    fn view(_: ShadowPageProps, _: Scope<NoEvent>) -> impl IntoElement {
        let shadow = signal(true);
        SHADOW.with(|s| s.set(Some(shadow)));
        stack().flex_1().child(
            screen()
                .title("Page")
                .header_shadow_visible(move || shadow.get())
                .child(view().flex_1()),
        )
    }
}

/// The header hairline is on by default and follows its signal.
#[test]
fn the_header_shadow_reaches_the_screens_config() {
    assert!(crate::ScreenConfig::default().header_shadow_visible);
    let mut c = core();
    c.mount_root(&Root::new::<ShadowPage>(|| ShadowPageProps {}));
    let config = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
    };
    let first = config(&c.commit().unwrap()).expect("a screen");
    assert!(first.header_shadow_visible);
    let shadow = SHADOW.with(Cell::get).expect("mounted");
    {
        let _entered = c.components.runtime.enter();
        shadow.set(false);
    }
    let hidden = config(&c.commit().unwrap()).expect("updated");
    assert!(!hidden.header_shadow_visible);
}

/// A screen whose title alignment follows `ALIGN`.
#[derive(Default)]
struct AlignPage;

#[derive(Clone, PartialEq, Props)]
struct AlignPageProps {}

thread_local! {
    static ALIGN: Cell<Option<Signal<crate::HeaderTitleAlign>>> = const { Cell::new(None) };
}

impl Component for AlignPage {
    type Props = AlignPageProps;
    type Event = NoEvent;

    // The core's own stack and screen: `nsh_base`'s wrap them.
    #[allow(deprecated)]
    fn view(_: AlignPageProps, _: Scope<NoEvent>) -> impl IntoElement {
        let align = signal(crate::HeaderTitleAlign::Left);
        ALIGN.with(|s| s.set(Some(align)));
        stack().flex_1().child(
            screen()
                .title("Page")
                .header_title_align(move || align.get())
                .child(view().flex_1()),
        )
    }
}

/// The title starts at the left by default and follows its signal.
#[test]
fn the_header_title_align_reaches_the_screens_config() {
    assert_eq!(
        crate::ScreenConfig::default().title_align,
        crate::HeaderTitleAlign::Left
    );
    let mut c = core();
    c.mount_root(&Root::new::<AlignPage>(|| AlignPageProps {}));
    let config = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
    };
    let first = config(&c.commit().unwrap()).expect("a screen");
    assert_eq!(first.title_align, crate::HeaderTitleAlign::Left);
    let align = ALIGN.with(Cell::get).expect("mounted");
    {
        let _entered = c.components.runtime.enter();
        align.set(crate::HeaderTitleAlign::Center);
    }
    let centered = config(&c.commit().unwrap()).expect("updated");
    assert_eq!(centered.title_align, crate::HeaderTitleAlign::Center);
}

/// A transparent screen whose header background on scroll follows
/// `ON_SCROLL`.
#[derive(Default)]
struct OnScrollPage;

#[derive(Clone, PartialEq, Props)]
struct OnScrollPageProps {}

thread_local! {
    static ON_SCROLL: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

impl Component for OnScrollPage {
    type Props = OnScrollPageProps;
    type Event = NoEvent;

    // The core's own stack and screen: `nsh_base`'s wrap them.
    #[allow(deprecated)]
    fn view(_: OnScrollPageProps, _: Scope<NoEvent>) -> impl IntoElement {
        let on = signal(false);
        ON_SCROLL.with(|s| s.set(Some(on)));
        stack().flex_1().child(
            screen()
                .title("Page")
                .header_transparent(true)
                .header_background_on_scroll(move || on.get())
                .child(view().flex_1()),
        )
    }
}

/// The header background on scroll is off by default and follows its
/// signal.
#[test]
fn the_header_background_on_scroll_reaches_the_screens_config() {
    assert!(!crate::ScreenConfig::default().header_background_on_scroll);
    let mut c = core();
    c.mount_root(&Root::new::<OnScrollPage>(|| OnScrollPageProps {}));
    let config = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
    };
    let first = config(&c.commit().unwrap()).expect("a screen");
    assert!(first.header_transparent);
    assert!(!first.header_background_on_scroll);
    let on = ON_SCROLL.with(Cell::get).expect("mounted");
    {
        let _entered = c.components.runtime.enter();
        on.set(true);
    }
    let updated = config(&c.commit().unwrap()).expect("updated");
    assert!(updated.header_background_on_scroll);
}

/// A screen whose `contentBackground` follows `CONTENT_BACKGROUND`.
#[derive(Default)]
struct ContentBackgroundPage;

#[derive(Clone, PartialEq, Props)]
struct ContentBackgroundPageProps {}

thread_local! {
    static CONTENT_BACKGROUND: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

impl Component for ContentBackgroundPage {
    type Props = ContentBackgroundPageProps;
    type Event = NoEvent;

    #[allow(deprecated)]
    fn view(_: ContentBackgroundPageProps, _: Scope<NoEvent>) -> impl IntoElement {
        let on = signal(false);
        CONTENT_BACKGROUND.with(|s| s.set(Some(on)));
        stack().flex_1().child(
            screen()
                .title("Page")
                .content_background(move || on.get())
                .child(view().flex_1()),
        )
    }
}

/// A screen's content background is on by default; `contentBackground` turns it off and on.
#[test]
fn the_content_background_reaches_the_screens_config() {
    assert!(crate::ScreenConfig::default().content_background);
    let mut c = core();
    c.mount_root(&Root::new::<ContentBackgroundPage>(|| {
        ContentBackgroundPageProps {}
    }));
    let config = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
    };
    assert!(
        !config(&c.commit().unwrap())
            .expect("a screen")
            .content_background
    );
    let on = CONTENT_BACKGROUND.with(Cell::get).expect("mounted");
    {
        let _entered = c.components.runtime.enter();
        on.set(true);
    }
    assert!(
        config(&c.commit().unwrap())
            .expect("updated")
            .content_background
    );
}

/// A screen whose trailing header button is UIKit's own.
#[derive(Default)]
struct SystemItemPage;

#[derive(Clone, PartialEq, Props)]
struct SystemItemPageProps {}

impl Component for SystemItemPage {
    type Props = SystemItemPageProps;
    type Event = NoEvent;

    // The core's own stack and screen: `nsh_base`'s wrap them.
    #[allow(deprecated)]
    fn view(_: SystemItemPageProps, _: Scope<NoEvent>) -> impl IntoElement {
        stack().flex_1().child(
            screen()
                .header_right_system_item(crate::HeaderSystemItem::Add)
                .header_right(view().on_press(|_: &()| {}))
                .child(view().flex_1()),
        )
    }
}

/// The platform draws the trailing header button itself, by the name the
/// screen passes (`add` here); the `headerRight` view stays the press
/// target either way.
#[test]
fn a_system_header_button_reaches_the_screens_config() {
    let mut c = core();
    c.mount_root(&Root::new::<SystemItemPage>(|| SystemItemPageProps {}));
    let config = c
        .commit()
        .unwrap()
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
        .expect("a screen");
    assert_eq!(config.right_system_item, Some(crate::HeaderSystemItem::Add));
    assert!(config.right.is_some(), "the trailing slot is set");
}

/// A screen whose trailing header item shows a button only while `SHOWN`
/// says so.
#[derive(Default)]
struct OptionalItemPage;

#[derive(Clone, PartialEq, Props)]
struct OptionalItemPageProps {}

thread_local! {
    static SHOWN: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

impl Component for OptionalItemPage {
    type Props = OptionalItemPageProps;
    type Event = NoEvent;

    // The core's own stack and screen: `nsh_base`'s wrap them.
    #[allow(deprecated)]
    fn view(_: OptionalItemPageProps, _: Scope<NoEvent>) -> impl IntoElement {
        let shown = signal(false);
        SHOWN.with(|s| s.set(Some(shown)));
        stack().flex_1().child(
            screen()
                .header_right(when(shown, || view().w(px(24.0)).h(px(24.0))))
                .child(view().flex_1()),
        )
    }
}

/// The last screen options of `batch`, if it has any.
fn last_screen_config(batch: &MountBatch) -> Option<ScreenConfig> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
        _ => None,
    })
}

/// A header item whose content is gone shows nothing: the screen's
/// options leave it out (the iOS bar would wrap it in an empty button),
/// and put it back when its content returns.
#[test]
fn an_empty_header_item_is_left_out_of_the_screens_config() {
    let mut c = core();
    c.mount_root(&Root::new::<OptionalItemPage>(|| OptionalItemPageProps {}));
    let first = last_screen_config(&c.commit().unwrap()).expect("a screen");
    assert_eq!(first.right, None, "nothing shows in the trailing slot");
    let shown = SHOWN.with(Cell::get).unwrap();
    {
        let _entered = c.components.runtime.enter();
        shown.set(true);
    }
    let config = last_screen_config(&c.commit().unwrap()).expect("options again");
    assert!(config.right.is_some(), "the trailing slot shows its button");
    {
        let _entered = c.components.runtime.enter();
        shown.set(false);
    }
    let config = last_screen_config(&c.commit().unwrap()).expect("options again");
    assert_eq!(config.right, None, "the trailing slot is empty again");
    // Nothing changed: no options again.
    let batch = c.commit();
    assert!(batch.is_none_or(|b| last_screen_config(&b).is_none()));
}

#[derive(Default)]
struct OptionalTitlePage;

#[derive(Clone, PartialEq, Props)]
struct OptionalTitlePageProps {}

thread_local! {
    static TITLE_SHOWN: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

impl Component for OptionalTitlePage {
    type Props = OptionalTitlePageProps;
    type Event = NoEvent;

    #[allow(deprecated)]
    fn view(_: OptionalTitlePageProps, _: Scope<NoEvent>) -> impl IntoElement {
        let shown = signal(false);
        TITLE_SHOWN.with(|s| s.set(Some(shown)));
        stack().flex_1().child(
            screen()
                .title("Chat")
                .header_title(when(shown, || view().w(px(80.0)).h(px(24.0))))
                .child(view().flex_1()),
        )
    }
}

/// A title view with nothing to show leaves the platform's title text,
/// and comes back when its content does (allsum-nsh#1900).
#[test]
fn an_empty_header_title_falls_back_to_the_system_title() {
    let mut c = core();
    c.mount_root(&Root::new::<OptionalTitlePage>(
        || OptionalTitlePageProps {},
    ));
    let first = last_screen_config(&c.commit().unwrap()).expect("a screen");
    assert_eq!(first.title_view, None, "nothing shows in the title slot");
    let shown = TITLE_SHOWN.with(Cell::get).unwrap();
    {
        let _entered = c.components.runtime.enter();
        shown.set(true);
    }
    let config = last_screen_config(&c.commit().unwrap()).expect("options again");
    assert!(config.title_view.is_some(), "the title view shows");
    {
        let _entered = c.components.runtime.enter();
        shown.set(false);
    }
    let config = last_screen_config(&c.commit().unwrap()).expect("options again");
    assert_eq!(config.title_view, None, "back to the system title");
}

/// Without the prop the header is built as before: no system button, so
/// the platform wraps the app's `headerRight` view instead.
#[test]
fn a_screen_without_the_prop_has_no_system_header_button() {
    let mut c = core();
    c.mount_root(&Root::new::<Page>(|| PageProps {}));
    let config = c
        .commit()
        .unwrap()
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
        .expect("a screen");
    assert_eq!(config.right_system_item, None);
}

/// A screen whose header buttons are UIKit's own: a system item on the
/// left, an SF Symbol on the right.
#[derive(Default)]
struct SymbolPage;

#[derive(Clone, PartialEq, Props)]
struct SymbolPageProps {}

impl Component for SymbolPage {
    type Props = SymbolPageProps;
    type Event = NoEvent;

    #[allow(deprecated)]
    fn view(_: SymbolPageProps, _: Scope<NoEvent>) -> impl IntoElement {
        stack().flex_1().child(
            screen()
                .header_left_system_item(crate::HeaderSystemItem::Close)
                .header_left(view().on_press(|_: &()| {}))
                .header_right_symbol("slider.horizontal.3")
                .header_right(view().on_press(|_: &()| {}))
                .child(view().flex_1()),
        )
    }
}

/// Both slots take a UIKit button: the leading one by a system item, the
/// trailing one by an SF Symbol's name; the app's views stay the press
/// targets.
#[test]
fn leading_and_symbol_header_buttons_reach_the_screens_config() {
    let mut c = core();
    c.mount_root(&Root::new::<SymbolPage>(|| SymbolPageProps {}));
    let config = c
        .commit()
        .unwrap()
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
        .expect("a screen");
    assert_eq!(
        config.left_system_item,
        Some(crate::HeaderSystemItem::Close)
    );
    assert_eq!(config.left_symbol, None);
    assert_eq!(config.right_system_item, None);
    assert_eq!(config.right_symbol.as_deref(), Some("slider.horizontal.3"));
    assert!(
        config.left.is_some() && config.right.is_some(),
        "both slots are set"
    );
}

/// A screen whose trailing bar is several UIKit buttons, one with a menu.
#[derive(Default)]
struct RightItemsPage;

#[derive(Clone, PartialEq, Props)]
struct RightItemsPageProps {}

impl Component for RightItemsPage {
    type Props = RightItemsPageProps;
    type Event = NoEvent;

    #[allow(deprecated)]
    fn view(_: RightItemsPageProps, _: Scope<NoEvent>) -> impl IntoElement {
        use crate::{
            HeaderSystemItem,
            element::{desktop::MenuItem, header::HeaderItem},
        };
        stack().flex_1().child(
            screen()
                .header_right_items(vec![
                    HeaderItem::system(HeaderSystemItem::Edit).key("edit"),
                    HeaderItem::symbol("ellipsis.circle").key("more").menu([
                        MenuItem::new("Share"),
                        MenuItem::submenu("Danger", [MenuItem::new("Delete").destructive(true)])
                            .inline(true),
                    ]),
                ])
                .header_right_system_item(HeaderSystemItem::Add)
                .header_right(view().on_press(|_: &()| {}))
                .child(view().flex_1()),
        )
    }
}

/// Trailing `header_right_items` reach the screen's config, including a
/// menu; a non-empty list leaves the single system item set too (the
/// platform prefers the list).
#[test]
fn trailing_header_items_reach_the_screens_config() {
    let mut c = core();
    c.mount_root(&Root::new::<RightItemsPage>(|| RightItemsPageProps {}));
    let config = c
        .commit()
        .unwrap()
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
        .expect("a screen");
    assert_eq!(config.right_items.len(), 2);
    assert_eq!(config.right_items[0].key.as_deref(), Some("edit"));
    assert_eq!(
        config.right_items[0].content,
        crate::HeaderItemContent::SystemItem(crate::HeaderSystemItem::Edit)
    );
    assert_eq!(config.right_items[1].key.as_deref(), Some("more"));
    let menu = config.right_items[1].menu.as_ref().expect("a menu");
    assert_eq!(menu.len(), 2);
    assert_eq!(
        config.right_system_item,
        Some(crate::HeaderSystemItem::Add),
        "the single system item stays in the config; the platform prefers the list"
    );
}

/// Leading `header_left_items` reach the screen's config next to the
/// trailing ones, each list with its own handlers: a symbol with a
/// title is one button, and pressing either side runs its own handler.
#[test]
fn leading_header_items_reach_the_screens_config() {
    use std::cell::Cell;

    use crate::{
        EventKind, EventPayload, HeaderItemContent, PayloadValue, ROOT_ID,
        element::header::HeaderItem,
    };

    thread_local! {
        static LEFT: Cell<u32> = const { Cell::new(0) };
        static RIGHT: Cell<u32> = const { Cell::new(0) };
    }
    LEFT.with(|c| c.set(0));
    RIGHT.with(|c| c.set(0));

    #[derive(Default)]
    struct LeftItemsPage;
    #[derive(Clone, PartialEq, Props)]
    struct LeftItemsPageProps {}
    impl Component for LeftItemsPage {
        type Props = LeftItemsPageProps;
        type Event = NoEvent;
        fn view(_: LeftItemsPageProps, _: Scope<NoEvent>) -> impl IntoElement {
            stack().flex_1().child(
                screen()
                    .header_left_items(vec![
                        HeaderItem::symbol("line.3.horizontal")
                            .label("Chats")
                            .key("menu"),
                        HeaderItem::symbol_title("sparkles", "Upgrade")
                            .key("upgrade")
                            .shares_background(false)
                            .on_press(|| LEFT.with(|c| c.set(c.get() + 1))),
                    ])
                    .header_right_items(vec![
                        HeaderItem::symbol("square.and.pencil")
                            .key("new")
                            .badge("3")
                            .on_press(|| RIGHT.with(|c| c.set(c.get() + 1))),
                    ])
                    .header_left_symbol("line.3.horizontal")
                    .header_left(view().on_press(|_: &()| {}))
                    .child(view().flex_1()),
            )
        }
    }

    let mut c = core();
    c.mount_root(&Root::new::<LeftItemsPage>(|| LeftItemsPageProps {}));
    let config = c
        .commit()
        .unwrap()
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
        .expect("a screen");
    assert_eq!(config.left_items.len(), 2);
    assert_eq!(config.left_items[0].key.as_deref(), Some("menu"));
    assert_eq!(config.left_items[0].label.as_deref(), Some("Chats"));
    assert_eq!(
        config.left_items[1].content,
        HeaderItemContent::SymbolTitle {
            symbol: "sparkles".into(),
            title: "Upgrade".into()
        }
    );
    assert!(config.left_items[0].shares_background);
    assert!(!config.left_items[1].shares_background);
    assert_eq!(
        config.left_symbol.as_deref(),
        Some("line.3.horizontal"),
        "the single symbol stays in the config; the platform prefers the list"
    );
    assert_eq!(config.right_items.len(), 1);
    assert_eq!(config.left_items[0].badge, None);
    assert_eq!(config.right_items[0].badge.as_deref(), Some("3"));
    let menu = |id| EventPayload::Map(vec![("id", PayloadValue::Number(id as f64))]);
    let (left, right) = (
        config.left_items[1].press_id,
        config.right_items[0].press_id,
    );
    assert!(left != 0 && right != 0 && left != right);
    assert!(c.component_event(ROOT_ID, EventKind::Menu, &menu(left)));
    assert_eq!((LEFT.with(Cell::get), RIGHT.with(Cell::get)), (1, 0));
    assert!(c.component_event(ROOT_ID, EventKind::Menu, &menu(right)));
    assert_eq!((LEFT.with(Cell::get), RIGHT.with(Cell::get)), (1, 1));
}

/// A header button's `on_press` and a menu item's `on_select` run when
/// the platform reports their ids as the root's `Menu` event; replacing
/// the items (same keys, so UIKit keeps the buttons) assigns new ids
/// and drops the previous generation's handlers.
#[test]
fn trailing_header_item_handlers_run_on_menu_and_drop_when_replaced() {
    use std::cell::Cell;

    use crate::{
        EventKind, EventPayload, HeaderSystemItem, PayloadValue, ROOT_ID,
        element::{desktop::MenuItem, header::HeaderItem, reactive::signal},
    };

    thread_local! {
        static PRESSES: Cell<u32> = const { Cell::new(0) };
        static SELECTS: Cell<u32> = const { Cell::new(0) };
    }
    PRESSES.with(|c| c.set(0));
    SELECTS.with(|c| c.set(0));

    #[derive(Default)]
    struct HandlersPage;
    #[derive(Clone, PartialEq, Props)]
    struct HandlersPageProps {}
    impl Component for HandlersPage {
        type Props = HandlersPageProps;
        type Event = NoEvent;
        fn view(_: HandlersPageProps, _: Scope<NoEvent>) -> impl IntoElement {
            // `phase` cannot be named `gen` (edition 2024 keyword).
            let phase = signal(0u32);
            stack().flex_1().child(
                screen()
                    .header_right_items(move || {
                        let suspended = phase.get() != 0;
                        vec![
                            HeaderItem::system(HeaderSystemItem::Edit)
                                .key("edit")
                                .on_press(|| PRESSES.with(|c| c.set(c.get() + 1))),
                            HeaderItem::symbol("ellipsis.circle").key("more").menu([
                                MenuItem::new(if suspended { "Reinstate" } else { "Suspend" })
                                    .on_select(|| SELECTS.with(|c| c.set(c.get() + 1))),
                            ]),
                        ]
                    })
                    .child(view().flex_1().on_press(move |_: &()| {
                        phase.set(1);
                    })),
            )
        }
    }

    let mut c = core();
    c.mount_root(&Root::new::<HandlersPage>(|| HandlersPageProps {}));
    let batch = c.commit().unwrap();
    let config = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
        .expect("a screen");
    let content_id = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events }
                if events.contains(EventKind::Press) && *id != ROOT_ID =>
            {
                Some(*id)
            }
            _ => None,
        })
        .expect("the content view");
    let press_id = config.right_items[0].press_id;
    let select_id = match &config.right_items[1].menu.as_ref().unwrap()[0] {
        crate::desktop::MenuItem::Action(a) => a.id,
        _ => panic!("action"),
    };
    assert!(press_id != 0 && select_id != 0);
    let menu = |id| EventPayload::Map(vec![("id", PayloadValue::Number(id as f64))]);
    assert!(c.component_event(ROOT_ID, EventKind::Menu, &menu(press_id)));
    assert_eq!(PRESSES.with(|c| c.get()), 1);
    assert!(c.component_event(ROOT_ID, EventKind::Menu, &menu(select_id)));
    assert_eq!(SELECTS.with(|c| c.get()), 1);

    // Same keys / looks: the platform keeps the buttons. The binding
    // still gives each a new id; the previous generation is gone.
    assert!(c.component_event(content_id, EventKind::Press, &EventPayload::None));
    let updated = c
        .commit()
        .unwrap()
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ScreenConfig { config, .. } => Some((**config).clone()),
            _ => None,
        })
        .expect("updated screen");
    assert!(
        crate::element::header::same_buttons(&config.right_items, &updated.right_items),
        "identity stays so UIKit keeps the UIBarButtonItems"
    );
    let new_press_id = updated.right_items[0].press_id;
    let new_select_id = match &updated.right_items[1].menu.as_ref().unwrap()[0] {
        crate::desktop::MenuItem::Action(a) => {
            assert_eq!(a.label, "Reinstate");
            a.id
        }
        _ => panic!("action"),
    };
    assert_ne!(new_press_id, press_id);
    assert_ne!(new_select_id, select_id);
    assert!(new_press_id != 0 && new_select_id != 0);

    assert!(c.component_event(ROOT_ID, EventKind::Menu, &menu(press_id)));
    assert_eq!(PRESSES.with(|c| c.get()), 1, "stale press id is dropped");
    assert!(c.component_event(ROOT_ID, EventKind::Menu, &menu(select_id)));
    assert_eq!(SELECTS.with(|c| c.get()), 1, "stale menu id is dropped");

    assert!(c.component_event(ROOT_ID, EventKind::Menu, &menu(new_press_id)));
    assert_eq!(PRESSES.with(|c| c.get()), 2);
    assert!(c.component_event(ROOT_ID, EventKind::Menu, &menu(new_select_id)));
    assert_eq!(SELECTS.with(|c| c.get()), 2);
}

/// A selectable view's `context_menu` reaches its view props as plain items,
/// separators and the selection roles (other roles, submenus and shortcuts
/// left out), and a chosen item's `on_select` runs when the platform reports
/// its id as the root's `Menu` event.
#[test]
fn context_menu_items_reach_the_view_and_run_when_chosen() {
    use std::cell::Cell;

    use crate::{
        EventKind, EventPayload, PayloadValue, ROOT_ID,
        desktop::{MenuItem as PlatformItem, MenuRole},
        element::desktop::MenuItem,
    };

    thread_local! {
        static CHOSEN: Cell<u32> = const { Cell::new(0) };
    }
    CHOSEN.with(|c| c.set(0));

    #[derive(Default)]
    struct Area;
    #[derive(Clone, PartialEq, Props)]
    struct AreaProps {}
    impl Component for Area {
        type Props = AreaProps;
        type Event = NoEvent;
        fn view(_: AreaProps, _: Scope<NoEvent>) -> impl IntoElement {
            view()
                .selectable(true)
                .context_menu(vec![
                    MenuItem::separator(),
                    MenuItem::role(MenuRole::Copy),
                    MenuItem::role(MenuRole::SelectAll),
                    MenuItem::role(MenuRole::Quit),
                    MenuItem::new("Highlight")
                        .shortcut("mod+h")
                        .on_select(|| CHOSEN.with(|c| c.set(c.get() + 1))),
                    MenuItem::separator(),
                    MenuItem::separator(),
                    MenuItem::submenu("More", [MenuItem::new("Nested")]),
                    MenuItem::new("Define").disabled(true),
                    MenuItem::separator(),
                ])
                .child(text("Some words"))
        }
    }

    let mut c = core();
    c.mount_root(&Root::new::<Area>(|| AreaProps {}));
    let batch = c.commit().unwrap();
    let menu = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ViewProps { props, .. } if props.selectable_view => {
                Some(props.context_menu.clone())
            }
            _ => None,
        })
        .expect("the selectable view's props")
        .expect("its context menu");
    let [
        PlatformItem::Action(copy),
        PlatformItem::Action(select_all),
        PlatformItem::Action(highlight),
        PlatformItem::Separator,
        PlatformItem::Action(define),
    ] = &menu[..]
    else {
        panic!("selection roles, plain items and one separator: {menu:?}");
    };
    assert_eq!(copy.role, Some(MenuRole::Copy));
    assert!(copy.label.is_empty());
    assert_eq!(select_all.role, Some(MenuRole::SelectAll));
    assert!(select_all.label.is_empty());
    assert_eq!(highlight.label, "Highlight");
    assert_eq!(highlight.shortcut, None);
    assert_ne!(highlight.id, 0);
    assert_eq!(define.label, "Define");
    assert!(!define.enabled);
    assert_eq!(define.id, 0, "no handler, no id");

    let chosen = EventPayload::Map(vec![("id", PayloadValue::Number(highlight.id as f64))]);
    assert!(c.component_event(ROOT_ID, EventKind::Menu, &chosen));
    assert_eq!(CHOSEN.with(|c| c.get()), 1);
}

/// A Rust component that renders a native component.
#[derive(Default)]
struct NativeHost;

#[derive(Clone, PartialEq, Props)]
struct NativeHostProps {}

impl Component for NativeHost {
    type Props = NativeHostProps;
    type Event = NoEvent;

    fn view(_: NativeHostProps, _: Scope<NoEvent>) -> impl IntoElement {
        crate::element::native("test.native")
            .prop("items", serde_json::json!([1]))
            .flex_1()
    }
}

/// The platform is told which component a Rust `native()` element holds,
/// and gets its props.
#[test]
fn a_native_component_from_rust_is_named() {
    let mut c = core();
    c.mount_root(&Root::new::<NativeHost>(|| NativeHostProps {}));
    let batch = c.commit().unwrap();
    let named = batch
        .items
        .iter()
        .any(|i| matches!(i, MountItem::Component { name, .. } if &**name == "test.native"));
    assert!(
        named,
        "the platform is told which component to make: {:#?}",
        batch.items
    );
    let props = batch.items.iter().any(|i| {
        matches!(i, MountItem::ComponentProps { props, .. }
            if props.iter().any(|(k, _)| &**k == "items"))
    });
    assert!(props, "its props reach it");
}

/// A Rust component whose root is [`NativeHost`]: it makes that one on its
/// own host, under a second id of that node.
#[derive(Default)]
struct NativeHostWrapper;

impl Component for NativeHostWrapper {
    type Props = NativeHostProps;
    type Event = NoEvent;

    fn view(_: NativeHostProps, _: Scope<NoEvent>) -> impl IntoElement {
        NativeHost::element(NativeHostProps {})
    }
}

/// A Rust component whose root is a GPU view naming a registered renderer.
#[derive(Default)]
struct GpuViewHost;

impl Component for GpuViewHost {
    type Props = NativeHostProps;
    type Event = NoEvent;

    fn view(_: NativeHostProps, _: Scope<NoEvent>) -> impl IntoElement {
        crate::element::gpu_view()
            .renderer_named("test/scene")
            .prop("exposure", serde_json::json!(1.5))
            .flex_1()
    }
}

/// A Rust component whose root is [`GpuViewHost`].
#[derive(Default)]
struct GpuViewHostWrapper;

impl Component for GpuViewHostWrapper {
    type Props = NativeHostProps;
    type Event = NoEvent;

    fn view(_: NativeHostProps, _: Scope<NoEvent>) -> impl IntoElement {
        GpuViewHost::element(NativeHostProps {})
    }
}

/// A view holding [`NativeHostWrapper`].
#[derive(Default)]
struct NativeHostParent;

impl Component for NativeHostParent {
    type Props = NativeHostProps;
    type Event = NoEvent;

    fn view(_: NativeHostProps, _: Scope<NoEvent>) -> impl IntoElement {
        view()
            .flex_1()
            .child(NativeHostWrapper::element(NativeHostProps {}))
    }
}

/// A view holding [`GpuViewHostWrapper`].
#[derive(Default)]
struct GpuViewHostParent;

impl Component for GpuViewHostParent {
    type Props = NativeHostProps;
    type Event = NoEvent;

    fn view(_: NativeHostProps, _: Scope<NoEvent>) -> impl IntoElement {
        view()
            .flex_1()
            .child(GpuViewHostWrapper::element(NativeHostProps {}))
    }
}

/// The id of the view `pred` picks out of `items`, once.
fn the_view(items: &[MountItem], what: &str, pred: impl Fn(&MountItem) -> bool) -> NodeId {
    let ids: Vec<NodeId> = items
        .iter()
        .filter(|i| pred(i))
        .filter_map(MountItem::view)
        .collect();
    let [id] = ids[..] else {
        panic!("one {what}: {items:#?}");
    };
    id
}

/// A native component made by a component whose root is another component
/// is named to the platform under the id its view was made with, not the
/// nested component's other id for that node.
#[test]
fn a_native_component_under_a_component_root_is_named_by_its_view_id() {
    let mut c = core();
    c.mount_root(&Root::new::<NativeHostParent>(|| NativeHostProps {}));
    let items = c.commit().unwrap().items;
    let made = the_view(&items, "native view", |i| {
        matches!(
            i,
            MountItem::Create {
                kind: ViewKind::Native,
                ..
            }
        )
    });
    let named = the_view(
        &items,
        "component name",
        |i| matches!(i, MountItem::Component { name, .. } if &**name == "test.native"),
    );
    let props = the_view(&items, "component props", |i| {
        matches!(i, MountItem::ComponentProps { props, .. }
            if props.iter().any(|(k, _)| &**k == "items"))
    });
    assert_eq!(named, made, "{items:#?}");
    assert_eq!(props, made, "{items:#?}");
}

/// A GPU view made by a component whose root is another component gets
/// its renderer under the id its view was made with.
#[test]
fn a_gpu_view_under_a_component_root_gets_its_renderer_by_its_view_id() {
    let mut c = core();
    let source = crate::gpu::GpuSource::new(1_u8);
    let mut registry = crate::element::Registry::new();
    registry.gpu_renderer_source("test/scene", source.clone());
    c.set_components(registry);
    c.mount_root(&Root::new::<GpuViewHostParent>(|| NativeHostProps {}));
    let items = c.commit().unwrap().items;
    let gpu = the_view(
        &items,
        "renderer",
        |i| matches!(i, MountItem::GpuView { source: Some(s), .. } if *s == source),
    );
    let props = the_view(&items, "GPU view props", |i| {
        matches!(i, MountItem::ComponentProps { props, .. }
            if props.iter().any(|(k, _)| &**k == "exposure"))
    });
    assert_eq!(gpu, props, "{items:#?}");
    assert!(
        items
            .iter()
            .any(|i| matches!(i, MountItem::Create { id, .. } if *id == gpu)),
        "the renderer names a view that was made: {items:#?}"
    );
}

/// A Rust component that binds a native component's prop.
#[derive(Default)]
struct AnimatedNativeHost;

#[derive(Clone, PartialEq, Props)]
struct AnimatedNativeHostProps {}

impl Component for AnimatedNativeHost {
    type Props = AnimatedNativeHostProps;
    type Event = NoEvent;

    fn view(_: AnimatedNativeHostProps, _: Scope<NoEvent>) -> impl IntoElement {
        let v = animated_value(0.5);
        crate::element::native("test.native")
            .bind_animated_prop("progress", &v)
            .flex_1()
    }
}

#[test]
fn native_view_binds_animated_prop() {
    let mut c = core();
    c.mount_root(&Root::new::<AnimatedNativeHost>(|| {
        AnimatedNativeHostProps {}
    }));
    let batch = c.commit().unwrap();
    assert!(
            batch.items.iter().any(|i| matches!(
                i,
                MountItem::ComponentPropSlots { names, .. } if names.len() == 1 && &*names[0] == "progress"
            )),
            "{:#?}",
            batch.items
        );
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::AnimationBindings { bindings, .. }
            if bindings.iter().any(|(p, _)| *p == crate::animation::AnimationProp::ComponentSlot(0))
    )));
    // The value lives with the element, though the view let go of it.
    assert!(!batch.items.iter().any(|i| matches!(
        i,
        MountItem::Animation(crate::animation::AnimationOp::Release { .. })
    )));
}

/// A holder of its children as its view's root.
#[derive(Default)]
struct Tray;

#[derive(Clone, PartialEq, Props)]
struct TrayProps {
    children: Children,
}

impl Component for Tray {
    type Props = TrayProps;
    type Event = NoEvent;

    fn view(props: TrayProps, _: Scope<NoEvent>) -> impl IntoElement {
        Holder::element(HolderProps {
            children: Children::default(),
        })
        .opacity(0.5)
        .child(props.children)
    }
}

#[test]
fn a_js_host_of_a_rooted_component_takes_the_apps_styles_events_and_children() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Tray>();
    registry.register::<Plaque>();
    c.set_components(registry);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Plaque>().into()),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Class("opacity-25".into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    // The app's class goes after what the view gives the counter.
    assert_eq!(view_style_of(&batch, 2).map(|s| s.opacity), Some(0.25));
    // JS stops listening to presses: the counter's view still does.
    apply(
        &mut c,
        vec![
            Op::Listen {
                id: 2,
                event: EventKind::Press,
                enabled: true,
            },
            Op::Listen {
                id: 2,
                event: EventKind::Press,
                enabled: false,
            },
        ],
    );
    c.commit();
    let key = c.key(2).unwrap();
    assert!(c.nodes[key as usize].events.contains(EventKind::Press));
    // The app's classes change: the node follows.
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Class("opacity-75".into()),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).map(|s| s.opacity), Some(0.75));
    // A tray: JS's children go into the host itself.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::Component(std::any::type_name::<Tray>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 4,
                before: None,
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 4,
                child: 6,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(native_parent(&c, 6), Some(4));
    assert_eq!(creates(&batch), 2, "{:?}", batch.items);
    // Released: its nodes go, JS's child stays.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: ROOT_ID,
                child: 4,
            },
            Op::Release { id: 4 },
            Op::Release { id: 2 },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(c.key(6).is_ok());
    assert_eq!(native_parent(&c, 6), None);
    assert!(c.components.instances.is_empty());
    let deleted: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Delete { id } => Some(*id),
            _ => None,
        })
        .collect();
    assert!(deleted.contains(&2) && deleted.contains(&4), "{deleted:?}");
    assert_eq!(c.nodes.len(), 2, "the root and JS's child are left");
}

/// Places its corner slot as it is after a title, or padded when
/// `framed`.
#[derive(Default)]
struct Corner;

#[derive(Clone, PartialEq, Props)]
struct CornerProps {
    #[prop(default)]
    framed: bool,
    corner: crate::element::Prop<Option<Slot>>,
}

impl Component for Corner {
    type Props = CornerProps;
    type Event = NoEvent;

    fn view(props: CornerProps, _: Scope<NoEvent>) -> impl IntoElement {
        let framed = props.framed;
        view().child(text("title")).child(
            props
                .corner
                .place(move |c| if framed { c.p_2() } else { c }),
        )
    }
}

/// Fills corners: with a counter, with what a press switches (a
/// text, a view of a text), with a text shown while on, and framed.
#[derive(Default)]
struct Corners;

#[derive(Clone, PartialEq, Props)]
struct CornersProps {}

impl Component for Corners {
    type Props = CornersProps;
    type Event = NoEvent;

    fn view(_: CornersProps, _: Scope<NoEvent>) -> impl IntoElement {
        let n = signal(0);
        view()
            .on_press(move || n.update(|n| *n += 1))
            .child(Corner::element(CornerProps::default()).fill(
                "corner",
                Counter::element(CounterProps {
                    label: "Aside".into(),
                }),
            ))
            .child(dynamic(move || {
                // A corner each run, filled anew.
                let fill = if n.get() % 2 == 0 {
                    text("even").into_element()
                } else {
                    view().child(text("odd")).into_element()
                };
                Corner::element(CornerProps::default()).fill("corner", fill)
            }))
            .child(Corner::element(CornerProps::default()).fill(
                "corner",
                dynamic(move || (n.get() == 1).then(|| text("one"))),
            ))
            .child(
                Corner::element(CornerProps {
                    framed: true,
                    ..Default::default()
                })
                .fill("corner", text("framed")),
            )
    }
}

#[test]
fn a_slot_a_view_fills_is_placed_as_it_is() {
    let mut c = core();
    c.mount_root(&Root::new::<Corners>(|| CornersProps {}));
    let batch = c.commit().unwrap();
    let root = root_host(&batch);
    let corners = native_children(&c, root);
    assert_eq!(corners.len(), 4);
    // The third corner's fill shows nothing: its title alone.
    assert_eq!(native_children(&c, corners[2]).len(), 1);
    // The counter's host is the corner's child: no holder.
    let counted = native_parent(&c, text_node(&batch, "Aside 0")).expect("placed");
    assert_eq!(native_parent(&c, counted), Some(corners[0]));
    assert_eq!(native_children(&c, corners[0]).len(), 2);
    assert_eq!(
        native_parent(&c, text_node(&batch, "even")),
        Some(corners[1])
    );
    // Styled: in a node of the corner's own.
    let framed = native_parent(&c, text_node(&batch, "framed")).expect("placed");
    assert_ne!(framed, corners[3]);
    assert_eq!(native_parent(&c, framed), Some(corners[3]));
    // Its listener and events are its own.
    assert!(c.component_event(counted, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["Aside 1"]);
    // Filled anew: the new element takes the old one's place.
    assert!(c.component_event(root, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let odd = native_parent(&c, text_node(&batch, "odd")).expect("placed");
    let corners = native_children(&c, root);
    assert_eq!(native_parent(&c, odd), Some(corners[1]));
    assert_eq!(native_children(&c, corners[1]).len(), 2);
    // A fill that shows something now: placed in its corner.
    let one = text_node(&batch, "one");
    assert_eq!(native_parent(&c, one), Some(corners[2]));
    // And gone again (released with no holder to leave); even again.
    assert!(c.component_event(root, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert!(c.key(one).is_err(), "released");
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { .. })),
        "{:?}",
        batch.items
    );
    let corners = native_children(&c, root);
    assert_eq!(native_children(&c, corners[2]).len(), 1, "the title alone");
    let even = text_node(&batch, "even");
    assert_eq!(native_parent(&c, even), Some(corners[1]));
    assert_eq!(native_children(&c, corners[1]).len(), 2);
}

/// A row 300 × 40: its label slot made a button (no styles), then a 50 ×
/// 20 box.
#[derive(Default)]
struct LabeledRow;

#[derive(Clone, PartialEq, Props)]
struct LabeledRowProps {
    label: crate::element::Prop<Option<Slot>>,
}

impl Component for LabeledRow {
    type Props = LabeledRowProps;
    type Event = NoEvent;

    fn view(props: LabeledRowProps, _: Scope<NoEvent>) -> impl IntoElement {
        view()
            .flex_row()
            .items_center()
            .w(px(300.0))
            .h(px(40.0))
            .child(
                props
                    .label
                    .place(|c| c.role(crate::AccessibilityRole::Button)),
            )
            .child(view().w(px(50.0)).h(px(20.0)))
    }
}

/// Fills a row's label with a text that grows.
#[derive(Default)]
struct GrowingLabel;

#[derive(Clone, PartialEq, Props)]
struct GrowingLabelProps {}

impl Component for GrowingLabel {
    type Props = GrowingLabelProps;
    type Event = NoEvent;

    fn view(_: GrowingLabelProps, _: Scope<NoEvent>) -> impl IntoElement {
        LabeledRow::element(LabeledRowProps::default()).fill("label", text("grow").flex_1())
    }
}

/// The node a view wraps its fill of a slot in when the place gives it
/// props but no styles lays the fill out through: the fill grows along
/// the row as the component's own child would, the wrapper takes its
/// box and the fill sits at its origin.
#[test]
fn a_fill_in_a_wrapper_lays_out_in_the_components_layout() {
    let mut c = core();
    c.mount_root(&Root::new::<GrowingLabel>(|| GrowingLabelProps {}));
    let batch = c.commit().unwrap();
    let grow = text_node(&batch, "grow");
    let wrapper = native_parent(&c, grow).expect("placed");
    let row = native_parent(&c, wrapper).expect("placed");
    assert_eq!(native_children(&c, row).len(), 2, "the wrapper and the box");
    let wrapped = frame_of(&batch, wrapper).expect("a frame");
    assert_eq!(
        (wrapped.origin.x.0, wrapped.size.width.0),
        (0.0, 250.0),
        "grows to the box"
    );
    let grown = frame_of(&batch, grow).expect("a frame");
    assert_eq!(
        (grown.origin.x.0, grown.origin.y.0, grown.size.width.0),
        (0.0, 0.0, 250.0)
    );
    assert_eq!(grown.size.height, wrapped.size.height);
}

#[derive(Clone, PartialEq, Props)]
struct MidProps {
    corner: crate::element::Prop<Option<Slot>>,
}

/// Passes its corner slot on to a corner's.
#[component]
fn Mid(props: MidProps) -> impl IntoElement {
    view().child(Corner::element(CornerProps::default()).fill("corner", props.corner.place(|c| c)))
}

/// Fills a mid's corner with a text, and another's with what a press
/// switches (a text, nothing, a view of a text).
#[component]
fn Top() -> impl IntoElement {
    let n = signal(0);
    view()
        .on_press(move || n.update(|n| *n += 1))
        .child(mid().corner(text("deep")))
        .child(mid().corner(dynamic(move || match n.get() % 3 {
            0 => Some(text("switched").into_element()),
            1 => None,
            _ => Some(view().child(text("boxed")).into_element()),
        })))
}

#[test]
fn a_filled_slot_passed_on_to_another_slot_is_placed_there() {
    let mut c = core();
    c.mount_root(&Root::new::<Top>(|| ()));
    let batch = c.commit().unwrap();
    let top = root_host(&batch);
    // Each mid's view is its corner.
    let mids = native_children(&c, top);
    let [first, second] = [0, 1].map(|i| native_children(&c, mids[i])[0]);
    let deep = text_node(&batch, "deep");
    assert_eq!(native_parent(&c, deep), Some(first), "{:?}", batch.items);
    let switched = text_node(&batch, "switched");
    assert_eq!(native_parent(&c, switched), Some(second));
    // Gone, then a view of a text: the deeper corner follows.
    assert!(c.component_event(top, EventKind::Press, &EventPayload::None));
    c.commit().unwrap();
    assert_eq!(native_children(&c, second).len(), 1, "the title alone");
    assert!(c.component_event(top, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let boxed = native_parent(&c, text_node(&batch, "boxed")).expect("placed");
    assert_eq!(native_parent(&c, boxed), Some(second), "{:?}", batch.items);
}

/// A corner as its view's root, its fill switched by a press on it
/// (a text, a view of a text).
#[component]
fn RootedCorner() -> impl IntoElement {
    let on = signal(true);
    let flip = move || on.update(|o| *o = !*o);
    Corner::element(CornerProps::default()).fill(
        "corner",
        dynamic(move || {
            if on.get() {
                text("x").on_press(flip).into_element()
            } else {
                view().on_press(flip).child(text("y")).into_element()
            }
        }),
    )
}

#[test]
fn a_component_rooted_in_another_fills_its_slot() {
    let mut c = core();
    c.mount_root(&Root::new::<RootedCorner>(|| ()));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    assert_eq!(native_parent(&c, text_node(&batch, "x")), Some(host));
    assert_eq!(native_children(&c, host).len(), 2);
    for round in 0..4 {
        let fill = native_children(&c, host)[1];
        assert!(c.component_event(fill, EventKind::Press, &EventPayload::None));
        let batch = c.commit().unwrap();
        assert_eq!(
            native_children(&c, host).len(),
            2,
            "{round}: {:?}",
            batch.items
        );
    }
}

#[derive(Clone, PartialEq, Props)]
struct FocusCornerProps {
    corner: crate::element::Prop<Option<Slot>>,
}

/// Counts the focus its corner gets and loses: listeners the place
/// gives the slot.
#[component]
fn FocusCorner(props: FocusCornerProps) -> impl IntoElement {
    let (focused, blurred) = (signal(0), signal(0));
    view()
        .child(text(move || {
            format!("focus {} blur {}", focused.get(), blurred.get())
        }))
        .child(props.corner.place(move |c| {
            c.on_focus(move || focused.update(|n| *n += 1))
                .on_blur(move || blurred.update(|n| *n += 1))
        }))
}

/// Fills a focus corner with a focusable view it counts the presses
/// of, then (pressing "switch") with a focusable text in its place.
#[component]
fn FocusTop() -> impl IntoElement {
    let (presses, second) = (signal(0), signal(false));
    let press = move || presses.update(|n| *n += 1);
    view()
        .child(text(move || format!("pressed {}", presses.get())))
        .child(focus_corner().corner(dynamic(move || {
            if second.get() {
                text("second").focusable(true).into_element()
            } else {
                view()
                    .focusable(true)
                    .on_press(press)
                    .child(text("first"))
                    .into_element()
            }
        })))
        .child(
            view()
                .on_press(move || second.set(true))
                .child(text("switch")),
        )
}

/// A slot a Rust view fills with one element, whose place gives it
/// listeners: they go to that element as to a TSX app's in its holder
/// (the node around the fill keeps none), so the focus, which only the
/// focused element hears, reaches the component; the element's own
/// listeners run too, and an element made in its place takes them.
#[test]
fn a_fills_one_element_hears_the_listeners_its_place_gives() {
    let events = |c: &Core<FakeEngine>, id: NodeId| c.nodes[c.key(id).unwrap() as usize].events;
    let mut c = core();
    c.mount_root(&Root::new::<FocusTop>(|| ()));
    let batch = c.commit().unwrap();
    let switch = native_parent(&c, text_node(&batch, "switch")).expect("placed");
    let first = native_parent(&c, text_node(&batch, "first")).expect("placed");
    let holder = native_parent(&c, first).expect("in the node around the fill");
    assert!(events(&c, first).contains(EventKind::Focus));
    assert!(events(&c, first).contains(EventKind::Blur));
    assert!(events(&c, first).contains(EventKind::Press), "its own");
    assert!(!events(&c, holder).contains(EventKind::Focus));
    assert!(c.component_event(first, EventKind::Focus, &EventPayload::None));
    assert!(c.component_event(first, EventKind::Blur, &EventPayload::None));
    assert!(c.component_event(first, EventKind::Press, &EventPayload::None));
    let shown = texts(&c.commit().unwrap());
    assert!(shown.contains(&"focus 1 blur 1".into()), "{shown:?}");
    assert!(shown.contains(&"pressed 1".into()), "{shown:?}");
    // Another element in its place: the listeners follow it.
    assert!(c.component_event(switch, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let second = text_node(&batch, "second");
    assert!(c.key(first).is_err(), "released");
    assert_eq!(native_parent(&c, second), Some(holder));
    assert!(events(&c, second).contains(EventKind::Focus));
    assert!(!events(&c, holder).contains(EventKind::Focus));
    assert!(c.component_event(second, EventKind::Focus, &EventPayload::None));
    let shown = texts(&c.commit().unwrap());
    assert!(shown.contains(&"focus 2 blur 1".into()), "{shown:?}");
}

/// A focusable pad counting its presses.
#[component]
fn Pad() -> impl IntoElement {
    let presses = signal(0);
    view()
        .focusable(true)
        .on_press(move || presses.update(|n| *n += 1))
        .child(text(move || format!("pad {}", presses.get())))
}

/// A pad as its view's root: its node is made under the pad's id.
#[component]
fn RootedPad() -> impl IntoElement {
    pad()
}

/// Fills a focus corner with a rooted pad: a component whose view,
/// made once the slot places it, has another component as its root.
#[component]
fn RootedPadTop() -> impl IntoElement {
    view().child(focus_corner().corner(rooted_pad()))
}

/// A Rust fill that is a component whose view's root is another
/// component (a library button made of a base one) hears the
/// listeners its place gives, as a plain element does: its view is
/// made after the slot is placed, under the inner component's id, and
/// the slot's listeners follow it there. Its own listeners run too.
#[test]
fn a_fill_rooted_in_another_component_hears_the_listeners_its_place_gives() {
    let mut c = core();
    c.mount_root(&Root::new::<RootedPadTop>(|| ()));
    let batch = c.commit().unwrap();
    let pad = native_parent(&c, text_node(&batch, "pad 0")).expect("placed");
    let events = c.nodes[c.key(pad).unwrap() as usize].events;
    assert!(events.contains(EventKind::Focus));
    assert!(events.contains(EventKind::Blur));
    // The host's own handling is what the dispatch reports.
    c.component_event(pad, EventKind::Focus, &EventPayload::None);
    c.component_event(pad, EventKind::Blur, &EventPayload::None);
    assert!(c.component_event(pad, EventKind::Press, &EventPayload::None));
    let shown = texts(&c.commit().unwrap());
    assert!(shown.contains(&"focus 1 blur 1".into()), "{shown:?}");
    assert!(shown.contains(&"pad 1".into()), "{shown:?}");
}

/// Logs the focus coming into its area and leaving it, and dims the
/// area while the focus is in it: two focusable views and a popup
/// inside, one outside.
#[component]
fn FocusArea() -> impl IntoElement {
    let log = signal(Vec::<&'static str>::new());
    let area = element_ref();
    area.on_focus_in(move || log.update(|l| l.push("in")));
    area.on_focus_out(move || log.update(|l| l.push("out")));
    view()
        .child(text(move || format!("log {}", log.get().join(" "))))
        .child(
            view()
                .element_ref(&area)
                .focus_within(|s| s.opacity(0.5))
                .child(view().focusable(true).child(text("first")))
                .child(view().focusable(true).child(text("second")))
                .child(overlay().child(view().focusable(true).child(text("popup")))),
        )
        .child(view().focusable(true).child(text("away")))
}

/// GPUI's `on_focus_in` / `on_focus_out` of an element: the focus
/// coming in from outside and leaving to outside, not moving inside it
/// (into its popup too); `.focus_within(..)` styles it meanwhile.
#[test]
fn an_element_hears_the_focus_come_in_and_leave() {
    use crate::tailwind::state::FOCUSED;
    let mut c = core();
    c.mount_root(&Root::new::<FocusArea>(|| ()));
    let batch = c.commit().unwrap();
    let first = native_parent(&c, text_node(&batch, "first")).unwrap();
    let second = native_parent(&c, text_node(&batch, "second")).unwrap();
    let popup = native_parent(&c, text_node(&batch, "popup")).unwrap();
    let away = native_parent(&c, text_node(&batch, "away")).unwrap();
    let area = native_parent(&c, first).unwrap();
    c.set_states(first, FOCUSED);
    let batch = c.commit().unwrap();
    assert!(
        texts(&batch).contains(&"log in".into()),
        "{:?}",
        texts(&batch)
    );
    assert_eq!(view_style_of(&batch, area).unwrap().opacity, 0.5);
    c.set_states(second, FOCUSED);
    c.set_states(first, 0);
    c.set_states(popup, FOCUSED);
    c.set_states(second, 0);
    let batch = c.commit();
    assert!(batch.is_none_or(|b| texts(&b).is_empty()), "no news inside");
    c.set_states(away, FOCUSED);
    c.set_states(popup, 0);
    let batch = c.commit().unwrap();
    assert!(
        texts(&batch).contains(&"log in out".into()),
        "{:?}",
        texts(&batch)
    );
    assert_eq!(view_style_of(&batch, area).unwrap().opacity, 1.0);
    // Back in: the area's own state again.
    c.set_states(popup, FOCUSED);
    c.set_states(away, 0);
    let batch = c.commit().unwrap();
    assert!(
        texts(&batch).contains(&"log in out in".into()),
        "{:?}",
        texts(&batch)
    );
}

/// Logs the focus coming into and leaving one ref's element, which
/// shows (with a focusable view inside) while `shown`: a press on
/// "toggle" removes it, and the next brings a new one with the ref.
#[component]
fn FocusRemount() -> impl IntoElement {
    let log = signal(Vec::<&'static str>::new());
    let shown = signal(true);
    let area = element_ref();
    area.on_focus_in(move || log.update(|l| l.push("in")));
    area.on_focus_out(move || log.update(|l| l.push("out")));
    view()
        .child(text(move || format!("log {}", log.get().join(" "))))
        .child(when(shown, move || {
            view()
                .element_ref(&area)
                .child(view().focusable(true).child(text("field")))
        }))
        .child(
            view()
                .on_press(move || shown.update(|s| *s = !*s))
                .child(text("toggle")),
        )
}

/// An element removed with the focus inside it is left (the focus goes
/// to none), and the ref's next element hears the focus come in again.
#[test]
fn an_element_removed_with_the_focus_in_it_is_left() {
    use crate::tailwind::state::FOCUSED;
    let mut c = core();
    c.mount_root(&Root::new::<FocusRemount>(|| ()));
    let batch = c.commit().unwrap();
    let field = native_parent(&c, text_node(&batch, "field")).unwrap();
    let toggle = native_parent(&c, text_node(&batch, "toggle")).unwrap();
    c.set_states(field, FOCUSED);
    let shown = texts(&c.commit().unwrap());
    assert!(shown.contains(&"log in".into()), "{shown:?}");
    // Removed while the focus is in it.
    assert!(c.component_event(toggle, EventKind::Press, &EventPayload::None));
    let shown = texts(&c.commit().unwrap());
    assert!(c.key(field).is_err(), "released");
    assert!(shown.contains(&"log in out".into()), "{shown:?}");
    // A new element with the same ref; the focus comes into it.
    assert!(c.component_event(toggle, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let field = native_parent(&c, text_node(&batch, "field")).unwrap();
    c.set_states(field, FOCUSED);
    let shown = texts(&c.commit().unwrap());
    assert!(shown.contains(&"log in out in".into()), "{shown:?}");
    // And out to none (a blur lets go at the frame).
    c.set_states(field, 0);
    assert!(c.commit().is_none());
    c.run_frame(crate::time::now());
    let shown = texts(&c.commit().unwrap());
    assert!(shown.contains(&"log in out in out".into()), "{shown:?}");
}

#[derive(Clone, PartialEq, Props)]
struct AnchoredCornerProps {
    corner: crate::element::Prop<Option<Slot>>,
    #[prop(default)]
    open: crate::element::Prop<bool>,
}

/// Gives its corner a ref and, while `open`, shows a 40 × 20 overlay
/// 4 points below what the corner draws, from its start (a popover's).
#[component]
fn AnchoredCorner(props: AnchoredCornerProps) -> impl IntoElement {
    let anchor = element_ref();
    view()
        .child(props.corner.place(move |c| c.element_ref(&anchor)))
        .child(when(
            move || props.open.get(),
            move || {
                overlay()
                    .anchor_content(&anchor)
                    .placement(Placement::Bottom)
                    .align(Align::Start)
                    .offset(px(4.0))
                    .w(px(40.0))
                    .h(px(20.0))
                    .child(text("pop"))
            },
        ))
}

/// Fills an anchored corner, 100 points down, with an 80 × 30 view
/// around a 50 × 10 box; a press on the root opens its overlay.
#[component]
fn AnchoredTop() -> impl IntoElement {
    let open = signal(false);
    view().pt(px(100.0)).on_press(move || open.set(true)).child(
        anchored_corner().open(open).corner(
            view()
                .w(px(80.0))
                .h(px(30.0))
                .child(view().w(px(50.0)).h(px(10.0)).child(text("box"))),
        ),
    )
}

/// The ref a component gives a slot a Rust view fills is the filled
/// element's, not its child's, and an overlay placed against what the
/// slot draws goes by the element's own box (its size, not its
/// content's), as it did while the ref was on the node around it.
#[test]
fn a_fills_element_takes_the_slots_ref_with_its_own_box() {
    let mut c = core();
    c.mount_root(&Root::new::<AnchoredTop>(|| ()));
    let batch = c.commit().unwrap();
    let top = root_host(&batch);
    let inner = native_parent(&c, text_node(&batch, "box")).expect("placed");
    let element = native_parent(&c, inner).expect("placed");
    let holder = native_parent(&c, element).expect("in the node around the fill");
    assert_eq!(
        c.components.adopted.get(&element),
        Some(&holder),
        "the element takes the slot's props"
    );
    assert!(c.component_event(top, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let pop = native_parent(&c, text_node(&batch, "pop")).expect("shown");
    // Below the element (0, 100, 80 × 30), not its 10-point box; 8
    // points off the window's edge (the snap margin).
    assert_eq!(frame_of(&batch, pop), Some(rect(8.0, 134.0, 40.0, 20.0)));
}

/// Rows of a list, each with a filled corner, a holder of a text and a
/// plaque.
#[component]
fn FilledRows() -> impl IntoElement {
    view().flex_1().child(
        list(200, move |at| {
            let i = at.index();
            view()
                .h(px(40.0))
                .child(
                    Corner::element(CornerProps::default()).fill("corner", text(format!("r{i}"))),
                )
                .child(
                    Holder::element(HolderProps {
                        children: Children::default(),
                    })
                    .child(text(format!("h{i}"))),
                )
                .child(Plaque::element(PlaqueProps {}))
        })
        .estimated_item_size(px(40.0))
        .flex_1(),
    )
}

#[test]
fn list_rows_with_filled_slots_follow_their_rows() {
    let mut c = core();
    c.mount_root(&Root::new::<FilledRows>(|| ()));
    let batch = c.commit().unwrap();
    let list = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Create {
                id,
                kind: ViewKind::Scroll,
            } => Some(*id),
            _ => None,
        })
        .expect("a list");
    let mut shown: std::collections::HashMap<String, NodeId> = Default::default();
    let record = |b: &MountBatch, shown: &mut std::collections::HashMap<String, NodeId>| {
        for i in &b.items {
            if let MountItem::Text { id, text, .. } = i {
                shown.retain(|_, v| v != id);
                shown.insert(text.text.clone(), *id);
            }
        }
    };
    record(&batch, &mut shown);
    let mut sizes = Vec::new();
    for step in 1..=12u32 {
        let y = (step as f32 * 900.0) % 7000.0;
        c.set_scroll_offset(list, point(px(0.0), px(y)), u32::MAX);
        for _ in 0..3 {
            if let Some(b) = c.commit() {
                record(&b, &mut shown);
            }
        }
        sizes.push((c.nodes.len(), c.components.instances.len()));
        // Every r<i> shown is in the corner of the row showing h<i>.
        for (t, &id) in &shown {
            let Some(n) = t.strip_prefix('r') else {
                continue;
            };
            if c.key(id).is_err() {
                continue;
            }
            let Some(corner) = native_parent(&c, id) else {
                continue;
            };
            let row = native_parent(&c, corner).expect("a corner in a row");
            if let Some(&h) = shown.get(&format!("h{n}"))
                && c.key(h).is_ok()
            {
                let holder = native_parent(&c, h).unwrap();
                assert_eq!(native_parent(&c, holder), Some(row), "{step}: {t} and h{n}");
            }
        }
    }
    assert!(
        sizes
            .windows(2)
            .skip(2)
            .all(|w| w[0].0.abs_diff(w[1].0) < 40),
        "{sizes:?}"
    );
    assert_eq!(sizes[3].1, sizes[sizes.len() - 1].1, "{sizes:?}");
}

/// A chat of 50 messages of 60 pt, estimated at 170 pt.
#[component]
fn Chat() -> impl IntoElement {
    messages(60.0)
}

/// The same chat, its newest message longer than the screen.
#[component]
fn LongChat() -> impl IntoElement {
    messages(900.0)
}

fn messages(newest: f32) -> impl IntoElement {
    view().flex_1().child(
        list(50, move |at| {
            let i = at.index();
            text(format!("m{i}")).h(px(if i == 49 { newest } else { 60.0 }))
        })
        .estimated_item_size(px(170.0))
        .initial_scroll_at_end()
        .flex_1(),
    )
}

/// Mounts `root`'s chat and follows its list as a platform would, the
/// offset clamped to the content: the texts of the first batch, and
/// where the list ends against where its content ends.
fn open_chat(root: &Root) -> (Vec<String>, f32, f32) {
    let mut c = core();
    c.mount_root(root);
    let first = c.commit().unwrap();
    let list = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Create {
                id,
                kind: ViewKind::Scroll,
            } => Some(*id),
            _ => None,
        })
        .expect("a list");
    let texts = first
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.text.clone()),
            _ => None,
        })
        .collect();
    let (mut at, mut content) = (0.0_f32, 0.0_f32);
    let mut apply = |b: &MountBatch| {
        for item in &b.items {
            let max = (content - 480.0).max(0.0);
            match item {
                MountItem::ScrollContent { id, size } if *id == list => {
                    content = size.height.0;
                    at = at.min((content - 480.0).max(0.0));
                }
                MountItem::Command {
                    id,
                    command: Command::ScrollTo { y, .. },
                } if *id == list => at = y.0.clamp(0.0, max),
                MountItem::ScrollBy { id, dy, .. } if *id == list => {
                    at = (at + dy.0).clamp(0.0, max);
                }
                _ => {}
            }
        }
    };
    apply(&first);
    while let Some(batch) = c.commit() {
        apply(&batch);
    }
    (texts, at, content - 480.0)
}

#[test]
fn a_list_opens_at_its_end_and_stays_there_as_rows_measure() {
    // Rows shorter than estimated shrink the content under the jump;
    // a newest row longer than the screen opens at its end, not its top.
    for root in [Root::new::<Chat>(|| ()), Root::new::<LongChat>(|| ())] {
        let (texts, at, end) = open_chat(&root);
        // The first frame shows the newest message, not the first ones.
        assert!(texts.contains(&"m49".to_string()), "{texts:?}");
        assert!(!texts.contains(&"m0".to_string()), "{texts:?}");
        assert_eq!(at, end);
        assert_ne!(end, 50.0 * 170.0 - 480.0, "rows were measured");
    }
}

/// A text as its root.
#[derive(Default)]
struct Lit;

#[derive(Clone, PartialEq, Props)]
struct LitProps {}

impl Component for Lit {
    type Props = LitProps;
    type Event = NoEvent;

    fn view(_: LitProps, _: Scope<NoEvent>) -> impl IntoElement {
        text("lit").p_1()
    }
}

/// Gives a lit text an animated opacity, an inline style and insets a
/// press changes; and a plaque (rooted in a counter) an inline style.
#[derive(Default)]
struct Lighting;

#[derive(Clone, PartialEq, Props)]
struct LightingProps {}

impl Component for Lighting {
    type Props = LightingProps;
    type Event = NoEvent;

    fn view(_: LightingProps, _: Scope<NoEvent>) -> impl IntoElement {
        let v = animated_value(0.5);
        let wide = signal(false);
        let red = crate::element::Style::default().with(
            crate::StyleKey::BackgroundColor,
            crate::PropertyValue::Color(Some(crate::Color::rgba(255, 0, 0, 255))),
        );
        view()
            .on_press(move || wide.update(|w| *w = !*w))
            .child(
                Lit::element(LitProps {})
                    .bind_opacity(&v)
                    .inline_style(red.clone())
                    .inset_padding(move || EdgeInsets::all(px(if wide.get() { 8.0 } else { 4.0 }))),
            )
            .child(Plaque::element(PlaqueProps {}).inline_style(red))
    }
}

#[test]
fn what_a_view_gives_a_component_element_goes_on_its_root() {
    let mut c = core();
    c.mount_root(&Root::new::<Lighting>(|| LightingProps {}));
    let batch = c.commit().unwrap();
    let root = root_host(&batch);
    let lit = text_node(&batch, "lit");
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::AnimationBindings { id, .. } if *id == lit)),
        "the opacity is bound on the text: {:?}",
        batch.items
    );
    let red = crate::Color::rgba(0xff, 0, 0, 0xff);
    assert_eq!(
        view_style_of(&batch, lit).map(|s| s.background_color),
        Some(red)
    );
    let insets = |c: &Core<FakeEngine>, id| {
        let key = c.key(id).unwrap();
        c.nodes[key as usize]
            .rare()
            .insets
            .as_deref()
            .copied()
            .unwrap_or_default()[0]
    };
    assert_eq!(insets(&c, lit), EdgeInsets::all(px(4.0)));
    // On a rooted component's host too, over the counter's own style.
    let plaque = native_children(&c, root)[1];
    assert_eq!(
        view_style_of(&batch, plaque).map(|s| s.background_color),
        Some(red)
    );
    // A bound inset follows.
    assert!(c.component_event(root, EventKind::Press, &EventPayload::None));
    c.commit();
    assert_eq!(insets(&c, lit), EdgeInsets::all(px(8.0)));
}

/// A count its API reads.
#[derive(Default)]
struct Dial;

#[derive(Clone, Copy)]
struct DialApi {
    at: crate::element::Signal<i32>,
}

#[crate::element::methods]
impl DialApi {
    /// Where it is.
    pub(crate) fn at(&self) -> i32 {
        self.at.get_untracked()
    }
}

impl Component for Dial {
    type Props = ();
    type Event = NoEvent;
    const METHODS: crate::element::Methods = crate::element::Methods::of::<DialApi>();

    fn view(_: (), cx: Scope<NoEvent>) -> impl IntoElement {
        let at = signal(7);
        cx.methods(DialApi { at });
        text(move || format!("at {}", at.get()))
    }
}

thread_local! {
    static DIAL: Cell<Option<crate::element::ComponentRef<Dial>>> = const { Cell::new(None) };
}

#[derive(Clone, PartialEq, Props)]
struct DialPanelProps {
    rooted: bool,
}

/// A dial with a ref, as its view's root or inside a view.
#[component]
fn DialPanel(props: DialPanelProps) -> impl IntoElement {
    let handle = component_ref::<Dial>();
    DIAL.with(|d| d.set(Some(handle)));
    let el = Dial::element(()).component_ref(&handle);
    if props.rooted {
        el.into_element()
    } else {
        view().child(el).into_element()
    }
}

#[test]
fn the_api_of_a_component_rooted_in_another_is_its_refs() {
    for rooted in [false, true] {
        let mut c = core();
        c.mount_root(&Root::new::<DialPanel>(move || DialPanelProps { rooted }));
        let _ = c.commit().unwrap();
        let dial = DIAL.with(Cell::get).unwrap();
        let _entered = c.components.runtime.enter();
        let at = dial.api::<DialApi>().map(|api| api.at());
        assert_eq!(at, Some(7), "rooted: {rooted}");
    }
}

thread_local! {
    static DIAL_ELEMENT: Cell<Option<crate::element::ElementRef>> = const { Cell::new(None) };
}

#[derive(Clone, PartialEq, Props)]
struct DialRefsProps {
    element_first: bool,
}

/// A dial carrying an element ref and its component ref, in either order.
#[component]
fn DialRefs(props: DialRefsProps) -> impl IntoElement {
    let handle = component_ref::<Dial>();
    let element = element_ref();
    DIAL.with(|d| d.set(Some(handle)));
    DIAL_ELEMENT.with(|d| d.set(Some(element)));
    let dial = Dial::element(());
    if props.element_first {
        dial.element_ref(&element).component_ref(&handle)
    } else {
        dial.component_ref(&handle).element_ref(&element)
    }
}

/// A component's element carries an element ref (to measure it, to watch
/// its focus) and its component ref (its methods) at once: neither
/// replaces the other, as a ref in TS gives both.
#[test]
fn an_element_ref_and_a_component_ref_both_name_the_component() {
    for element_first in [false, true] {
        let mut c = core();
        c.mount_root(&Root::new::<DialRefs>(move || DialRefsProps {
            element_first,
        }));
        let _ = c.commit().unwrap();
        let dial = DIAL.with(Cell::get).unwrap();
        let element = DIAL_ELEMENT.with(Cell::get).unwrap();
        let _entered = c.components.runtime.enter();
        let at = dial.api::<DialApi>().map(|api| api.at());
        assert_eq!(at, Some(7), "element_first: {element_first}");
        assert!(element.node().is_some(), "element_first: {element_first}");
        assert_eq!(
            element.node(),
            dial.node(),
            "element_first: {element_first}"
        );
    }
}

/// A view passing content to nested components: a pocket's lazy
/// children and a region in a holder's; a press opens and closes.
#[derive(Default)]
struct Wardrobe;

#[derive(Clone, PartialEq, Props)]
struct WardrobeProps {}

impl Component for Wardrobe {
    type Props = WardrobeProps;
    type Event = NoEvent;

    fn view(_: WardrobeProps, _: Scope<NoEvent>) -> impl IntoElement {
        let open = signal(false);
        view()
            .on_press(move |_: &()| open.update(|o| *o = !*o))
            .child(
                Pocket::element(PocketProps {
                    open: open.into(),
                    children: Children::default(),
                })
                .child(Fresh::element(FreshProps {})),
            )
            .child(
                Holder::element(HolderProps {
                    children: Children::default(),
                })
                .child(text("before"))
                .child(when(open, || text("open")))
                .child(text("after")),
            )
    }
}

#[test]
fn a_view_passes_lazy_children_and_regions_to_nested_components() {
    let mut c = core();
    c.mount_root(&Root::new::<Wardrobe>(|| WardrobeProps {}));
    let batch = c.commit().unwrap();
    let mut shown = texts(&batch);
    shown.sort();
    assert_eq!(shown, ["after", "before"]);
    assert_eq!(FRESH.with(Cell::get), 0, "closed: not made");
    let host = root_host(&batch);
    // Opened: the content is made, the region's text placed between.
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let mut shown = texts(&batch);
    shown.sort();
    assert_eq!(shown, ["fresh 1", "open"]);
    // The region's text is the holder's middle child.
    let holder = c
        .components
        .instances
        .values()
        .find(|i| i.js_children.len() == 3)
        .expect("the holder has three children");
    assert_eq!(holder.js_children[1], text_node(&batch, "open"));
    // Closed, then opened again: made afresh.
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    c.commit();
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let mut shown = texts(&c.commit().unwrap());
    shown.sort();
    assert_eq!(shown, ["fresh 2", "open"]);
    let events = js_events(&mut c);
    assert!(events.is_empty(), "nothing for JS: {events:?}");
}

/// A text as its root: a count, bumped by a press.
#[derive(Default)]
struct Tally;

#[derive(Clone, PartialEq, Props)]
struct TallyProps {}

impl Component for Tally {
    type Props = TallyProps;
    type Event = NoEvent;

    fn view(_: TallyProps, _: Scope<NoEvent>) -> impl IntoElement {
        let n = signal(0);
        text(move || format!("tally {}", n.get())).on_press(move |_: &()| n.update(|n| *n += 1))
    }
}

/// A scroll view as its root.
#[derive(Default)]
struct Scroller;

#[derive(Clone, PartialEq, Props)]
struct ScrollerProps {}

impl Component for Scroller {
    type Props = ScrollerProps;
    type Event = NoEvent;

    fn view(_: ScrollerProps, _: Scope<NoEvent>) -> impl IntoElement {
        scroll().child(text("inside"))
    }
}

#[test]
fn a_views_root_can_be_any_element() {
    let mut c = core();
    c.mount_root(&Root::new::<Tally>(|| TallyProps {}));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    assert!(
        batch.items.iter().any(|i| matches!(
            i,
            MountItem::Create { id, kind: crate::ViewKind::Text } if *id == host
        )),
        "the host is the text: {:?}",
        batch.items
    );
    assert_eq!(
        batch
            .items
            .iter()
            .filter(|i| matches!(i, MountItem::Create { id, .. } if *id == host))
            .count(),
        1,
        "made once"
    );
    assert_eq!(texts(&batch), ["tally 0"]);
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["tally 1"]);

    let mut c = core();
    c.mount_root(&Root::new::<Scroller>(|| ScrollerProps {}));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    assert!(
        batch.items.iter().any(|i| matches!(
            i,
            MountItem::Create { id, kind: crate::ViewKind::Scroll } if *id == host
        )),
        "the host is the scroll view: {:?}",
        batch.items
    );
    assert_eq!(texts(&batch), ["inside"]);
}

/// Dims a nested component (its host) with a bound style; a press
/// flips it.
#[derive(Default)]
struct Dimmer;

#[derive(Clone, PartialEq, Props)]
struct DimmerProps {}

impl Component for Dimmer {
    type Props = DimmerProps;
    type Event = NoEvent;

    fn view(_: DimmerProps, _: Scope<NoEvent>) -> impl IntoElement {
        let dim = signal(false);
        view()
            .on_press(move |_: &()| dim.update(|d| *d = !*d))
            .child(
                Holder::element(HolderProps {
                    children: Children::default(),
                })
                .w(px(10.0))
                .opacity(move || if dim.get() { 0.5_f32 } else { 1.0 }),
            )
    }
}

#[test]
fn a_views_bound_styles_on_a_nested_component_are_a_binding() {
    let mut c = core();
    c.mount_root(&Root::new::<Dimmer>(|| DimmerProps {}));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let dimmed = batch.items.iter().find_map(|i| match i {
        MountItem::ViewStyle { id, style } if style.opacity == 0.5 => Some(*id),
        _ => None,
    });
    let nested = dimmed.expect("the nested host is dimmed");
    assert_ne!(nested, host);
    assert_eq!(creates(&batch), 0);
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, nested).map(|s| s.opacity), Some(1.0));
}

/// Fades its edges with a bound mask; presses turn, remove and restore it.
#[derive(Default)]
struct Faded;

#[derive(Clone, PartialEq, Props)]
struct FadedProps {}

impl Component for Faded {
    type Props = FadedProps;
    type Event = NoEvent;

    fn view(_: FadedProps, _: Scope<NoEvent>) -> impl IntoElement {
        let phase = signal(0);
        let angle = signal(deg(90.0));
        view()
            .on_press(move |_: &()| {
                phase.update(|n| *n = (*n + 1) % 3);
                angle.set(if phase.get() == 0 {
                    deg(90.0)
                } else {
                    deg(180.0)
                });
            })
            .w(px(10.0))
            .bg_linear(deg(180.0))
            .gradient_from(white())
            .gradient_to(black())
            .mask_linear(angle, move || {
                if phase.get() == 2 {
                    Vec::new()
                } else {
                    vec![
                        transparent_black().into(),
                        black().into(),
                        transparent_black().into(),
                    ]
                }
            })
            .style_when(move || phase.get() == 2, |s| s.mask_none())
    }
}

#[test]
fn a_bound_mask_is_mounted_removed_and_restored() {
    let mut c = core();
    c.mount_root(&Root::new::<Faded>(|| FadedProps {}));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    let masks = |batch: &MountBatch| {
        view_style_of(batch, host)
            .and_then(|s| s.effects)
            .map(|e| e.mask_images.clone())
    };
    let mounted = masks(&batch).expect("the mask is mounted");
    assert_eq!(mounted.len(), 1);
    assert_eq!(
        mounted[0].kind,
        crate::effects::GradientKind::Linear { angle: deg(90.0) }
    );
    assert_eq!(
        mounted[0].stops.iter().map(|s| s.color).collect::<Vec<_>>(),
        [Color::TRANSPARENT, Color::from(black()), Color::TRANSPARENT]
    );
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let turned = masks(&batch).unwrap();
    assert_eq!(
        turned[0].kind,
        crate::effects::GradientKind::Linear { angle: deg(180.0) }
    );
    assert_eq!(turned[0].stops, mounted[0].stops);
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert!(masks(&batch).is_none_or(|m| m.is_empty()));
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(masks(&batch), Some(mounted));
    let effects = view_style_of(&batch, host).unwrap().effects.unwrap();
    assert_eq!(effects.background_images.len(), 1);
}

/// Counts back presses while its view lives.
#[derive(Default)]
struct Catcher;

#[derive(Clone, PartialEq, Props)]
struct CatcherProps {}

impl Component for Catcher {
    type Props = CatcherProps;
    type Event = NoEvent;

    fn view(_: CatcherProps, _: Scope<NoEvent>) -> impl IntoElement {
        let caught = signal(0);
        on_back_press(move || {
            caught.update(|n| *n += 1);
            true
        });
        view().child(text(move || format!("caught {}", caught.get())))
    }
}

#[test]
fn a_views_back_press_listener_hears_the_back_button() {
    let mut c = core();
    c.mount_root(&Root::new::<Catcher>(|| CatcherProps {}));
    assert_eq!(texts(&c.commit().unwrap()), ["caught 0"]);
    assert!(c.component_event(ROOT_ID, EventKind::BackPress, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["caught 1"]);
}

/// Shows the back gesture's last step while its view lives.
#[derive(Default)]
struct Follower;

#[derive(Clone, PartialEq, Props)]
struct FollowerProps {}

impl Component for Follower {
    type Props = FollowerProps;
    type Event = NoEvent;

    fn view(_: FollowerProps, _: Scope<NoEvent>) -> impl IntoElement {
        let step = signal(String::from("none"));
        on_back_progress(move |e: &BackProgressEvent| {
            let edge = match e.edge {
                Some(PanEdge::Left) => "left",
                Some(PanEdge::Right) => "right",
                _ => "-",
            };
            step.set(format!("{} {} {edge}", e.phase.name(), e.progress.0));
        });
        view().child(text(move || step.get()))
    }
}

fn back_step(phase: BackPhase, progress: f32, edge: Option<PanEdge>) -> EventPayload {
    BackProgressEvent::new(phase, Percentage(progress), edge).payload()
}

#[test]
fn a_views_back_progress_listener_follows_the_back_gesture() {
    let mut c = core();
    c.mount_root(&Root::new::<Follower>(|| FollowerProps {}));
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["none"]);
    // The root listens, so the platform hands the gesture to the app.
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Events { id: ROOT_ID, events } if events.contains(EventKind::BackProgress)
    )));
    for (phase, progress, shown) in [
        (BackPhase::Start, 0.0, "start 0 left"),
        (BackPhase::Move, 0.25, "move 0.25 left"),
        (BackPhase::Move, 0.5, "move 0.5 left"),
        (BackPhase::End, 0.5, "end 0.5 left"),
    ] {
        let step = back_step(phase, progress, Some(PanEdge::Left));
        // Without JS listening, the views took it.
        assert!(c.component_event(ROOT_ID, EventKind::BackProgress, &step));
        assert_eq!(texts(&c.commit().unwrap()), [shown]);
    }
    // A step outside a gesture (a move after its end) is dropped.
    let late = back_step(BackPhase::Move, 0.75, Some(PanEdge::Left));
    assert!(c.component_event(ROOT_ID, EventKind::BackProgress, &late));
    assert!(c.commit().is_none_or(|b| texts(&b).is_empty()));
    // A cancelled gesture from the right edge.
    for (phase, progress, shown) in [
        (BackPhase::Start, 0.0, "start 0 right"),
        (BackPhase::Cancel, 0.0, "cancel 0 right"),
    ] {
        let step = back_step(phase, progress, Some(PanEdge::Right));
        assert!(c.component_event(ROOT_ID, EventKind::BackProgress, &step));
        assert_eq!(texts(&c.commit().unwrap()), [shown]);
    }
}

#[test]
fn js_back_progress_listeners_hear_the_gesture_after_the_views() {
    let mut c = core();
    c.mount_root(&Root::new::<Follower>(|| FollowerProps {}));
    c.commit();
    c.apply(Op::Listen {
        id: ROOT_ID,
        event: EventKind::BackProgress,
        enabled: true,
    })
    .unwrap();
    let start = back_step(BackPhase::Start, 0.0, None);
    // The views heard it, then JS's listeners do.
    assert!(!c.component_event(ROOT_ID, EventKind::BackProgress, &start));
    assert_eq!(texts(&c.commit().unwrap()), ["start 0 -"]);
}

thread_local! {
    /// What the quitter's listener did.
    static QUIT_LOG: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Ready on its second poll: work that waits for something.
#[derive(Default)]
struct YieldOnce(bool);

impl std::future::Future for YieldOnce {
    type Output = ();

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        if std::mem::replace(&mut self.0, true) {
            std::task::Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    }
}

/// Saves as the app quits.
#[derive(Default)]
struct Quitter;

#[derive(Clone, PartialEq, Props)]
struct QuitterProps {}

impl Component for Quitter {
    type Props = QuitterProps;
    type Event = NoEvent;

    fn view(_: QuitterProps, _: Scope<NoEvent>) -> impl IntoElement {
        crate::element::desktop::on_app_quit(|| {
            QUIT_LOG.with(|log| log.borrow_mut().push("started"));
            async {
                YieldOnce::default().await;
                QUIT_LOG.with(|log| log.borrow_mut().push("saved"));
            }
        });
        view()
    }
}

#[test]
fn quit_listeners_run_their_work_as_the_app_quits() {
    let mut c = core();
    assert!(!c.has_quit_listeners());
    c.mount_root(&Root::new::<Quitter>(|| QuitterProps {}));
    c.commit();
    assert!(c.has_quit_listeners());
    assert!(QUIT_LOG.with(|log| log.borrow().is_empty()));
    assert!(c.start_quit());
    assert_eq!(QUIT_LOG.with(|log| log.borrow().clone()), ["started"]);
    c.run_component_tasks();
    assert_eq!(
        QUIT_LOG.with(|log| log.borrow().clone()),
        ["started", "saved"]
    );
    assert!(!c.quit_pending());
}

/// Its view panics as it is made.
#[derive(Default)]
struct Broken;

#[derive(Clone, PartialEq, Props)]
struct BrokenProps {}

impl Component for Broken {
    type Props = BrokenProps;
    type Event = NoEvent;

    fn view(_: BrokenProps, _: Scope<NoEvent>) -> impl IntoElement {
        panic!("no view");
        #[allow(unreachable_code)]
        view()
    }
}

/// A counter whose text panics past 1, and a broken component, each
/// under an error boundary.
#[derive(Default)]
struct Guarded;

#[derive(Clone, PartialEq, Props)]
struct GuardedProps {}

impl Component for Guarded {
    type Props = GuardedProps;
    type Event = NoEvent;

    fn view(_: GuardedProps, _: Scope<NoEvent>) -> impl IntoElement {
        let n = signal(0);
        view()
            .on_press(move |_: &()| n.update(|n| *n += 1))
            .child(catch_error(
                move || {
                    text(move || {
                        assert!(n.get() < 2, "too many");
                        format!("n {}", n.get())
                    })
                },
                |e, _| text(format!("failed: {}", e.message)),
            ))
            .child(catch_error(
                || Broken::element(BrokenProps {}),
                |e, _| text(format!("{} failed", e.component)),
            ))
    }
}

#[test]
fn error_boundaries_show_their_fallback() {
    let mut c = core();
    c.mount_root(&Root::new::<Guarded>(|| GuardedProps {}));
    let batch = c.commit().unwrap();
    let shown = texts(&batch);
    assert!(shown.contains(&"n 0".to_owned()), "{shown:?}");
    assert!(
        shown.iter().any(|t| t.ends_with("Broken failed")),
        "{shown:?}"
    );
    let host = root_host(&batch);
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["n 1"]);
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["failed: too many"]);
}

/// A large component with one value changing often: 300 rows of
/// static content and a counter.
#[component]
fn Ticker() -> impl IntoElement {
    let tick = signal(0_u32);
    view()
        .on_press(move |_: &()| tick.update(|t| *t += 1))
        .child(text(move || format!("tick {}", tick.get())))
        .children((0..300).map(|i| {
            view()
                .flex_row()
                .p_2()
                .gap_2()
                .child(view().size(px(20.0)).bg(rgb(0x3366ff)))
                .child(text(format!("row {i}")).text_sm())
        }))
}

/// `cargo test --release -p nsh-core bench_view_tick -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_view_tick() {
    let mut c = core();
    c.mount_root(&Root::new::<Ticker>(|| ()));
    let host = root_host(&c.commit().unwrap());
    let n = 2000;
    let (mut event, mut commit) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
    let mut items = 0;
    for _ in 0..n {
        let start = std::time::Instant::now();
        c.component_event(host, EventKind::Press, &EventPayload::None);
        let mid = std::time::Instant::now();
        items += c.commit().map_or(0, |b| b.items.len());
        event += mid - start;
        commit += mid.elapsed();
    }
    eprintln!(
        "view tick: {:?} per event, {:?} per commit, {} mount items",
        event / n,
        commit / n,
        items / n as usize
    );
}

/// How many rows [`Board`] shows, and how many of its values change
/// on each tick (the first cell of as many rows).
const BOARD_ROWS: usize = 80;
const BOARD_TICKING: usize = 40;

#[derive(Clone, Copy, PartialEq, Props)]
struct BoardProps {
    /// Its cells have a size of their own: what their text says moves
    /// nothing around them.
    fixed: bool,
    /// Each tick changes how wide the changing values are (a sign comes
    /// and goes); otherwise they keep their width, but for the rare
    /// digit a price gains (the tests' text engine gives every
    /// character one width, as tabular figures have).
    widening: bool,
}

/// A page of high-frequency updates, a quote board: 80 rows of a
/// mark and five cells (about a thousand nodes), the first cells of 40
/// rows changing together on each press.
#[component]
fn Board(props: BoardProps) -> impl IntoElement {
    let (fixed, widening) = (props.fixed, props.widening);
    let ticks: Vec<Signal<u32>> = (0..BOARD_TICKING).map(|_| signal(0)).collect();
    let pressed = ticks.clone();
    let cell = move |content: Text| {
        let cell = view().p_1().child(content);
        if fixed {
            cell.w(px(56.0)).h(px(24.0))
        } else {
            cell
        }
    };
    view()
        .on_press(move |_: &()| {
            batch(|| {
                for tick in &pressed {
                    tick.update(|t| *t += 7);
                }
            })
        })
        .children((0..BOARD_ROWS).map(|row| {
            let first = match ticks.get(row) {
                Some(&tick) => text(move || {
                    let t = tick.get();
                    let sign = if widening && t % 2 == 1 { "+" } else { "" };
                    format!("{sign}{}.{:02}", 9 + t / 3, t % 100)
                }),
                None => text(format!("{row}.00")),
            };
            view()
                .flex_row()
                .items_center()
                .p_1()
                .gap_2()
                .child(view().size(px(12.0)).bg(rgb(0x22aa66)))
                .child(cell(first))
                .children((1..5).map(move |col| cell(text(format!("r{row} c{col}")))))
        }))
}

/// `cargo test --release -p nsh-core bench_high_frequency -- --ignored --nocapture`
///
/// The cost of a commit when many values of a large page change at
/// once and often: [`Board`] with fixed cells, and with cells that
/// take their text's size, the values keeping their widths or not.
#[test]
#[ignore]
fn bench_high_frequency() {
    for (fixed, widening, label) in [
        (true, false, "fixed cells"),
        (false, false, "content-sized cells, same widths"),
        (false, true, "content-sized cells, new widths"),
    ] {
        let mut c = core();
        c.mount_root(&Root::new::<Board>(move || BoardProps { fixed, widening }));
        let first = c.commit().unwrap();
        let nodes = first
            .items
            .iter()
            .filter(|i| matches!(i, MountItem::Create { .. }))
            .count();
        let host = root_host(&first);
        let n = 2000;
        let (mut event, mut commit) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
        let mut items = 0;
        for _ in 0..n {
            let start = std::time::Instant::now();
            c.component_event(host, EventKind::Press, &EventPayload::None);
            let mid = std::time::Instant::now();
            items += c.commit().map_or(0, |b| b.items.len());
            event += mid - start;
            commit += mid.elapsed();
        }
        eprintln!(
            "high frequency ({label}, {nodes} views, {BOARD_TICKING} values a tick): \
                 {:?} per event, {:?} per commit, {} mount items",
            event / n,
            commit / n,
            items / n as usize
        );
    }
}

#[derive(Clone, Copy, PartialEq, Props)]
struct ShownProps {
    value: crate::element::Prop<SharedString>,
}

/// Shows its prop.
#[component]
fn Shown(props: ShownProps) -> impl IntoElement {
    text(props.value)
}

/// Passes `Shown` a binding, then, from the second press, a value: its
/// region makes the element again, a new `Shown`.
#[component]
fn Passer() -> impl IntoElement {
    let n = signal(0);
    let fixed = signal(false);
    view()
        .on_press(move |_: &()| {
            if n.get_untracked() == 1 {
                fixed.set(true);
            }
            n.update(|n| *n += 1);
        })
        .child(dynamic(move || {
            let value: crate::element::Prop<SharedString> = if fixed.get() {
                "fixed".into()
            } else {
                crate::element::Prop::bind(move || format!("n {}", n.get()).into())
            };
            shown().value(value)
        }))
}

#[test]
fn a_prop_follows_a_binding_and_a_region_made_again_makes_a_new_component() {
    let mut c = core();
    c.mount_root(&Root::new::<Passer>(|| ()));
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["n 0"]);
    let host = root_host(&batch);
    let press = |c: &mut Core<FakeEngine>| {
        assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
        c.commit().map(|b| texts(&b)).unwrap_or_default()
    };
    assert_eq!(press(&mut c), ["n 1"]);
    assert_eq!(press(&mut c), ["fixed"]);
    // The old `Shown` went with its binding.
    assert!(press(&mut c).is_empty());
}

thread_local! {
    static REBUILT_PROP_OWNER: Cell<Option<Owner>> = const { Cell::new(None) };
}

#[component]
fn RebuiltLabel(props: ShownProps) -> impl IntoElement {
    REBUILT_PROP_OWNER.with(|owner| owner.set(Some(Owner::current())));
    text(props.value)
}

#[component]
fn RebuiltProp() -> impl IntoElement {
    let n = signal(0);
    view()
        .on_press(move |_: &()| n.update(|n| *n += 1))
        .child(dynamic(move || {
            let value = n.get();
            rebuilt_label().value(move || format!("{value}: {}", n.get()))
        }))
}

#[test]
fn rebuilding_a_region_retires_its_components_property_bindings() {
    let mut c = core();
    c.mount_root(&Root::new::<RebuiltProp>(|| ()));
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["0: 0"]);
    let host = root_host(&batch);
    for n in 1..=3 {
        let previous = REBUILT_PROP_OWNER.with(Cell::get).unwrap();
        assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
        {
            let _entered = c.components.runtime.enter();
            assert!(
                !previous.is_live(),
                "the old component must retire before the core commits its replacement"
            );
        }
        assert!(c.components.runtime.take_failures().is_empty());
        let batch = c.commit().expect("the rebuilt component renders");
        assert_eq!(texts(&batch), [format!("{n}: {n}")]);
    }
}

/// Counts Mod+K while a branch is shown; a press hides the branch.
#[component]
fn Shortcuts() -> impl IntoElement {
    let count = signal(0);
    let shown = signal(true);
    view()
        .on_press(move |_: &()| shown.set(false))
        .child(text(move || format!("k {}", count.get())))
        .child(when(shown, move || {
            on_key("mod+k", move |_| count.update(|c| *c += 1));
            view()
        }))
}

#[test]
fn a_views_shortcuts_join_jss_and_run_in_the_core() {
    use crate::keymap::{KeyBinding, Keymap, Keystroke, When};
    let tables = |batch: &MountBatch| -> Vec<Vec<u32>> {
        batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Keymap(k) => Some(k.bindings().iter().map(|b| b.id).collect()),
                _ => None,
            })
            .collect()
    };
    let mut c = core();
    c.mount_root(&Root::new::<Shortcuts>(|| ()));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    let table = tables(&batch);
    let [ours] = table.last().expect("a table").as_slice() else {
        panic!("{table:?}");
    };
    let ours = *ours;
    assert!(ours >= crate::element::keys::FIRST_ID);
    // JS's table joins it: JS's first, then the views'.
    let js = KeyBinding::new(
        1,
        Keystroke::parse_with("mod+j", true).unwrap(),
        When::Auto,
        false,
    );
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::Keymap(std::sync::Arc::new(Keymap::new(vec![js]))),
        }],
    );
    assert_eq!(tables(&c.commit().unwrap()), [vec![1, ours]]);
    // The view's runs here; JS's goes to JS.
    let key = |id: u32| EventPayload::Value(crate::PayloadValue::Number(id as f64));
    assert!(c.component_event(ROOT_ID, EventKind::KeyCommand, &key(ours)));
    assert_eq!(texts(&c.commit().unwrap()), ["k 1"]);
    assert!(!c.component_event(ROOT_ID, EventKind::KeyCommand, &key(1)));
    // The binding goes with its owner.
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    assert_eq!(tables(&c.commit().unwrap()), [vec![1]]);
}

#[component]
fn DetachedShortcutOwner() -> impl IntoElement {
    on_key("escape", |_| {});
    on_key_with(
        "mod+k",
        KeyOptions {
            scope: KeyScope::App,
            ..Default::default()
        },
        |_| {},
    );
    view()
}

#[test]
fn detached_component_drops_its_shortcuts_before_release() {
    use crate::keymap::{KeyBinding, Keymap, Keystroke, When};
    let tables = |batch: &MountBatch| -> Vec<Vec<u32>> {
        batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Keymap(k) => Some(k.bindings().iter().map(|b| b.id).collect()),
                _ => None,
            })
            .collect()
    };
    let mut c = core();
    let mut reg = Registry::new();
    reg.register::<DetachedShortcutOwner>();
    c.set_components(reg);
    let js_esc = KeyBinding::new(
        7,
        Keystroke::parse_with("escape", true).unwrap(),
        When::Always,
        false,
    );
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: ROOT_ID,
                prop: Prop::Keymap(std::sync::Arc::new(Keymap::new(vec![js_esc]))),
            },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 10,
                before: None,
            },
            Op::Create {
                id: 11,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 11,
                prop: Prop::Component(std::any::type_name::<DetachedShortcutOwner>().into()),
            },
            Op::Insert {
                parent: 10,
                child: 11,
                before: None,
            },
        ],
    );
    let mounted = tables(&c.commit().unwrap());
    let last = mounted.last().expect("table with mounted component keys");
    assert_eq!(
        last.len(),
        3,
        "expected JS + window-scoped + app-scoped bindings: {last:?}"
    );
    assert_eq!(last[0], 7);
    assert!(last[1] >= crate::element::keys::FIRST_ID);
    assert!(last[2] >= crate::element::keys::FIRST_ID);

    // Detach the wrapper without Op::Release (as JS unmount before GC does):
    // both window-scoped and App-scoped Rust shortcuts must leave the active table.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: ROOT_ID,
            child: 10,
        }],
    );
    let detached = tables(&c.commit().unwrap());
    assert_eq!(detached.last().map(Vec::as_slice), Some(&[7][..]));

    // Re-inserting restores both component shortcuts.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: ROOT_ID,
            child: 10,
            before: None,
        }],
    );
    let reinserted = tables(&c.commit().unwrap());
    let last = reinserted.last().expect("table after reinsert");
    assert_eq!(last.len(), 3);
    assert_eq!(last[0], 7);
    assert!(last[1] >= crate::element::keys::FIRST_ID);
    assert!(last[2] >= crate::element::keys::FIRST_ID);
}

#[test]
fn jss_shortcuts_over_focused_come_after_the_views() {
    use crate::keymap::{KeyBinding, KeyMatch, Keymap, Keystroke, When};
    let mod_k = Keystroke::parse_with("mod+k", true).unwrap();
    let tables = |batch: &MountBatch| -> Vec<std::sync::Arc<Keymap>> {
        batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Keymap(k) => Some(k.clone()),
                _ => None,
            })
            .collect()
    };
    let mut c = core();
    c.mount_root(&Root::new::<Shortcuts>(|| ()));
    let batch = c.commit().unwrap();
    let ours = tables(&batch).last().expect("a table").bindings()[0].id;
    // JS binds the view's mod+k twice: plainly (1) and over the views (2).
    let plain = KeyBinding::new(1, mod_k, When::Auto, false);
    let over = KeyBinding::new(2, mod_k, When::Auto, false).over_focused(true);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::Keymap(std::sync::Arc::new(Keymap::new(vec![over, plain]))),
        }],
    );
    let batch = c.commit().unwrap();
    let table = tables(&batch).pop().expect("a table");
    let ids: Vec<u32> = table.bindings().iter().map(|b| b.id).collect();
    // The plain one before the view's, the one over them after.
    assert_eq!(ids, [1, ours, 2]);
    assert_eq!(table.find(mod_k, false, false), KeyMatch::Fire(2));
    // Without it, the view's wins as before.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::Keymap(std::sync::Arc::new(Keymap::new(vec![plain]))),
        }],
    );
    let table = tables(&c.commit().unwrap()).pop().expect("a table");
    assert_eq!(table.find(mod_k, false, false), KeyMatch::Fire(ours));
}

#[test]
fn keymap_changes_in_one_commit_mount_one_table() {
    use crate::keymap::{KeyBinding, Keymap, Keystroke, When};
    let bind = |id: u32, keys: &str| {
        KeyBinding::new(
            id,
            Keystroke::parse_with(keys, true).unwrap(),
            When::Auto,
            false,
        )
    };
    let set = |bindings: Vec<KeyBinding>| Op::SetProp {
        id: ROOT_ID,
        prop: Prop::Keymap(std::sync::Arc::new(Keymap::new(bindings))),
    };
    let mut c = core();
    apply(
        &mut c,
        vec![
            set(vec![bind(1, "mod+j")]),
            set(vec![bind(1, "mod+j"), bind(2, "mod+k")]),
            set(vec![bind(2, "mod+k")]),
        ],
    );
    let tables: Vec<Vec<u32>> = c
        .commit()
        .unwrap()
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Keymap(k) => Some(k.bindings().iter().map(|b| b.id).collect()),
            _ => None,
        })
        .collect();
    assert_eq!(tables, [vec![2]]);
}

#[test]
fn jss_shortcuts_bound_before_any_view_stay_beside_the_views() {
    use crate::keymap::{KeyBinding, Keymap, Keystroke, When};
    let tables = |batch: &MountBatch| -> Vec<Vec<u32>> {
        batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Keymap(k) => Some(k.bindings().iter().map(|b| b.id).collect()),
                _ => None,
            })
            .collect()
    };
    let listening = |c: &Core<FakeEngine>| {
        c.nodes[c.root as usize]
            .events
            .contains(EventKind::KeyCommand)
    };
    let mut c = core();
    let js = KeyBinding::new(
        1,
        Keystroke::parse_with("escape", true).unwrap(),
        When::Always,
        false,
    );
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: ROOT_ID,
                prop: Prop::Keymap(std::sync::Arc::new(Keymap::new(vec![js]))),
            },
            Op::Listen {
                id: ROOT_ID,
                event: EventKind::KeyCommand,
                enabled: true,
            },
        ],
    );
    assert_eq!(tables(&c.commit().unwrap()), [vec![1]]);
    c.mount_root(&Root::new::<Shortcuts>(|| ()));
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    let table = tables(&batch);
    let [js, ours] = table.last().expect("a table").as_slice() else {
        panic!("{table:?}");
    };
    assert_eq!(*js, 1);
    assert!(*ours >= crate::element::keys::FIRST_ID);
    assert!(listening(&c));
    // The view's binding goes; JS's stays, still listened to.
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    assert_eq!(tables(&c.commit().unwrap()), [vec![1]]);
    assert!(listening(&c));
}

/// Escape bound three times; the newest only passes it on.
#[component]
fn PassesOn() -> impl IntoElement {
    use crate::keymap::When;
    let ran = signal(String::new());
    let always = || KeyOptions {
        when: When::Always,
        ..Default::default()
    };
    on_key_with("escape", always(), move |_| ran.update(|r| r.push('a')));
    on_key("escape", move |_| ran.update(|r| r.push('b')));
    let own = Rc::new(std::cell::RefCell::new(
        None::<crate::element::KeyBindingHandle>,
    ));
    let handle = crate::element::on_key_with_handle("escape", always(), {
        let own = own.clone();
        move |_| {
            if let Some(handle) = own.borrow().as_ref() {
                handle.pass_on();
            }
        }
    });
    *own.borrow_mut() = Some(handle);
    view()
        .child(text(move || format!("ran {}", ran.get())))
        .child(input())
}

/// `key` bound only to pass it on, around an input in a dialog or not, in
/// a window of the app's own or the main one.
#[component]
fn PassesOnAround(props: PassesOnAroundProps) -> impl IntoElement {
    let PassesOnAroundProps { key, dialog, own } = props;
    let content = move || {
        let handle = Rc::new(std::cell::RefCell::new(
            None::<crate::element::KeyBindingHandle>,
        ));
        let always = KeyOptions {
            when: crate::keymap::When::Always,
            ..Default::default()
        };
        let bound = crate::element::on_key_with_handle(&key, always, {
            let handle = handle.clone();
            move |_| {
                if let Some(handle) = handle.borrow().as_ref() {
                    handle.pass_on();
                }
            }
        });
        *handle.borrow_mut() = Some(bound);
        if dialog {
            view().child(crate::element::modal().child(view().child(input())))
        } else {
            view().child(input())
        }
    };
    if own {
        view().child(crate::element::desktop::window().id("own").content(content))
    } else {
        content()
    }
}

#[derive(Clone, PartialEq, Props)]
struct PassesOnAroundProps {
    key: String,
    dialog: bool,
    own: bool,
}

#[test]
fn a_passed_on_escape_nothing_takes_goes_back_only_in_a_dialog() {
    for (key, dialog, focused, backs) in [
        ("escape", true, true, 1),
        ("escape", true, false, 1),
        ("escape", false, true, 0),
        ("shift+escape", true, true, 0),
        ("ctrl+s", true, true, 0),
    ] {
        for own in [false, true] {
            let mut c = core();
            c.set_environment(crate::element::Environment {
                os: crate::platform::Os::MacOs,
                ..Default::default()
            });
            c.mount_root(&Root::new::<PassesOnAround>(move || PassesOnAroundProps {
                key: key.into(),
                dialog,
                own,
            }));
            let (passing, input) = passing_binding_and_input(&c.commit().unwrap());
            let window = c.key_window(c.key(input).unwrap());
            assert_eq!(window != ROOT_ID, own);
            if focused {
                c.set_states(input, crate::tailwind::state::FOCUSED);
                c.commit();
            }
            assert!(fire_binding(&mut c, passing));
            let went: Vec<NodeId> = c
                .commit()
                .iter()
                .flat_map(|batch| &batch.items)
                .filter_map(|i| match i {
                    MountItem::Command {
                        id,
                        command: crate::Command::Back,
                    } => Some(*id),
                    _ => None,
                })
                .collect();
            assert_eq!(
                went,
                vec![window; backs],
                "{key}, dialog {dialog}, focused {focused}, own window {own}"
            );
        }
    }
}

/// GTK reports no focus when a window that kept its own is active again: the
/// last one reported may be in another window than the key.
#[test]
fn a_passed_on_escape_goes_back_in_the_window_of_its_binding() {
    for own in [true, false] {
        let mut c = core();
        c.set_environment(crate::element::Environment {
            os: crate::platform::Os::Linux,
            ..Default::default()
        });
        // The binding in one window, a dialog with an input in the other.
        c.mount_root(&Root::new::<PassesOnBeside>(move || PassesOnBesideProps {
            own,
        }));
        let batch = c.commit().unwrap();
        let (passing, _) = passing_binding_and_input(&batch);
        let (here, there): (Vec<NodeId>, Vec<NodeId>) = batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Create {
                    id,
                    kind: crate::ViewKind::Input,
                } => Some(*id),
                _ => None,
            })
            .partition(|&id| (c.key_window(c.key(id).unwrap()) != ROOT_ID) == own);
        let (here, there) = (here[0], there[0]);
        let window = c.key_window(c.key(here).unwrap());
        assert_eq!(window != ROOT_ID, own);
        // The focus last reported is in the other window.
        c.set_states(there, crate::tailwind::state::FOCUSED);
        c.commit();
        assert!(fire_binding(&mut c, passing));
        let went: Vec<NodeId> = c
            .commit()
            .iter()
            .flat_map(|batch| &batch.items)
            .filter_map(|i| match i {
                MountItem::Command {
                    id,
                    command: crate::Command::Back,
                } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(went, [window], "own window {own}");
    }
}

/// The app's Escape, bound to run while no input is edited, does with the last
/// reported focus in another window's input.
#[test]
fn a_passed_on_key_ignores_an_input_edited_in_another_window() {
    use crate::keymap::{KeyBinding, Keymap, Keystroke, When};
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        ..Default::default()
    });
    let escape = Keystroke::parse_with("escape", false).unwrap();
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::Keymap(std::sync::Arc::new(Keymap::new(vec![KeyBinding::new(
                1,
                escape,
                When::NotEditing,
                false,
            )]))),
        }],
    );
    c.mount_root(&Root::new::<PassesOnBeside>(|| PassesOnBesideProps {
        own: true,
    }));
    let batch = c.commit().unwrap();
    let (passing, _) = passing_binding_and_input(&batch);
    let mut inputs = batch.items.iter().filter_map(|i| match i {
        MountItem::Create {
            id,
            kind: crate::ViewKind::Input,
        } => Some(*id),
        _ => None,
    });
    let there = inputs
        .find(|&id| c.key_window(c.key(id).unwrap()) == ROOT_ID)
        .unwrap();
    c.set_states(there, crate::tailwind::state::FOCUSED);
    c.commit();
    assert!(fire_binding(&mut c, passing));
    c.commit();
    assert_eq!(key_commands(&mut c), [1.0]);
}

#[derive(Clone, PartialEq, Props)]
struct PassesOnBesideProps {
    own: bool,
}

#[component]
fn PassesOnBeside(props: PassesOnBesideProps) -> impl IntoElement {
    let own = props.own;
    let passes = PassesOnAroundProps {
        key: "escape".into(),
        dialog: true,
        own,
    };
    let other = || crate::element::modal().child(view().child(input()));
    let beside = if own {
        view().child(other())
    } else {
        view().child(
            crate::element::desktop::window()
                .id("beside")
                .content(move || view().child(other())),
        )
    };
    view().child(beside).child(PassesOnAround::element(passes))
}

/// The newest binding of the table, and the input.
fn passing_binding_and_input(batch: &MountBatch) -> (u32, NodeId) {
    let binding = batch.items.iter().rev().find_map(|i| match i {
        MountItem::Keymap(k) => k.bindings().last().map(|b| b.id),
        _ => None,
    });
    let input = batch.items.iter().find_map(|i| match i {
        MountItem::Create {
            id,
            kind: crate::ViewKind::Input,
        } => Some(*id),
        _ => None,
    });
    (binding.expect("a table"), input.expect("an input"))
}

fn key_commands(c: &mut Core<FakeEngine>) -> Vec<f64> {
    let mut events = Vec::new();
    c.take_events(&mut events);
    events
        .iter()
        .filter_map(|e| match e {
            crate::element::JsEvent::Event(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(crate::PayloadValue::Number(id)),
            ) => Some(*id),
            _ => None,
        })
        .collect()
}

#[test]
fn a_passed_on_key_runs_the_binding_below() {
    let mut c = core();
    c.mount_root(&Root::new::<PassesOn>(|| ()));
    let (passing, input) = passing_binding_and_input(&c.commit().unwrap());
    assert!(fire_binding(&mut c, passing));
    assert_eq!(texts(&c.commit().unwrap()), ["ran b"]);
    // A focused input skips the binding that is not `When::Always`.
    c.set_states(input, crate::tailwind::state::FOCUSED);
    c.commit();
    assert!(fire_binding(&mut c, passing));
    assert_eq!(texts(&c.commit().unwrap()), ["ran ba"]);
    assert!(key_commands(&mut c).is_empty());
}

#[component]
fn PassesOnOnly() -> impl IntoElement {
    let own = Rc::new(std::cell::RefCell::new(
        None::<crate::element::KeyBindingHandle>,
    ));
    let handle = crate::element::on_key_with_handle("escape", KeyOptions::default(), {
        let own = own.clone();
        move |_| {
            if let Some(handle) = own.borrow().as_ref() {
                handle.pass_on();
            }
        }
    });
    *own.borrow_mut() = Some(handle);
    view().child(input())
}

#[test]
fn a_passed_on_key_reaches_js_or_nothing() {
    for bound in [true, false] {
        let mut c = core();
        apply(&mut c, vec![app_escape(bound)]);
        c.mount_root(&Root::new::<PassesOnOnly>(|| ()));
        let (passing, _) = passing_binding_and_input(&c.commit().unwrap());
        assert!(fire_binding(&mut c, passing));
        c.commit();
        let expected: &[f64] = if bound { &[1.0] } else { &[] };
        assert_eq!(key_commands(&mut c), expected);
    }
}

/// A pressable box with the pointing hand.
#[component]
fn Pointing() -> impl IntoElement {
    view().size_10().cursor_pointer()
}

#[test]
fn a_typed_cursor_reaches_the_view() {
    let mut c = core();
    c.mount_root(&Root::new::<Pointing>(|| ()));
    let batch = c.commit().unwrap();
    assert!(
        batch.items.iter().any(|i| matches!(
            i,
            MountItem::ViewStyle { style, .. } if style.cursor == crate::Cursor::Pointer
        )),
        "{:#?}",
        batch.items
    );
}

/// A leaf in a region of its own.
#[component]
fn Leafy() -> impl IntoElement {
    view().child(dynamic(|| text("leaf")))
}

/// Shows a `Leafy` until pressed.
#[component]
fn Branch() -> impl IntoElement {
    let shown = signal(true);
    view()
        .on_press(move |_: &()| shown.set(false))
        .child(when(shown, leafy))
}

#[test]
fn a_released_view_releases_what_its_regions_made() {
    let mut c = core();
    c.mount_root(&Root::new::<Branch>(|| ()));
    let batch = c.commit().unwrap();
    let leaf = text_node(&batch, "leaf");
    let host = root_host(&batch);
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id } if *id == leaf)),
        "{:?}",
        batch.items
    );
}
/// A download's progress: a range for screen readers that follows the
/// app's value, and none while it is indeterminate.
#[derive(Default)]
struct Download;

#[derive(Clone, PartialEq, Props)]
struct DownloadProps {}

impl Component for Download {
    type Props = DownloadProps;
    type Event = NoEvent;

    fn view(_: DownloadProps, _: Scope<NoEvent>) -> impl IntoElement {
        let now = signal(Some(40.0_f32));
        view()
            .size_10()
            .accessible(true)
            .role(crate::AccessibilityRole::Progressbar)
            .accessibility_value(move || {
                Some(crate::AccessibilityValue {
                    min: Some(0.0),
                    max: Some(100.0),
                    now: now.get(),
                    text: None,
                    ..Default::default()
                })
            })
            .on_press(move || now.set(now.get().map_or(Some(0.0), |_| None)))
    }
}

/// Cells that show a code a text field tells screen readers already:
/// hidden from them until pressed.
#[derive(Default)]
struct Cells;

#[derive(Clone, PartialEq, Props)]
struct CellsProps {}

impl Component for Cells {
    type Props = CellsProps;
    type Event = NoEvent;

    fn view(_: CellsProps, _: Scope<NoEvent>) -> impl IntoElement {
        let hidden = signal(true);
        view()
            .size_10()
            .test_id("cells")
            .accessibility_elements_hidden(hidden)
            .on_press(move || hidden.set(false))
            .child(text("4"))
    }
}

/// A row whose custom action is named in the interface's language,
/// which a press switches.
#[derive(Default)]
struct Row;

#[derive(Clone, PartialEq, Props)]
struct RowProps {}

impl Component for Row {
    type Props = RowProps;
    type Event = NoEvent;

    fn view(_: RowProps, _: Scope<NoEvent>) -> impl IntoElement {
        let chinese = signal(false);
        view()
            .size_10()
            .test_id("row")
            .accessibility_actions(move || {
                vec![crate::AccessibilityActionDef {
                    name: "delete".into(),
                    label: Some(if chinese.get() { "删除" } else { "Delete" }.into()),
                }]
            })
            .on_press(move || chinese.set(!chinese.get()))
    }
}

#[test]
fn an_elements_accessibility_actions_follow_their_signals_in_place() {
    let mut c = core();
    c.mount_root(&Root::new::<Row>(|| RowProps {}));
    let batch = c.commit().unwrap();
    let actions = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some("row") => {
                Some((*id, props.accessibility.actions.clone()))
            }
            _ => None,
        })
    };
    let action = |label: &str| crate::AccessibilityActionDef {
        name: "delete".into(),
        label: Some(label.into()),
    };
    let (id, first) = actions(&batch).expect("the row's props");
    assert_eq!(first, vec![action("Delete")]);
    assert!(c.component_event(id, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    // The same view, renamed: nothing is created or removed, so the
    // screen reader's focus stays on it.
    assert_eq!(actions(&batch), Some((id, vec![action("删除")])));
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Create { .. } | MountItem::Remove { .. })),
        "{:?}",
        batch.items
    );
}

#[test]
fn an_element_hides_from_screen_readers_while_its_signal_holds() {
    let mut c = core();
    c.mount_root(&Root::new::<Cells>(|| CellsProps {}));
    let batch = c.commit().unwrap();
    let hidden = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some("cells") => {
                Some((*id, props.accessibility.hidden))
            }
            _ => None,
        })
    };
    let (id, first) = hidden(&batch).expect("the cells' props");
    assert!(first);
    assert!(c.component_event(id, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(hidden(&batch), Some((id, false)));
}

#[test]
fn an_elements_accessibility_value_follows_its_signals() {
    let mut c = core();
    c.mount_root(&Root::new::<Download>(|| DownloadProps {}));
    let batch = c.commit().unwrap();
    let value = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ViewProps { id, props }
                if props.accessibility.role == crate::AccessibilityRole::Progressbar =>
            {
                Some((*id, props.accessibility.value.clone()))
            }
            _ => None,
        })
    };
    let (id, first) = value(&batch).expect("the progress bar's props");
    let range = |now| crate::AccessibilityValue {
        min: Some(0.0),
        max: Some(100.0),
        now,
        text: None,
        ..Default::default()
    };
    assert_eq!(first, Some(range(Some(40.0))));
    assert!(c.component_event(id, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(value(&batch).map(|(_, v)| v), Some(Some(range(None))));
    assert!(c.component_event(id, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(value(&batch).map(|(_, v)| v), Some(Some(range(Some(0.0)))));
}

/// A selectable view's `context_menu` is unset by default (None keeps the
/// platform's own menu), and set to `Some` replaces it, including an empty
/// list (a menu with no items).
#[test]
fn context_menu_unset_keeps_the_system_menu_and_set_replaces_it() {
    use crate::element::desktop::MenuItem;

    #[derive(Default)]
    struct Area;
    #[derive(Clone, PartialEq, Props)]
    struct AreaProps {
        /// 0: never set, 1: None, 2: empty list, 3: one item.
        mode: u32,
    }
    impl Component for Area {
        type Props = AreaProps;
        type Event = NoEvent;
        fn view(props: AreaProps, _: Scope<NoEvent>) -> impl IntoElement {
            let view = view().selectable(true);
            match props.mode {
                1 => view.context_menu(None).child(text("Some words")),
                2 => view.context_menu(Vec::new()).child(text("Some words")),
                3 => view
                    .context_menu(vec![MenuItem::new("Highlight")])
                    .child(text("Some words")),
                _ => view.child(text("Some words")),
            }
        }
    }
    let menus = |batch: &MountBatch| -> Vec<Option<usize>> {
        batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::ViewProps { props, .. } if props.selectable_view => {
                    Some(props.context_menu.as_ref().map(|menu| menu.len()))
                }
                _ => None,
            })
            .collect()
    };

    for (mode, expected) in [(0, None), (1, None), (2, Some(0)), (3, Some(1))] {
        let mut c = core();
        c.mount_root(&Root::new::<Area>(move || AreaProps { mode }));
        assert_eq!(menus(&c.commit().unwrap()), vec![expected]);
    }
}
