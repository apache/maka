use serde_json::json;

use super::*;
use crate::{
    Prop,
    element::{Children, Event, Props, Registry, Slot},
    prelude::*,
};

/// Counts taps; shows `label` and the count; holds its JSX children.
#[derive(Clone, PartialEq, Props)]
struct TallyProps {
    #[prop(default = "Taps".into())]
    label: crate::element::Prop<SharedString>,
    children: Children,
}

#[derive(Event)]
enum TallyEvent {
    Tap { count: u32 },
}

#[component]
fn Tally(props: TallyProps, cx: Scope<TallyEvent>) -> impl IntoElement {
    let taps = signal(0);
    view()
        .p_2()
        .on_press(move |_: &()| {
            taps.update(|t| *t += 1);
            cx.emit(TallyEvent::Tap {
                count: taps.get_untracked(),
            });
        })
        .child(text(move || {
            format!("{} {}", props.label.get(), taps.get())
        }))
        .child(view().gap_1().child(props.children))
}

fn texts(batch: &MountBatch) -> Vec<String> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.text.clone()),
            _ => None,
        })
        .collect()
}

/// Turns by what its ref's method says.
#[derive(Default)]
struct Knob;

#[derive(Clone, PartialEq, Props)]
struct KnobProps {}

#[derive(Clone, Copy)]
struct KnobApi {
    at: crate::element::Signal<i32>,
}

#[crate::element::methods]
impl KnobApi {
    /// Turns it by `by`; where it is.
    pub(crate) fn turn(&self, by: i32) -> i32 {
        self.at.update(|at| *at += by);
        self.at.get_untracked()
    }

    /// Fails.
    pub(crate) fn stuck(&self) -> Result<(), String> {
        Err(format!("stuck at {}", self.at.get_untracked()))
    }
}

impl Component for Knob {
    type Props = KnobProps;
    type Event = crate::element::NoEvent;
    const METHODS: crate::element::Methods = crate::element::Methods::of::<KnobApi>();

    fn view(_: KnobProps, cx: Scope<crate::element::NoEvent>) -> impl IntoElement {
        let at = signal(0);
        cx.methods(KnobApi { at });
        text(move || format!("at {}", at.get()))
    }
}

#[test]
fn methods_take_their_arguments_typed_and_answer_in_the_events() {
    use crate::element::{RustCall, RustOp, json_host::JsonHost};
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Knob>();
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
                prop: Prop::Component(std::any::type_name::<Knob>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    assert_eq!(texts(&c.commit().unwrap()), ["at 0"]);
    let methods = <KnobApi as crate::element::Api>::METHODS;
    // Converted in the JS call: a value of another type fails there.
    let call = |method: usize, args| {
        let host = JsonHost::with_args(args);
        (methods[method].call)(&host)
    };
    assert!(call(0, vec![json!("x")]).is_err());
    for (n, (method, args, host)) in [
        (0, vec![json!(3)], 2),
        (1, vec![], 2),
        (0, vec![json!(1)], 40),
    ]
    .into_iter()
    .enumerate()
    {
        let Ok(run) = call(method, args) else {
            panic!("converts")
        };
        c.apply(Op::Rust(RustOp {
            call: n as u32 + 1,
            run: RustCall::Method(host, run),
        }))
        .unwrap();
    }
    assert_eq!(texts(&c.commit().unwrap()), ["at 3"]);
    let replies: Vec<_> = js_events(&mut c)
        .into_iter()
        .map(|(_, _, payload)| match payload {
            EventPayload::Native { data, .. } => data,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        replies,
        [
            json!({ "c": 1, "v": 3 }),
            json!({ "c": 2, "e": "stuck at 3" }),
            json!({ "c": 3, "e": "node 40 hosts no Rust component" }),
        ]
    );
}

#[test]
fn a_method_called_before_the_view_is_made_waits_for_it() {
    use crate::element::{RustCall, RustOp, json_host::JsonHost};
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Knob>();
    c.set_components(registry);
    let methods = <KnobApi as crate::element::Api>::METHODS;
    let turn = |by: i32| {
        let Ok(run) = (methods[0].call)(&JsonHost::with_args(vec![json!(by)])) else {
            panic!("converts")
        };
        run
    };
    // As a ref callback calls it: the component is made, its view is
    // not yet (it is not in the tree).
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Knob>().into()),
            },
            Op::Rust(RustOp {
                call: 1,
                run: RustCall::Method(2, turn(2)),
            }),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    assert_eq!(texts(&c.commit().unwrap()), ["at 2"]);
    // One that never gets its view fails as its host goes.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::Component(std::any::type_name::<Knob>().into()),
            },
            Op::Rust(RustOp {
                call: 2,
                run: RustCall::Method(4, turn(1)),
            }),
        ],
    );
    let _ = c.commit();
    apply(&mut c, vec![Op::Release { id: 4 }]);
    let _ = c.commit();
    let replies: Vec<_> = js_events(&mut c)
        .into_iter()
        .map(|(_, _, payload)| match payload {
            EventPayload::Native { data, .. } => data,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        replies,
        [
            json!({ "c": 1, "v": 2 }),
            json!({ "c": 2, "e": "node 4 hosts no Rust component" }),
        ]
    );
}

thread_local! {
    /// The runs of `Echo`'s text binding.
    static ECHOES: Cell<usize> = const { Cell::new(0) };
}

/// Shows its label, counting the runs of the binding that reads it.
#[derive(Default)]
struct Echo;

#[derive(Clone, PartialEq, Props)]
struct EchoProps {
    #[prop(default)]
    label: crate::element::Prop<SharedString>,
}

impl Component for Echo {
    type Props = EchoProps;
    type Event = crate::element::NoEvent;

    fn view(props: EchoProps, _: Scope<crate::element::NoEvent>) -> impl IntoElement {
        text(move || {
            ECHOES.with(|e| e.set(e.get() + 1));
            props.label.get()
        })
    }
}

#[test]
fn a_prop_set_to_an_equal_value_runs_nothing() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Echo>();
    c.set_components(registry);
    let label = |v: &str| Op::SetProp {
        id: 2,
        prop: rust_prop::<EchoProps>("label", Some(json!(v))),
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Echo>().into()),
            },
            label("a"),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    assert_eq!(texts(&c.commit().unwrap()), ["a"]);
    let runs = ECHOES.with(Cell::get);
    // The same value again (a new decoded value, equal): nothing runs.
    apply(&mut c, vec![label("a")]);
    assert!(c.commit().is_none());
    assert_eq!(ECHOES.with(Cell::get), runs);
    apply(&mut c, vec![label("b")]);
    assert_eq!(texts(&c.commit().unwrap()), ["b"]);
    assert_eq!(ECHOES.with(Cell::get), runs + 1);
}

thread_local! {
    /// The `value` each of `Pick`'s closures after the app's answer saw.
    static ANSWERED: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Shows a pick of its own (2) from a press until the app has answered
/// it, then the app's `value`, as a slider shows a drag's value.
#[derive(Clone, PartialEq, Props)]
struct PickProps {
    #[prop(default)]
    value: crate::element::Prop<u32>,
}

#[derive(Event)]
enum PickEvent {
    Change(u32),
}

#[component]
fn Pick(props: PickProps, cx: Scope<PickEvent>) -> impl IntoElement {
    let pending = signal(None::<u32>);
    view()
        .on_press(move |_: &()| {
            pending.set(Some(2));
            cx.emit(PickEvent::Change(2));
            after_answer(move || {
                ANSWERED.with(|a| a.borrow_mut().push(props.value.get_untracked()));
                pending.set(None);
            });
        })
        .child(text(move || {
            format!(
                "pick {}",
                pending.get().unwrap_or_else(|| props.value.get())
            )
        }))
}

/// The app's answer to a `Pick`: its `value`.
fn pick_value(value: u32) -> Op {
    Op::SetProp {
        id: 2,
        prop: rust_prop::<PickProps>("value", Some(json!(value))),
    }
}

/// A `Pick` from JS showing 1, pressed: its pick shows, and its event
/// is queued for JS.
fn pressed_pick() -> Core<FakeEngine> {
    ANSWERED.with(|a| a.borrow_mut().clear());
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Pick>();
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
                prop: Prop::Component(std::any::type_name::<Pick>().into()),
            },
            pick_value(1),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    assert_eq!(texts(&c.commit().unwrap()), ["pick 1"]);
    assert!(c.component_event(2, EventKind::Press, &EventPayload::None));
    // Shown at once; the event has not gone to JS yet, so nothing that
    // waits for its answer runs.
    assert_eq!(texts(&c.commit().unwrap()), ["pick 2"]);
    assert!(!c.has_due_answers());
    assert!(ANSWERED.with(|a| a.borrow().is_empty()));
    c
}

/// A closure after the app's answer runs in the commit after the one
/// whose events went to JS, before the views render: it sees the props
/// JS set in answer, and no frame shows the app's earlier value.
#[test]
fn after_answer_runs_once_js_has_answered() {
    let mut c = pressed_pick();
    assert_eq!(
        js_events(&mut c),
        [(
            2,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: "change".into(),
                data: json!({ "value": 2 })
            }
        )]
    );
    assert!(c.has_due_answers(), "due in the next commit");
    assert!(ANSWERED.with(|a| a.borrow().is_empty()));
    // JS's handler set `value` to the pick.
    apply(&mut c, vec![pick_value(2)]);
    let batch = c.commit();
    assert_eq!(ANSWERED.with(|a| a.borrow().clone()), [2]);
    assert!(
        batch.as_ref().is_none_or(|b| texts(b).is_empty()),
        "the pick stays: {:?}",
        batch.map(|b| texts(&b))
    );
    assert!(!c.has_due_answers());
    // Once.
    assert!(c.commit().is_none());
    assert_eq!(ANSWERED.with(|a| a.borrow().len()), 1);
}

/// An app that keeps its value (its handler sets nothing) shows it once
/// it has answered.
#[test]
fn after_answer_shows_the_value_an_app_kept() {
    let mut c = pressed_pick();
    assert_eq!(js_events(&mut c).len(), 1);
    assert_eq!(texts(&c.commit().unwrap()), ["pick 1"]);
    assert_eq!(ANSWERED.with(|a| a.borrow().clone()), [1]);
}

/// A closure whose view went before the app answered never runs.
#[test]
fn after_answer_goes_with_its_view() {
    let mut c = pressed_pick();
    assert_eq!(js_events(&mut c).len(), 1);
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
    c.commit();
    assert!(ANSWERED.with(|a| a.borrow().is_empty()));
    assert!(!c.has_due_answers());
}

/// Events of components that wait for nothing leave nothing due (the
/// engine commits no extra round for them) and allocate no queue.
#[test]
fn events_nothing_waits_for_cost_no_round() {
    let mut c = core_with_tally();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Tally>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    assert!(c.component_event(2, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["Taps 1"]);
    assert_eq!(js_events(&mut c).len(), 1);
    assert!(!c.has_due_answers(), "no round of its own");
    assert!(c.commit().is_none());
    assert!(!c.components.executor.answers_allocated());
}

/// A Rust view holding a `Pick`, its `value` the view's own.
#[component]
fn PickHolder() -> impl IntoElement {
    let value = signal(1u32);
    pick()
        .value(crate::element::Prop::bind(move || value.get()))
        .on_change(move |next: &u32| value.set(*next))
}

/// With a Rust owner, whose listener runs when the event is emitted, the
/// closure runs in the commit after the one that rendered what the
/// listener changed.
#[test]
fn after_answer_follows_a_rust_owners_render() {
    ANSWERED.with(|a| a.borrow_mut().clear());
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<PickHolder>(|| ()));
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["pick 1"]);
    let pick = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the pick");
    assert!(c.component_event(pick, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["pick 2"]);
    assert!(ANSWERED.with(|a| a.borrow().is_empty()));
    // Nothing for JS; what waited is due all the same.
    assert!(js_events(&mut c).is_empty());
    assert!(c.has_due_answers());
    assert!(c.commit().is_none(), "the holder's value stays");
    assert_eq!(ANSWERED.with(|a| a.borrow().clone()), [2]);
}

thread_local! {
    /// How often `PickTwice`'s effect ran.
    static PICK_RUNS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Writes two signals in its `Pick`'s change handler; an effect reads both.
#[component]
fn PickTwice() -> impl IntoElement {
    let a = signal(0u32);
    let b = signal(0u32);
    crate::element::effect(move || {
        let _ = (a.get(), b.get());
        PICK_RUNS.with(|r| r.set(r.get() + 1));
    });
    pick().on_change(move |_: &u32| {
        a.update(|n| *n += 1);
        b.update(|n| *n += 1);
    })
}

/// A Rust owner's handler of a component's event runs in one batch, as a
/// view's listener: two writes run a dependent effect once (#6525).
#[test]
fn a_rust_owners_component_event_handler_runs_in_one_batch() {
    PICK_RUNS.with(|r| r.set(0));
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<PickTwice>(|| ()));
    let batch = c.commit().unwrap();
    let pick = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the pick");
    let before = PICK_RUNS.with(|r| r.get());
    assert!(c.component_event(pick, EventKind::Press, &EventPayload::None));
    assert_eq!(PICK_RUNS.with(|r| r.get()) - before, 1);
}

fn core_with_tally() -> Core<FakeEngine> {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Tally>();
    c.set_components(registry);
    c
}

/// A Rust app's root: mounted with no op from JS and no registration.
#[test]
fn a_rust_root_mounts_renders_and_handles_events() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Tally>(|| TallyProps {
        label: "Root".into(),
        children: Children::default(),
    }));
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["Root 0"]);
    let host = batch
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
        .expect("the root's host is in the root view");
    assert_eq!(host % 2, 1, "the core's own id");
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["Root 1"]);
}

#[test]
fn components_render_handle_events_and_place_children() {
    let mut c = core_with_tally();
    let prop = |name: &'static str, value| Op::SetProp {
        id: 2,
        prop: rust_prop::<TallyProps>(name, Some(value)),
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Tally>().into()),
            },
            prop("label", json!("Hits")),
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["Hits 0"]);
    // Expanded nodes have odd ids; the JS child sits where the render
    // put `Children`, not in the host.
    let holder = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Insert {
                parent, child: 4, ..
            } => Some(*parent),
            _ => None,
        })
        .expect("JS child placed");
    assert!(holder % 2 == 1 && holder != 2);
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Create { id: 2, .. }))
    );

    // A press on the host goes to the component, which emits and
    // updates its text.
    assert!(c.component_event(2, EventKind::Press, &EventPayload::None));
    let events = js_events(&mut c);
    assert_eq!(
        events,
        [(
            2,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: "tap".into(),
                data: json!({ "count": 1 })
            }
        )]
    );
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["Hits 1"]);

    // A prop change reaches what reads it; only what changed is sent.
    // Clearing a prop restores its default.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: rust_prop::<TallyProps>("label", None),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["Taps 1"]);
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Create { .. }))
    );
    // A value of the wrong type does not convert (JS warns and sends
    // nothing); one decoded for another type is refused (and logged),
    // nothing changes.
    let specs = <TallyProps as Props>::spec(&mut crate::element::TsTypes::default());
    let decode = specs
        .iter()
        .find(|p| p.name == "label")
        .unwrap()
        .decode
        .unwrap();
    assert!(crate::element::json_host::decode(decode, json!(3)).is_err());
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::RustProp("label", Some(crate::element::AnyValue::new(3.0f64))),
        }],
    );
    assert!(c.commit().is_none());

    // Unknown events on the host (no handler) are JS's.
    assert!(!c.component_event(2, EventKind::Layout, &EventPayload::None));

    // Releasing the host frees what it rendered; its JS child stays.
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
    let deleted: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Delete { id } => Some(*id),
            _ => None,
        })
        .collect();
    assert!(deleted.contains(&2) && deleted.contains(&holder));
    assert!(!deleted.contains(&4));
    assert!(c.key(4).is_ok());
}

/// A header slot above its children.
#[derive(Clone, Copy, PartialEq, Props)]
struct CardProps {
    header: crate::element::Prop<Option<Slot>>,
    children: Children,
}

#[component]
fn Card(props: CardProps) -> impl IntoElement {
    let filled = move || props.header.with(Option::is_some);
    view().child(props.header.place(|h| h.h(px(44.0)))).child(
        view()
            .mt_0()
            .style_when(filled, |v| v.mt_2())
            .child(props.children),
    )
}

/// Children above a footer slot.
#[derive(Clone, Copy, PartialEq, Props)]
struct PanelProps {
    footer: crate::element::Prop<Option<Slot>>,
    children: Children,
}

#[component]
fn Panel(props: PanelProps) -> impl IntoElement {
    view()
        .child(props.children)
        .child(props.footer.place(|f| f))
}

/// JS children come after the view is made (lazy ones, later ones) and
/// go before what follows their place: a region (the footer's slot)
/// that is empty then, and its node once it fills.
#[test]
fn children_go_before_a_region_that_fills_later() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Panel>();
    c.set_components(registry);
    let child = |id| {
        vec![
            Op::Create { id, tag: Tag::View },
            Op::Insert {
                parent: 2,
                child: id,
                before: None,
            },
        ]
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Panel>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    // The footer's region is empty: the child goes at the end.
    apply(&mut c, child(8));
    let batch = c.commit().expect("a child before an empty region");
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Insert {
            parent: 2,
            child: 8,
            before: None
        }
    )));
    // The footer fills; a later child goes before its node.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::ComponentSlot("footer".into()),
            },
            Op::Insert {
                parent: 2,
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
    c.commit().expect("the footer filled");
    apply(&mut c, child(10));
    let batch = c.commit().unwrap();
    assert!(
        batch.items.iter().any(|i| matches!(
            i,
            MountItem::Insert {
                parent: 2,
                child: 10,
                before: Some(4)
            }
        )),
        "{:?}",
        batch.items
    );
}

/// Children and a footer slot in one region, above a node of the view.
#[component]
fn Ledger(props: PanelProps) -> impl IntoElement {
    view()
        .child(dynamic(move || {
            vec![props.children.into_element(), props.footer.place(|f| f)]
        }))
        .child(view())
}

/// The ids of `parent`'s children in the core's tree, in order.
fn child_ids(c: &Core<FakeEngine>, parent: NodeId) -> Vec<NodeId> {
    let key = c.key(parent).unwrap();
    c.nodes[key as usize]
        .children
        .iter()
        .map(|&k| c.nodes[k as usize].id)
        .collect()
}

/// A host of component `C` at node 2, in the root.
fn mount_host<C: Component>() -> Core<FakeEngine> {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<C>();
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
                prop: Prop::Component(std::any::type_name::<C>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    c
}

/// JS child `id` of host 2, before its JS sibling `before`.
fn js_child(id: NodeId, before: Option<NodeId>) -> Vec<Op> {
    vec![
        Op::Create { id, tag: Tag::View },
        Op::Insert {
            parent: 2,
            child: id,
            before,
        },
    ]
}

/// Fills host 2's footer slot with node 4 (holding node 6).
fn fill_footer() -> Vec<Op> {
    vec![
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        Op::SetProp {
            id: 4,
            prop: Prop::ComponentSlot("footer".into()),
        },
        Op::Insert {
            parent: 2,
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
    ]
}

/// A region inside a region resolves to what follows the outer one:
/// the JS children before it go before the view's node after both,
/// while the inner region (the footer) is empty and once it fills.
#[test]
fn children_in_a_region_go_before_the_node_after_it() {
    let mut c = mount_host::<Ledger>();
    let ids = child_ids(&c, 2);
    assert_eq!(ids.len(), 1, "{ids:?}");
    let tail = ids[0];
    apply(&mut c, js_child(8, None));
    c.commit().expect("a child before an empty region");
    assert_eq!(child_ids(&c, 2), [8, tail]);
    apply(&mut c, fill_footer());
    c.commit().expect("the footer filled");
    assert_eq!(child_ids(&c, 2), [8, 4, tail]);
    apply(&mut c, js_child(10, None));
    c.commit().unwrap();
    assert_eq!(child_ids(&c, 2), [8, 10, 4, tail]);
}

/// A region that fills and empties again leaves the children before it
/// in place, and later ones go where they would have.
#[test]
fn children_stay_in_place_as_a_region_fills_and_empties() {
    let mut c = mount_host::<Ledger>();
    let tail = child_ids(&c, 2)[0];
    apply(&mut c, js_child(8, None));
    apply(&mut c, fill_footer());
    c.commit().unwrap();
    assert_eq!(child_ids(&c, 2), [8, 4, tail]);
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 4,
        }],
    );
    c.commit().expect("the footer emptied");
    assert_eq!(child_ids(&c, 2), [8, tail]);
    apply(&mut c, js_child(10, None));
    c.commit().unwrap();
    assert_eq!(child_ids(&c, 2), [8, 10, tail]);
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        }],
    );
    c.commit().expect("the footer filled again");
    assert_eq!(child_ids(&c, 2), [8, 10, 4, tail]);
}

/// A child inserted before a JS sibling goes before it, wherever the
/// region after them is.
#[test]
fn children_go_before_the_sibling_js_names() {
    let mut c = mount_host::<Panel>();
    apply(&mut c, js_child(8, None));
    apply(&mut c, fill_footer());
    c.commit().unwrap();
    assert_eq!(child_ids(&c, 2), [8, 4]);
    apply(&mut c, js_child(10, Some(8)));
    c.commit().unwrap();
    assert_eq!(child_ids(&c, 2), [10, 8, 4]);
    apply(&mut c, js_child(12, None));
    c.commit().unwrap();
    assert_eq!(child_ids(&c, 2), [10, 8, 12, 4]);
}

/// A footer slot whose presses show and hide a note after it.
#[component]
fn Toggler(props: PanelProps) -> impl IntoElement {
    let shown = signal(false);
    view()
        .child(
            props
                .footer
                .place(move |f| f.on_press(move |_: &()| shown.update(|s| *s = !*s))),
        )
        .child(when(shown, || view().h(px(10.0))))
}

/// What a view gives a slot (its handlers) stays while the node is its
/// slot, also once a region of the view runs again. They are on the
/// app's element in the slot's node (node 6, in holder 4).
#[test]
fn a_slots_handlers_outlive_the_views_regions() {
    let mut c = mount_host::<Toggler>();
    apply(&mut c, fill_footer());
    c.commit().unwrap();
    assert_eq!(child_ids(&c, 2), [4]);
    let press = |c: &mut Core<FakeEngine>| {
        c.component_event(6, EventKind::Press, &EventPayload::None);
        let _ = c.commit();
    };
    press(&mut c);
    assert_eq!(child_ids(&c, 2).len(), 2, "the note shows");
    // The region ran again: the slot still hears its presses.
    press(&mut c);
    assert_eq!(child_ids(&c, 2), [4], "the note is gone");
    press(&mut c);
    assert_eq!(child_ids(&c, 2).len(), 2, "and shows again");
}

/// Counts the mouse coming over its root, which hears it itself.
#[component]
fn OwnHover() -> impl IntoElement {
    let n = signal(0_u32);
    view()
        .on_mouse_enter(move |_: &MouseEvent| n.update(|n| *n += 1))
        .child(text(move || format!("own {}", n.get())))
}

/// Places an `OwnHover` and counts the mouse coming over it too.
#[component]
fn GivenHover() -> impl IntoElement {
    let n = signal(0_u32);
    view()
        .child(own_hover().on_mouse_enter(move |e: &MouseEvent| {
            assert_eq!(e.position.x, px(3.0));
            n.update(|n| *n += 1)
        }))
        .child(text(move || format!("given {}", n.get())))
}

fn mouse_at(x: f32) -> EventPayload {
    EventPayload::Mouse(crate::MouseEvent::new(
        crate::geometry::point(px(x), px(1.0)),
        crate::geometry::point(px(x), px(1.0)),
        crate::keymap::Modifiers::default(),
        None,
    ))
}

#[test]
fn js_on_a_host_hears_the_mouse_its_root_hears_as_well() {
    let mut c = mount_host::<OwnHover>();
    // Only the root listens: the component handles it.
    assert!(c.component_event(2, EventKind::MouseEnter, &mouse_at(3.0)));
    apply(
        &mut c,
        vec![Op::Listen {
            id: 2,
            event: EventKind::MouseEnter,
            enabled: true,
        }],
    );
    // JS listens too: the root hears it, then JS.
    assert!(!c.component_event(2, EventKind::MouseEnter, &mouse_at(3.0)));
    let batch = c.commit().unwrap();
    assert!(
        texts(&batch).iter().any(|t| t == "own 2"),
        "{:?}",
        texts(&batch)
    );
    // JS stops: the root still listens.
    apply(
        &mut c,
        vec![Op::Listen {
            id: 2,
            event: EventKind::MouseEnter,
            enabled: false,
        }],
    );
    c.commit();
    assert!(events_of(&c, 2).contains(EventKind::MouseEnter));
}

#[test]
fn a_view_hears_the_mouse_over_a_component_it_places() {
    let mut c = mount_host::<GivenHover>();
    let nested = child_ids(&c, 2)[0];
    assert!(events_of(&c, nested).contains(EventKind::MouseEnter));
    // Its root hears it, then the view that placed it; JS does not.
    assert!(c.component_event(nested, EventKind::MouseEnter, &mouse_at(3.0)));
    let batch = c.commit().unwrap();
    let shown = texts(&batch);
    assert!(shown.iter().any(|t| t == "own 1"), "{shown:?}");
    assert!(shown.iter().any(|t| t == "given 1"), "{shown:?}");
}

/// Places an `OwnHover` and hears the mouse moving over it until its
/// button is pressed.
#[component]
fn MaybeGiven() -> impl IntoElement {
    let listen = signal(true);
    let n = signal(0_u32);
    view()
        .child(dynamic(move || {
            let el = own_hover();
            if listen.get() {
                el.on_mouse_move(move |_: &MouseEvent| n.update(|n| *n += 1))
            } else {
                el
            }
        }))
        .child(
            view()
                .on_press(move || listen.set(false))
                .child(text(move || format!("moves {}", n.get()))),
        )
}

#[test]
fn a_component_stops_listening_when_the_view_stops_giving_a_listener() {
    let mut c = mount_host::<MaybeGiven>();
    let nested = child_ids(&c, 2)[0];
    assert!(events_of(&c, nested).contains(EventKind::MouseMove));
    assert!(c.component_event(nested, EventKind::MouseMove, &mouse_at(3.0)));
    let batch = c.commit().unwrap();
    assert!(texts(&batch).iter().any(|t| t == "moves 1"));
    let button = child_ids(&c, 2)[1];
    c.component_event(button, EventKind::Press, &EventPayload::None);
    c.commit();
    let nested = child_ids(&c, 2)[0];
    assert!(!events_of(&c, nested).contains(EventKind::MouseMove));
    // Its root's own stay.
    assert!(events_of(&c, nested).contains(EventKind::MouseEnter));
}

/// Shows a menu of its own on a context menu when `own` is set.
#[derive(Clone, PartialEq, Props)]
struct MenuOwnerProps {
    #[prop(default)]
    own: crate::element::Prop<bool>,
}

#[component]
fn MenuOwner(props: MenuOwnerProps) -> impl IntoElement {
    let n = signal(0_u32);
    let el = view()
        .h(px(20.0))
        .child(text(move || format!("own menus {}", n.get())));
    if props.own.get() {
        el.on_context_menu(move |_: &crate::ContextMenuEvent| n.update(|n| *n += 1))
    } else {
        el
    }
}

/// Places two `MenuOwner`s, one with a menu of its own, and listens to
/// both: their context menus, frames, and the mouse released.
#[component]
fn GivenMenus() -> impl IntoElement {
    let menus = signal(Vec::<&'static str>::new());
    let width = signal(0.0_f32);
    let ups = signal(0_u32);
    let given =
        move |name: &'static str| move |_: &crate::ContextMenuEvent| menus.update(|m| m.push(name));
    view()
        .child(
            menu_owner()
                .own(true)
                .test_id("mine")
                .on_context_menu(given("mine")),
        )
        .child(
            menu_owner()
                .on_context_menu(given("plain"))
                .on_layout(move |b: &Bounds<Points>| width.set(b.size.width.0))
                .on_mouse_up(move |e: &MouseEvent| {
                    assert_eq!(e.button, Some(crate::MouseButton::Right));
                    ups.update(|n| *n += 1)
                }),
        )
        .child(text(move || {
            format!(
                "menus {} width {} ups {}",
                menus.with(|m| m.join(",")),
                width.get(),
                ups.get()
            )
        }))
}

#[test]
fn a_view_hears_a_components_context_menu_unless_it_shows_its_own() {
    let mut c = mount_host::<GivenMenus>();
    let [mine, plain, ..] = child_ids(&c, 2)[..] else {
        panic!("two components")
    };
    assert!(events_of(&c, mine).contains(EventKind::ContextMenu));
    assert!(events_of(&c, plain).contains(EventKind::ContextMenu));
    let menu = EventPayload::ContextMenu(crate::ContextMenuEvent::default());
    // The component's own menu keeps it.
    assert!(c.component_event(mine, EventKind::ContextMenu, &menu));
    // One with none: the view placing it hears it.
    assert!(c.component_event(plain, EventKind::ContextMenu, &menu));
    let mut up = crate::MouseEvent::new(
        crate::geometry::point(px(1.0), px(1.0)),
        crate::geometry::point(px(1.0), px(1.0)),
        crate::keymap::Modifiers::default(),
        None,
    );
    up.button = Some(crate::MouseButton::Right);
    assert!(c.component_event(plain, EventKind::MouseUp, &EventPayload::Mouse(up)));
    let mut shown = Vec::new();
    for _ in 0..4 {
        for (id, kind, payload) in js_events(&mut c) {
            c.component_event(id, kind, &payload);
        }
        if let Some(batch) = c.commit() {
            shown.extend(texts(&batch));
        }
    }
    assert!(shown.iter().any(|t| t == "own menus 1"), "{shown:?}");
    assert_eq!(
        shown
            .iter()
            .rev()
            .find(|t| t.starts_with("menus"))
            .map(String::as_str),
        Some("menus plain width 320 ups 1"),
    );
    // The test id given it names its root.
    let key = c.key(mine).unwrap() as usize;
    assert_eq!(
        c.nodes[key]
            .props
            .as_ref()
            .and_then(|p| p.test_id.as_deref()),
        Some("mine")
    );
}

/// Measures its own root.
#[component]
fn Measured() -> impl IntoElement {
    let w = signal(0.0_f32);
    view()
        .h(px(10.0))
        .on_layout(move |b: &Bounds<Points>| w.set(b.size.width.0))
        .child(text(move || format!("own width {}", w.get())))
}

/// Places a `Measured` and measures it too once its button is pressed.
#[component]
fn LateMeasure() -> impl IntoElement {
    let on = signal(false);
    let w = signal(0.0_f32);
    view()
        .child(dynamic(move || {
            let el = measured();
            if on.get() {
                el.on_layout(move |b: &Bounds<Points>| w.set(b.size.width.0))
            } else {
                el
            }
        }))
        .child(
            view()
                .on_press(move || on.set(true))
                .child(text(move || format!("given width {}", w.get()))),
        )
}

/// The listener comes with the element made again, whose node reports
/// its frame on listening, after its root's own listener.
#[test]
fn a_layout_listener_given_later_gets_the_frame_at_once() {
    let mut c = mount_host::<LateMeasure>();
    let settle = |c: &mut Core<FakeEngine>| {
        let mut shown = Vec::new();
        for _ in 0..4 {
            for (id, kind, payload) in js_events(c) {
                c.component_event(id, kind, &payload);
            }
            if let Some(batch) = c.commit() {
                shown.extend(texts(&batch));
            }
        }
        shown
    };
    let shown = settle(&mut c);
    assert!(shown.iter().any(|t| t == "own width 320"), "{shown:?}");
    let button = child_ids(&c, 2)[1];
    c.component_event(button, EventKind::Press, &EventPayload::None);
    let shown = settle(&mut c);
    assert!(shown.iter().any(|t| t == "given width 320"), "{shown:?}");
}

#[component]
fn SlotLayoutRerun(props: PanelProps) -> impl IntoElement {
    let count = signal(0_u32);
    let retained: Listener<Bounds<Points>> =
        (move |_: &Bounds<Points>| count.update(|n| *n += 1)).into();
    view().child(dynamic(move || {
        let current = count.get();
        let measured = signal(0.0_f32);
        let retained = retained.clone();
        view()
            .slot(props.footer.get(), move |slot| {
                slot.on_layout(retained.clone())
                    .on_layout(move |frame: &Bounds<Points>| measured.set(frame.size.width.0))
            })
            .child(text(move || {
                format!("slot count {current} width {}", measured.get())
            }))
    }))
}

#[test]
fn a_slots_new_run_gets_layout_without_replaying_retained_or_js_listeners() {
    for js_listens in [false, true] {
        let mut c = mount_host::<SlotLayoutRerun>();
        apply(&mut c, fill_footer());
        c.apply(style_op(
            6,
            &[
                ("width", StyleValue::Number(100.0)),
                ("height", StyleValue::Number(40.0)),
            ],
        ))
        .unwrap();
        if js_listens {
            c.apply(Op::Listen {
                id: 6,
                event: EventKind::Layout,
                enabled: true,
            })
            .unwrap();
        }
        c.commit().unwrap();
        let mut shown = Vec::new();
        let mut layout_events = 0;
        // A retained listener being initialized again would keep rerunning the region.
        for _ in 0..8 {
            for (id, kind, payload) in js_events(&mut c) {
                if id == 6 && kind == EventKind::Layout {
                    layout_events += 1;
                }
                c.component_event(id, kind, &payload);
            }
            if let Some(batch) = c.commit() {
                shown.extend(texts(&batch));
            }
        }
        assert_eq!(
            shown
                .iter()
                .rev()
                .find(|text| text.starts_with("slot count"))
                .map(String::as_str),
            Some("slot count 1 width 100")
        );
        assert_eq!(layout_events, 1);
        assert!(js_events(&mut c).is_empty());
        assert!(c.commit().is_none());
    }
}

/// A trigger the app passes, made a disclosure button: its role, focus,
/// `disabled` and expanded state, and presses that flip it; the slot's
/// node padded.
#[derive(Clone, Copy, PartialEq, Props)]
struct DisclosureProps {
    #[prop(default)]
    disabled: crate::element::Prop<bool>,
    trigger: crate::element::Prop<Option<Slot>>,
}

#[component]
fn Disclosure(props: DisclosureProps) -> impl IntoElement {
    let open = signal(false);
    view().child(props.trigger.place(move |t| {
        t.px_2()
            .role(crate::AccessibilityRole::Button)
            .focusable(true)
            .disabled(props.disabled)
            .accessibility_state(move || crate::AccessibilityState {
                expanded: Some(open.get()),
                ..crate::AccessibilityState::default()
            })
            .on_press(move |_: &()| open.update(|o| *o = !*o))
    }))
}

/// Fills host 2's trigger: holder 4 holding the app's element 6 (with
/// classes, a label, a selected state and a press listener of JS's), as
/// the JS face does (the holder's content first).
fn fill_trigger() -> Vec<Op> {
    use crate::{AccessibilityProp as A, AccessibilityState};
    vec![
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        Op::SetProp {
            id: 4,
            prop: Prop::ComponentSlot("trigger".into()),
        },
        Op::Create {
            id: 6,
            tag: Tag::View,
        },
        class_op(
            6,
            "w-[40px] h-[20px] bg-white active:bg-black disabled:opacity-50",
        ),
        Op::SetProp {
            id: 6,
            prop: Prop::Accessibility(A::Label(Some("Open".into()))),
        },
        Op::SetProp {
            id: 6,
            prop: Prop::Accessibility(A::State(AccessibilityState {
                selected: true,
                ..AccessibilityState::default()
            })),
        },
        Op::Listen {
            id: 6,
            event: EventKind::Press,
            enabled: true,
        },
        Op::Insert {
            parent: 4,
            child: 6,
            before: None,
        },
        Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        },
    ]
}

/// The core's view props of node `id`.
fn props_of(c: &Core<FakeEngine>, id: NodeId) -> crate::ViewProps {
    let key = c.key(id).unwrap();
    c.nodes[key as usize]
        .props
        .as_deref()
        .cloned()
        .unwrap_or_default()
}

/// The events node `id` listens to.
fn events_of(c: &Core<FakeEngine>, id: NodeId) -> EventMask {
    c.nodes[c.key(id).unwrap() as usize].events
}

/// In a TSX app a slot's node is JS's holder of the app's JSX: the
/// slot's styles stay on it, and its props, listeners and bindings go
/// to the app's one element in it, combined with the app's own; its
/// bindings stay live (they were read once: an expanded state that
/// never followed the trigger's presses).
#[test]
fn a_slots_props_go_live_to_the_apps_element() {
    use crate::AccessibilityRole;
    let mut c = mount_host::<Disclosure>();
    apply(&mut c, fill_trigger());
    c.commit().unwrap();
    let trigger = props_of(&c, 6);
    assert_eq!(trigger.accessibility.role, AccessibilityRole::Button);
    assert_eq!(trigger.accessibility.state.expanded, Some(false));
    assert!(
        trigger.accessibility.state.selected,
        "the app's state stays"
    );
    assert_eq!(trigger.accessibility.label.as_deref(), Some("Open"));
    assert_eq!(trigger.focusable, Some(true));
    assert!(events_of(&c, 6).contains(EventKind::Press));
    // The holder: the padding, nothing else.
    let holder = props_of(&c, 4);
    assert_eq!(holder.accessibility.role, AccessibilityRole::None);
    assert_eq!(holder.accessibility.state.expanded, None);
    assert_eq!(holder.focusable, None);
    assert!(!events_of(&c, 4).contains(EventKind::Press));
    let frame = c.nodes[c.key(6).unwrap() as usize].frame;
    assert_eq!((frame.origin.x, frame.size.width), (px(8.0), px(40.0)));

    // A press on the app's element runs the component's listener (and
    // goes on to JS's: an id of JS's), and the expanded state follows.
    let press = |c: &mut Core<FakeEngine>| {
        assert!(!c.component_event(6, EventKind::Press, &EventPayload::None));
        c.commit();
    };
    press(&mut c);
    assert_eq!(props_of(&c, 6).accessibility.state.expanded, Some(true));
    assert!(props_of(&c, 6).accessibility.state.selected);
    press(&mut c);
    assert_eq!(props_of(&c, 6).accessibility.state.expanded, Some(false));
    press(&mut c);
    assert_eq!(props_of(&c, 6).accessibility.state.expanded, Some(true));
}

#[derive(Clone, Copy, PartialEq, Props)]
struct UndescribedTriggerProps {
    trigger: crate::element::Prop<Option<Slot>>,
}

/// Names no description for its trigger, as a select the app gives
/// none.
#[component]
fn UndescribedTrigger(props: UndescribedTriggerProps) -> impl IntoElement {
    view().child(
        props
            .trigger
            .place(|t| t.accessibility_described_by_target(None::<crate::element::ElementTarget>)),
    )
}

/// A slot's component that names no description leaves the app's
/// element the one the app names (its error line).
#[test]
fn a_slots_element_keeps_the_description_the_app_names() {
    let mut c = mount_host::<UndescribedTrigger>();
    let mut ops = fill_trigger();
    ops.extend([
        Op::Create {
            id: 8,
            tag: Tag::Text,
        },
        Op::CreateText {
            id: 10,
            text: "Required".into(),
        },
        Op::Insert {
            parent: 8,
            child: 10,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 8,
            before: None,
        },
        Op::SetProp {
            id: 6,
            prop: Prop::Accessibility(crate::AccessibilityProp::DescribedBy(Some(
                crate::element::ElementTarget::of_node(8),
            ))),
        },
    ]);
    apply(&mut c, ops);
    c.commit().unwrap();
    let trigger = props_of(&c, 6);
    assert_eq!(trigger.accessibility.described_by, Some(8));
    assert_eq!(
        trigger.accessibility.description.as_deref(),
        Some("Required")
    );
}

#[derive(Clone, PartialEq, Props)]
struct AnchoredTriggerProps {
    trigger: crate::element::Prop<Option<Slot>>,
}

/// Gives its trigger a ref and, once the trigger is pressed, shows a
/// 40 × 20 overlay 4 points below what the trigger draws, centered on
/// it (a popover's).
#[component]
fn AnchoredTrigger(props: AnchoredTriggerProps) -> impl IntoElement {
    let anchor = element_ref();
    let open = signal(false);
    view()
        .child(
            props
                .trigger
                .place(move |t| t.element_ref(&anchor).on_press(move || open.set(true))),
        )
        .child(when(
            move || open.get(),
            move || {
                overlay()
                    .anchor_content(&anchor)
                    .placement(Placement::Bottom)
                    .align(Align::Center)
                    .offset(px(4.0))
                    .w(px(40.0))
                    .h(px(20.0))
                    .child(text("pop"))
            },
        ))
}

/// An overlay placed against what a slot's element draws goes by the
/// TSX app's element's own box, as by a Rust app's: here the component's
/// column stretches it to the root's 320 points and its minimum height
/// makes it 30 tall around a 50 × 10 box (with 10 points of padding on
/// each side), so the box around its children (0, 10, 70 × 10) is not
/// what shows.
#[test]
fn a_tsx_slots_element_anchors_overlays_by_its_own_box() {
    let mut c = mount_host::<AnchoredTrigger>();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::ComponentSlot("trigger".into()),
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            class_op(6, "min-h-[30px] px-[10px] justify-center"),
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            class_op(8, "w-[50px] h-[10px]"),
            Op::Insert {
                parent: 6,
                child: 8,
                before: None,
            },
            Op::Insert {
                parent: 4,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    assert_eq!(
        c.components.adopted.get(&6),
        Some(&4),
        "the app's element takes the slot's ref"
    );
    let trigger = c.measure(6).expect("laid out");
    assert_eq!(
        (trigger.page, trigger.frame.size),
        (Point::new(px(0.0), px(0.0)), size_pt(320.0, 30.0))
    );
    c.component_event(6, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let text = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { id, text, .. } if text.text == "pop" => Some(*id),
            _ => None,
        })
        .expect("shown");
    let parent = c.nodes[c.key(text).unwrap() as usize].parent;
    let pop = c.nodes[parent as usize].id;
    // Centered below the element (0, 0, 320 × 30): not at (15, 24),
    // below the box around its children.
    assert_eq!(frame_of(&batch, pop), Some(rect(140.0, 34.0, 40.0, 20.0)));
}

/// On the app's element the component's props win and the app's fill
/// in the rest; `disabled` holds when either sets it, and the element's
/// own `disabled:` and `active:` classes follow it; both sides'
/// listeners stay. When the element leaves the slot, the app's own
/// props and listeners are back on it and the holder takes the
/// component's.
#[test]
fn the_apps_element_combines_its_props_with_the_slots() {
    use crate::{AccessibilityProp as A, AccessibilityRole, AccessibilityState};
    let mut c = mount_host::<Disclosure>();
    apply(&mut c, fill_trigger());
    c.commit().unwrap();

    // JS changes the element: its label shows, its role and listener
    // join the component's (which win), its state combines.
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 6,
                prop: Prop::Accessibility(A::Label(Some("Close".into()))),
            },
            Op::SetProp {
                id: 6,
                prop: Prop::Accessibility(A::Role(AccessibilityRole::Link)),
            },
            Op::SetProp {
                id: 6,
                prop: Prop::Accessibility(A::State(AccessibilityState {
                    selected: true,
                    expanded: Some(true),
                    ..AccessibilityState::default()
                })),
            },
            Op::Listen {
                id: 6,
                event: EventKind::Press,
                enabled: false,
            },
        ],
    );
    c.commit();
    let trigger = props_of(&c, 6);
    assert_eq!(trigger.accessibility.label.as_deref(), Some("Close"));
    assert_eq!(trigger.accessibility.role, AccessibilityRole::Button);
    assert_eq!(trigger.accessibility.state.expanded, Some(false));
    assert!(trigger.accessibility.state.selected);
    assert!(
        events_of(&c, 6).contains(EventKind::Press),
        "the component still listens"
    );

    // Pressed: the element's own `active:`.
    c.set_states(6, crate::tailwind::state::PRESSED);
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 6).unwrap().background_color,
        Color(0x0000_00ff)
    );
    c.set_states(6, 0);
    c.commit();

    // The component disables it: its `disabled:` classes, no presses
    // mounted, disabled for screen readers.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: rust_prop::<DisclosureProps>("disabled", Some(json!(true))),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 6).unwrap().opacity, 0.5);
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Events { id: 6, events } if !events.contains(EventKind::Press)
    )));
    assert!(props_of(&c, 6).accessibility.state.disabled);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: rust_prop::<DisclosureProps>("disabled", Some(json!(false))),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 6).unwrap().opacity, 1.0);

    // Another element joins it: the slot's node holds two, so the
    // holder takes the component's part, and the app's element has its
    // own props and listeners back.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 4,
                child: 8,
                before: None,
            },
        ],
    );
    c.commit();
    let trigger = props_of(&c, 6);
    assert_eq!(trigger.accessibility.role, AccessibilityRole::Link);
    assert_eq!(trigger.accessibility.state.expanded, Some(true));
    assert_eq!(trigger.focusable, None);
    assert!(!events_of(&c, 6).contains(EventKind::Press));
    let holder = props_of(&c, 4);
    assert_eq!(holder.accessibility.role, AccessibilityRole::Button);
    assert_eq!(holder.focusable, Some(true));
    assert!(events_of(&c, 4).contains(EventKind::Press));
    assert!(!c.component_event(6, EventKind::Press, &EventPayload::None));
    c.component_event(4, EventKind::Press, &EventPayload::None);
    c.commit();
    assert_eq!(props_of(&c, 4).accessibility.state.expanded, Some(true));

    // It leaves: the component's part is on the app's element again,
    // live.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 4,
            child: 8,
        }],
    );
    c.commit();
    assert_eq!(props_of(&c, 6).accessibility.state.expanded, Some(true));
    assert_eq!(
        props_of(&c, 6).accessibility.role,
        AccessibilityRole::Button
    );
    assert_eq!(props_of(&c, 4).accessibility.role, AccessibilityRole::None);
    assert!(!events_of(&c, 4).contains(EventKind::Press));
    c.component_event(6, EventKind::Press, &EventPayload::None);
    c.commit();
    assert_eq!(props_of(&c, 6).accessibility.state.expanded, Some(false));

    // The app empties the slot: its element keeps its own props alone.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 4,
            child: 6,
        }],
    );
    c.commit();
    let trigger = props_of(&c, 6);
    assert_eq!(trigger.accessibility.role, AccessibilityRole::Link);
    assert_eq!(trigger.accessibility.state.expanded, Some(true));
    assert_eq!(trigger.focusable, None);
    assert!(!events_of(&c, 6).contains(EventKind::Press));
    assert_eq!(props_of(&c, 4).accessibility.role, AccessibilityRole::None);
    assert!(!c.component_event(6, EventKind::Press, &EventPayload::None));
}

/// A component's host as the app's element in a slot (a `Button` as a
/// popover's trigger) takes the slot's props and listeners: its root is
/// the innermost press target, so a press the holder took would never
/// come. A press runs the slot's listener, then the host's own; when
/// the host goes, the holder takes the slot's part.
#[test]
fn a_components_host_in_a_slot_takes_its_props() {
    use crate::AccessibilityRole;
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Disclosure>();
    registry.register::<Tally>();
    c.set_components(registry);
    let component = |id, name: &str| Op::SetProp {
        id,
        prop: Prop::Component(name.into()),
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            component(2, std::any::type_name::<Disclosure>()),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::ComponentSlot("trigger".into()),
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            component(6, std::any::type_name::<Tally>()),
            Op::Insert {
                parent: 4,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let trigger = props_of(&c, 6);
    assert_eq!(trigger.accessibility.role, AccessibilityRole::Button);
    assert_eq!(trigger.accessibility.state.expanded, Some(false));
    assert_eq!(trigger.focusable, Some(true));
    assert!(events_of(&c, 6).contains(EventKind::Press));
    assert_eq!(props_of(&c, 4).accessibility.role, AccessibilityRole::None);
    assert!(!events_of(&c, 4).contains(EventKind::Press));
    js_events(&mut c);

    c.component_event(6, EventKind::Press, &EventPayload::None);
    c.commit();
    assert_eq!(props_of(&c, 6).accessibility.state.expanded, Some(true));
    assert!(
        js_events(&mut c).iter().any(|(id, _, payload)| *id == 6
            && matches!(payload, EventPayload::Native { name, .. } if &**name == "tap")),
        "the host's own listener runs too"
    );
    c.component_event(6, EventKind::Press, &EventPayload::None);
    c.commit();
    assert_eq!(props_of(&c, 6).accessibility.state.expanded, Some(false));

    apply(&mut c, vec![Op::Release { id: 6 }]);
    c.commit();
    assert_eq!(
        props_of(&c, 4).accessibility.role,
        AccessibilityRole::Button
    );
    assert!(events_of(&c, 4).contains(EventKind::Press));
    c.component_event(4, EventKind::Press, &EventPayload::None);
    c.commit();
    assert_eq!(props_of(&c, 4).accessibility.state.expanded, Some(true));
}

/// A tally as its view's root: its node is made under the tally's id.
#[component]
fn RootedTally() -> impl IntoElement {
    tally()
}

/// A component's host in a slot whose view's root is another component
/// (a library button made of a base one) takes the slot's listeners
/// too: its view is made after the slot gave the host its props, under
/// the inner component's id, and they follow it there. A press runs
/// the slot's listener, then the inner component's own.
#[test]
fn a_rooted_components_host_in_a_slot_takes_its_listeners() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Disclosure>();
    registry.register::<RootedTally>();
    c.set_components(registry);
    let component = |id, name: &str| Op::SetProp {
        id,
        prop: Prop::Component(name.into()),
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            component(2, std::any::type_name::<Disclosure>()),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::ComponentSlot("trigger".into()),
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            component(6, std::any::type_name::<RootedTally>()),
            Op::Insert {
                parent: 4,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    assert!(events_of(&c, 6).contains(EventKind::Press));
    assert_eq!(props_of(&c, 6).accessibility.state.expanded, Some(false));
    c.component_event(6, EventKind::Press, &EventPayload::None);
    let shown = texts(&c.commit().unwrap());
    assert_eq!(props_of(&c, 6).accessibility.state.expanded, Some(true));
    assert!(shown.contains(&"Taps 1".into()), "{shown:?}");
}

#[test]
fn slots_are_the_glues_nodes_placed_by_the_render() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Card>();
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
                prop: Prop::Component(std::any::type_name::<Card>().into()),
            },
            // The glue's node for `header`, then its JSX.
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::ComponentSlot("header".into()),
            },
            Op::Insert {
                parent: 2,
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
            // Children go before the slot's node (the anchor).
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            style_op(8, &[("height", StyleValue::Number(10.0))]),
            Op::Insert {
                parent: 2,
                child: 8,
                before: Some(4),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    // The slot's node is the header element (in the host, 44pt tall).
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Insert {
            parent: 2,
            child: 4,
            ..
        }
    )));
    assert_eq!(frame_of(&batch, 4).map(|f| f.size.height.0), Some(44.0));
    // The children sit below it, after `mt_2` (the slot is filled).
    let holder = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Insert {
                parent, child: 8, ..
            } => Some(*parent),
            _ => None,
        })
        .unwrap();
    assert_eq!(frame_of(&batch, holder).map(|f| f.origin.y.0), Some(52.0));

    // Emptying the slot: no header, `mt_0`.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 4,
            child: 6,
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id: 4 }))
    );
    assert_eq!(frame_of(&batch, holder).map(|f| f.origin.y.0), Some(0.0));
}

/// Renders a Tally and counts its taps.
#[derive(Clone, PartialEq, Props)]
struct OuterProps {}

#[derive(Event)]
enum OuterEvent {
    InnerTap(u32),
}

#[component]
fn Outer(_props: OuterProps, cx: Scope<OuterEvent>) -> impl IntoElement {
    let inner_taps = signal(0);
    view()
        .child(text(move || format!("outer {}", inner_taps.get())))
        .child(tally().label("In").on_tap(move |_: &TallyEvent| {
            inner_taps.update(|t| *t += 1);
            cx.emit(OuterEvent::InnerTap(inner_taps.get_untracked()));
        }))
}

#[test]
fn nested_components_render_and_report_to_their_parent() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Tally>().register::<Outer>();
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
                prop: Prop::Component(std::any::type_name::<Outer>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let mut shown = texts(&batch);
    shown.sort();
    assert_eq!(shown, ["In 0", "outer 0"]);
    // The nested Tally's host: the node listening to presses.
    let inner = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .unwrap();
    assert!(c.component_event(inner, EventKind::Press, &EventPayload::None));
    let events = js_events(&mut c);
    // JS hears the outer component's event, not the inner one.
    assert_eq!(
        events,
        [(
            2,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: "innerTap".into(),
                data: json!({ "value": 1 })
            }
        )]
    );
    let mut shown = texts(&c.commit().unwrap());
    shown.sort();
    assert_eq!(shown, ["In 1", "outer 1"]);
}

#[derive(Clone, PartialEq, Props)]
struct ReactiveRootProps {
    visible: crate::element::Prop<bool>,
}

#[component]
fn ReactiveRoot(props: ReactiveRootProps) -> impl IntoElement {
    view()
        .h(px(80.0))
        .inline_style(move || {
            let display = if props.visible.get() {
                taffy::Display::Flex
            } else {
                taffy::Display::None
            };
            crate::element::Style::default().with(
                crate::StyleKey::Display,
                crate::PropertyValue::Display(display),
            )
        })
        .child(text("Body"))
}

#[test]
fn app_style_update_preserves_reactive_root_inline_style() {
    let mut c = mount_host::<ReactiveRoot>();
    let padding = |left| style_op(2, &[("paddingLeft", StyleValue::Number(left))]);
    assert_eq!(c.measure(2).unwrap().frame.size.height, px(0.0));

    c.apply(padding(20.0)).unwrap();
    c.apply(Op::SetProp {
        id: 2,
        prop: rust_prop::<ReactiveRootProps>("visible", Some(json!(true))),
    })
    .unwrap();
    c.commit().unwrap();
    let body = child_ids(&c, 2)[0];
    assert_eq!(c.measure(2).unwrap().frame.size.height, px(80.0));
    assert_eq!(c.measure(body).unwrap().frame.origin.x, px(20.0));

    c.apply(padding(48.0)).unwrap();
    c.commit().unwrap();
    assert_eq!(c.measure(2).unwrap().frame.size.height, px(80.0));
    assert_eq!(c.measure(body).unwrap().frame.origin.x, px(48.0));
}

#[test]
fn the_apps_class_goes_last_and_unknown_components_render_nothing() {
    let mut c = core_with_tally();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Tally>().into()),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Class("p-8".into()),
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
            Op::SetProp {
                id: 6,
                prop: Prop::Component("test.missing".into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 6,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    // `p-8` (32pt) wins over the component's `p_2`: the text sits 32pt in.
    let text_id = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { id, .. } => Some(*id),
            _ => None,
        })
        .unwrap();
    let frame = frame_of(&batch, text_id).unwrap();
    assert_eq!((frame.origin.x.0, frame.origin.y.0), (32.0, 32.0));
    // The unknown one is an empty view.
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Create { id: 6, .. }))
    );
}

/// A theme-colored swatch that darkens while pressed.
#[derive(Clone, PartialEq, Props)]
struct SwatchProps {}

#[component]
fn Swatch(_props: SwatchProps) -> impl IntoElement {
    view()
        .size_10()
        .bg(move || tokens().color("primary").unwrap())
        .active(|s| s.bg(rgb(0xff0000)))
}

#[test]
fn theme_colors_and_press_styles_switch_natively() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Swatch>().tokens_from(test_tokens);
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
                prop: Prop::Component(std::any::type_name::<Swatch>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let background = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ViewStyle { id: 2, style } => Some(style.background_color),
            _ => None,
        })
    };
    let primary = token("primary");
    let batch = c.commit().unwrap();
    assert_eq!(background(&batch), Some(Color::from(primary.light)));
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.width.0), Some(40.0));
    // The platform reports presses on it (`active`).
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::TrackStates { id: 2, states } if states & crate::tailwind::state::PRESSED != 0
    )));
    // Dark appearance: restyled natively.
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        dark: true,
        ..Default::default()
    });
    let batch = c.commit().unwrap();
    assert_eq!(background(&batch), Some(Color::from(primary.dark)));
    c.set_states(2, crate::tailwind::state::PRESSED);
    let batch = c.commit().unwrap();
    assert_eq!(background(&batch), Some(Color(0xff0000ff)));
}

/// A selected state whose style is the app's (as `nsh_base::Button`'s).
#[derive(Clone, PartialEq, Props)]
struct PillProps {
    #[prop(default)]
    selected: crate::element::Prop<bool>,
    #[prop(default)]
    selected_style: crate::element::Prop<crate::element::Style>,
}

#[component]
fn Pill(props: PillProps) -> impl IntoElement {
    view()
        .size_10()
        .accessibility_state(move || crate::AccessibilityState {
            selected: props.selected.get(),
            ..crate::AccessibilityState::default()
        })
        .selected_style(props.selected_style)
}

/// A selected pill styled with a theme color and an opacity a press
/// changes, through its style prop's closure.
#[component]
fn Pills() -> impl IntoElement {
    let dim = signal(false);
    view()
        .on_press(move || dim.set(true))
        .child(pill().selected(true).selected_style(move |s| {
            s.bg(move || tokens().color("primary").unwrap())
                .opacity(move || if dim.get() { 0.5_f32 } else { 1.0 })
        }))
}

#[test]
fn a_style_prop_set_with_a_closure_follows_the_theme_and_its_signals() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Pills>().tokens_from(test_tokens);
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
                prop: Prop::Component(std::any::type_name::<Pills>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let styled = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ViewStyle { id, style } if *id != 2 => {
                Some((style.background_color, style.opacity))
            }
            _ => None,
        })
    };
    let primary = token("primary");
    let batch = c.commit().unwrap();
    assert_eq!(styled(&batch), Some((Color::from(primary.light), 1.0)));
    // Dark appearance: the theme color switches natively.
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        dark: true,
        ..Default::default()
    });
    let batch = c.commit().unwrap();
    assert_eq!(styled(&batch), Some((Color::from(primary.dark), 1.0)));
    // What the closure's bindings read changes it.
    assert!(c.component_event(2, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(styled(&batch), Some((Color::from(primary.dark), 0.5)));
}

/// A part that shows text, styled by the app (as `nsh_base::NumberInput`'s
/// field).
#[derive(Clone, PartialEq, Props)]
struct CaptionProps {
    #[prop(default)]
    text_style: crate::element::Prop<crate::element::TextPartStyle>,
}

#[component]
fn Caption(props: CaptionProps) -> impl IntoElement {
    view().child(text("Caption").inline_style(move || props.text_style.get()))
}

#[component]
fn Captioned() -> impl IntoElement {
    caption().text_style(|s| s.opacity(0.5))
}

#[test]
fn a_text_parts_style_prop_takes_a_closure_and_reaches_the_part() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Captioned>();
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
                prop: Prop::Component(std::any::type_name::<Captioned>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::ViewStyle { id, style } if *id != 2 && style.opacity == 0.5
    )));
    let mut types = crate::element::TsTypes::default();
    assert_eq!(
        <crate::element::TextPartStyle as crate::element::JsValue>::ts_type(&mut types),
        "StyleProp<TextStyle>"
    );
}

#[test]
fn the_host_theme_wins_over_the_apps_until_cleared() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Swatch>().tokens_from(test_tokens);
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
                prop: Prop::Component(std::any::type_name::<Swatch>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let background = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ViewStyle { id: 2, style } => Some(style.background_color),
            _ => None,
        })
    };
    let themed =
        |hex: u32| tokens_with(&[("primary", rgb(hex).into())]).over(&test_tokens(None).unwrap().0);
    c.commit().unwrap();
    c.set_host_tokens(Some(themed(0x00ff00)));
    assert_eq!(
        c.commit().as_ref().and_then(background),
        Some(Color::from(rgb(0x00ff00)))
    );
    // The app's own theme (`uiTheme`) waits behind the host's.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::UiTheme(r##"{ "primary": "#0000ff" }"##.into()),
        }],
    );
    assert_eq!(c.commit().as_ref().and_then(background), None);
    c.set_host_tokens(None);
    assert_eq!(
        c.commit().as_ref().and_then(background),
        Some(Color::from(rgb(0x0000ff)))
    );
    // Setting the same theme again renders nothing.
    c.set_tokens(themed(0x0000ff));
    assert_eq!(c.commit().as_ref().and_then(background), None);
}

#[test]
fn classes_naming_theme_tokens_follow_the_theme() {
    let mut c = core();
    view_with_classes(&mut c, 2, "w-10 h-10 bg-primary");
    view_with_classes(&mut c, 4, "w-10 h-10 bg-chart-up");
    view_with_classes(&mut c, 6, "w-10 h-10 bg-red-500");
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color::from(token("primary").light)
    );
    // Not a token of the app's theme.
    assert!(view_style_of(&batch, 4).is_none());
    let host = tokens_with(&[
        ("primary", AdaptiveColor::rgb(0x00ff00, 0x004400)),
        ("chart-up", rgb(0x0000ff).into()),
    ]);
    c.set_host_tokens(Some(host.clone()));
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color::from(rgb(0x00ff00))
    );
    assert_eq!(
        view_style_of(&batch, 4).unwrap().background_color,
        Color::from(rgb(0x0000ff))
    );
    assert!(view_style_of(&batch, 6).is_none());
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        dark: true,
        ..Default::default()
    });
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color::from(rgb(0x004400))
    );
    // New values of the same tokens: only their classes are resolved.
    let mut changed = host;
    changed.set_color("primary", rgb(0xff00ff).into());
    c.set_host_tokens(Some(changed));
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color::from(rgb(0xff00ff))
    );
    assert!(view_style_of(&batch, 4).is_none());
    assert!(view_style_of(&batch, 6).is_none());
}

#[test]
fn an_unknown_token_substitution_recovers_when_its_value_becomes_valid() {
    let mut tokens = crate::element::tokens::sample();
    tokens.set_number("width", -1.0);
    let mut c = core();
    c.set_tokens(tokens.clone());
    view_with_classes(&mut c, 2, "w-(--width)");
    let batch = c.commit().unwrap();
    let before = frame_of(&batch, 2).expect("the view is framed").size.width;
    assert_ne!(before, px(4.0));
    let key = c.key(2).unwrap();
    assert_ne!(
        c.nodes[key as usize].classes.as_ref().unwrap().deps() & crate::tailwind::deps::THEME,
        0
    );

    tokens.set_number("width", 4.0);
    c.set_tokens(tokens);
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, 2)
            .expect("the valid token restyles the view")
            .size
            .width,
        px(4.0)
    );
}

#[test]
fn the_apps_token_classes_on_a_component_follow_the_theme() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Swatch>().tokens_from(test_tokens);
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
                prop: Prop::Component(std::any::type_name::<Swatch>().into()),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Class("bg-chart-up".into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    c.set_host_tokens(Some(tokens_with(&[("chart-up", rgb(0x0000ff).into())])));
    let batch = c.commit().unwrap();
    // The app's class wins over the component's own background.
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color::from(rgb(0x0000ff))
    );
}

#[test]
fn a_host_theme_keeps_the_apps_own_tokens() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.tokens_from(test_tokens);
    c.set_components(registry);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::UiTheme(r##"{ "chart-up": "#0000ff" }"##.into()),
        }],
    );
    view_with_classes(&mut c, 2, "w-10 h-10 bg-chart-up");
    c.set_host_tokens(Some(crate::element::tokens::sample()));
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color::from(rgb(0x0000ff))
    );
}

/// Wraps each JS child in a padded row.
#[derive(Clone, PartialEq, Props)]
struct RowsProps {
    children: Children,
}

#[component]
fn Rows(props: RowsProps) -> impl IntoElement {
    view().children_each(props.children, |child, at| {
        view()
            .p_1()
            .style_when(move || !at.is_first(), |v| v.mt_2())
            .style_when(move || at.is_last(), |v| v.pb_2())
            .child(child)
    })
}

#[test]
fn children_each_wraps_every_js_child_and_follows_changes() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Rows>();
    c.set_components(registry);
    let child = |id: NodeId| {
        vec![
            Op::Create { id, tag: Tag::View },
            style_op(id, &[("height", StyleValue::Number(10.0))]),
        ]
    };
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        Op::SetProp {
            id: 2,
            prop: Prop::Component(std::any::type_name::<Rows>().into()),
        },
    ];
    ops.extend(child(4));
    ops.extend(child(6));
    ops.extend([
        Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        },
        Op::Insert {
            parent: 2,
            child: 6,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ]);
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let wrapper_of = |batch: &MountBatch, id: NodeId| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == id => Some(*parent),
            _ => None,
        })
    };
    let (w4, w6) = (
        wrapper_of(&batch, 4).unwrap(),
        wrapper_of(&batch, 6).unwrap(),
    );
    assert!(w4 % 2 == 1 && w6 % 2 == 1 && w4 != w6);
    // 4pt padding, 10pt children, 8pt between the rows.
    assert_eq!(
        frame_of(&batch, w4).map(|f| (f.origin.y.0, f.size.height.0)),
        Some((0.0, 18.0))
    );
    // The last has 8pt below.
    assert_eq!(
        frame_of(&batch, w6).map(|f| (f.origin.y.0, f.size.height.0)),
        Some((26.0, 22.0))
    );

    // A child inserted first gets its own wrapper; the others keep theirs
    // and move down (the second row now has the margin).
    let mut ops = child(8);
    ops.push(Op::Insert {
        parent: 2,
        child: 8,
        before: Some(4),
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let w8 = wrapper_of(&batch, 8).unwrap();
    assert!(![w4, w6].contains(&w8));
    assert_eq!(frame_of(&batch, w8).map(|f| f.origin.y.0), Some(0.0));
    assert_eq!(frame_of(&batch, w4).map(|f| f.origin.y.0), Some(26.0));
    assert!(wrapper_of(&batch, 4).is_none() && wrapper_of(&batch, 6).is_none());

    // A child moved (inserted again, as a keyed `<Each>` moves its row)
    // keeps its wrapper and stays in it; the wrapper moves.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 8,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id } if *id == 8)),
        "the moved child stays in its wrapper"
    );
    assert_eq!(frame_of(&batch, w8).map(|f| f.origin.y.0), Some(52.0));
    assert_eq!(frame_of(&batch, w4).map(|f| f.origin.y.0), Some(0.0));
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 8,
            before: Some(4),
        }],
    );
    c.commit().unwrap();

    // A child removed takes its wrapper away; the child itself stays JS's.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 4,
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id } if *id == w4))
    );
    assert!(c.key(4).is_ok());
    assert_eq!(frame_of(&batch, w6).map(|f| f.origin.y.0), Some(26.0));
}

thread_local! {
    /// What [`Labels`] was told of each child it placed, in order.
    static TOLD: std::cell::RefCell<Vec<(bool, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Wraps each text child in a text of its own (its label) and places
/// any other child as it is.
#[derive(Clone, PartialEq, Props)]
struct LabelsProps {
    children: Children,
}

#[component]
fn Labels(props: LabelsProps) -> impl IntoElement {
    view().children_each(props.children, |child, _| {
        TOLD.with(|t| t.borrow_mut().push((child.is_text(), child.__is_string())));
        if child.is_text() {
            crate::element::text("").child(child).into_element()
        } else {
            child.into_element()
        }
    })
}

#[test]
fn children_each_tells_text_children_from_other_elements() {
    TOLD.with(|t| t.borrow_mut().clear());
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Labels>();
    c.set_components(registry);
    // `<Labels>Save<Text>As</Text><View /></Labels>`.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Labels>().into()),
            },
            Op::CreateText {
                id: 4,
                text: "Save".into(),
            },
            Op::Create {
                id: 6,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 8,
                text: "As".into(),
            },
            Op::Insert {
                parent: 6,
                child: 8,
                before: None,
            },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            style_op(10, &[("width", StyleValue::Number(16.0))]),
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 10,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    // The string and the `Text` are text (only the string a string);
    // the view is not.
    assert_eq!(
        TOLD.with(|t| t.take()),
        [(true, true), (true, false), (false, false)]
    );
    // The view is placed as it is, in the component's view.
    let parent_of = |batch: &MountBatch, id: NodeId| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == id => Some(*parent),
            _ => None,
        })
    };
    assert_eq!(parent_of(&batch, 10), Some(2));

    // A view inserted later is not text either; a string is.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 12,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 2,
                child: 12,
                before: Some(4),
            },
            Op::CreateText {
                id: 14,
                text: "Later".into(),
            },
            Op::Insert {
                parent: 2,
                child: 14,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(TOLD.with(|t| t.take()), [(false, false), (true, true)]);
    assert_eq!(parent_of(&batch, 12), Some(2));
    // The earlier unwrapped view stays placed rather than being dropped
    // when siblings change around it.
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id } if *id == 10)),
        "kept unwrapped child must not be detached"
    );
    let k2 = c.key(2).unwrap() as usize;
    assert!(
        c.nodes[k2]
            .children
            .iter()
            .any(|&k| c.nodes[k as usize].id == 10),
        "kept unwrapped child stays attached to the component's view"
    );

    // Removing the inserted sibling keeps the original unwrapped child too.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 12,
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id } if *id == 10)),
        "kept unwrapped child must not be detached when a sibling leaves"
    );
    let k2 = c.key(2).unwrap() as usize;
    assert!(
        c.nodes[k2]
            .children
            .iter()
            .any(|&k| c.nodes[k as usize].id == 10),
        "kept unwrapped child stays attached after a sibling leaves"
    );
}

/// Places the app's children as they are, in its view.
#[derive(Clone, PartialEq, Props)]
struct PlainProps {
    children: Children,
}

#[component]
fn Plain(props: PlainProps) -> impl IntoElement {
    view().child(props.children)
}

#[test]
fn a_string_in_a_view_is_warned_about_once_per_place() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Plain>();
    c.set_components(registry);
    // `<Plain>Apply</Plain>`, an empty string beside it, and a string
    // in a plain view.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Plain>().into()),
            },
            Op::CreateText {
                id: 4,
                text: String::new(),
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    // An empty string is a placeholder: nothing to say.
    assert!(c.text_outside_warned.is_empty());
    apply(
        &mut c,
        vec![
            Op::CreateText {
                id: 6,
                text: "Apply".into(),
            },
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
            Op::CreateText {
                id: 8,
                text: "Cancel".into(),
            },
            Op::Insert {
                parent: 2,
                child: 8,
                before: None,
            },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            Op::CreateText {
                id: 12,
                text: "Loose".into(),
            },
            Op::Insert {
                parent: 10,
                child: 12,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 10,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    // Once for the component (named), once for the view.
    let mut warned: Vec<_> = c.text_outside_warned.iter().map(|s| &**s).collect();
    warned.sort();
    assert_eq!(warned, ["Plain", "view 10"]);
}

/// Ticks every 20ms from `start` until 3, then reports it; shows
/// whether the window is wide.
#[derive(Clone, Copy, PartialEq, Props)]
struct ClockProps {
    #[prop(default)]
    start: crate::element::Prop<u32>,
}

#[derive(Event)]
enum ClockEvent {
    Done,
}

#[component]
fn Clock(props: ClockProps, cx: Scope<ClockEvent>) -> impl IntoElement {
    let ticks = signal(props.start.get_untracked());
    // A new start starts again from it.
    effect(move || ticks.set(props.start.get()));
    let timer = stored(None::<Spawned<()>>);
    timer.replace(Some(set_interval(
        std::time::Duration::from_millis(20),
        move || {
            ticks.update(|t| *t += 1);
            if ticks.get_untracked() == 3 {
                cx.emit(ClockEvent::Done);
                // Cancelling the task stops it (`clearInterval`).
                if let Some(timer) = timer.replace(None) {
                    timer.cancel();
                }
            }
        },
    )));
    view().child(text(move || {
        let width = if window().width > Points(500.0) {
            "wide"
        } else {
            "narrow"
        };
        format!("{} {width}", ticks.get())
    }))
}

/// Fetches a value on the runtime's threads, then shows it.
#[derive(Clone, PartialEq, Props)]
struct LoaderProps {}

#[component]
fn Loader(_props: LoaderProps) -> impl IntoElement {
    let value = signal(None::<u64>);
    spawn(async move {
        // tokio's ecosystem: a `Send` future on the runtime, a timer.
        let loaded = background(async { (1..=10u64).product::<u64>() })
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        value.set(Some(loaded));
    });
    view().child(text(move || match value.get() {
        Some(v) => format!("loaded {v}"),
        None => "loading".to_owned(),
    }))
}

/// A resource through its states, driven by a task of its own: a slow
/// load overtaken, a refetch, a failure, a value set here, no source.
#[derive(Clone, PartialEq, Props)]
struct ProfileProps {}

#[component]
fn Profile(_props: ProfileProps) -> impl IntoElement {
    let id = signal(Some(1u32));
    let profile = resource(
        move || id.get(),
        |id, info: crate::element::ResourceInfo| async move {
            // The first load is slow: the second overtakes it.
            let ms = if id == 1 { 80 } else { 5 };
            timer(std::time::Duration::from_millis(ms)).await;
            if id == 3 {
                Err(format!("no user {id}"))
            } else {
                Ok(format!(
                    "user {id}{}",
                    if info.refetching { " again" } else { "" }
                ))
            }
        },
    );
    spawn(async move {
        let settled = || async {
            while profile.loading() {
                timer(std::time::Duration::from_millis(2)).await;
            }
        };
        timer(std::time::Duration::from_millis(10)).await;
        id.set(Some(2));
        settled().await;
        profile.refetch();
        settled().await;
        id.set(Some(3));
        settled().await;
        profile.mutate("local".into());
        id.set(None);
    });
    view().child(text(move || {
        format!(
            "{:?}|{}|{}",
            profile.state(),
            profile.get().unwrap_or_default(),
            profile.error().unwrap_or_default()
        )
    }))
}

#[test]
fn resources_load_refresh_fail_and_count_the_latest_load_only() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .unwrap();
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Profile>();
    c.set_components(registry);
    c.set_task_runtime(runtime.handle().clone());
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Profile>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let mut shown = texts(&c.commit().unwrap());
    shown.extend(run_until(&mut c, |s| s.iter().any(|t| t == "Ready|local|")));
    shown.dedup();
    assert_eq!(
        shown,
        [
            "Pending||",
            // The slow first load never shows: the second replaced it.
            "Ready|user 2|",
            "Refreshing|user 2|",
            "Ready|user 2 again|",
            "Refreshing|user 2 again|",
            // A failure keeps the value.
            "Errored|user 2 again|no user 3",
            // A value set here clears the error; no source loads nothing.
            "Ready|local|",
        ]
    );
    assert_eq!(c.components.executor.task_count(), 0);
}

/// A loading boundary over an async computed, with a linked signal:
/// the fallback until the first load ends, the content kept while
/// loading again, the local value replaced when its source changes.
#[derive(Clone, PartialEq, Props)]
struct FeedProps {}

#[component]
fn Feed(_props: FeedProps) -> impl IntoElement {
    let id = signal(1u32);
    let page = crate::element::linked_signal(move || id.get() * 10);
    crate::element::loading(
        move || {
            let user = crate::element::async_computed(move || {
                let id = id.get();
                async move {
                    timer(std::time::Duration::from_millis(20)).await;
                    Ok::<_, String>(format!("user {id}"))
                }
            });
            spawn(async move {
                while user.get().is_none() {
                    timer(std::time::Duration::from_millis(2)).await;
                }
                page.set(7);
                timer(std::time::Duration::from_millis(5)).await;
                id.set(2);
            });
            view().child(text(move || {
                format!(
                    "{:?}|{}|{}",
                    user.state(),
                    user.get().unwrap_or_default(),
                    page.get()
                )
            }))
        },
        || text("wait"),
    )
}

#[test]
fn loading_shows_the_fallback_until_the_first_load_and_linked_signals_follow() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .unwrap();
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Feed>();
    c.set_components(registry);
    c.set_task_runtime(runtime.handle().clone());
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Feed>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let mut shown = texts(&c.commit().unwrap());
    shown.extend(run_until(&mut c, |s| {
        s.iter().any(|t| t == "Ready|user 2|20")
    }));
    // Whether a commit falls between the load's end and the local set
    // is up to the threads.
    shown.retain(|t| t != "Ready|user 1|10");
    shown.dedup();
    assert_eq!(
        shown,
        [
            "Pending||10",
            "wait",
            // Set here: holds until the source changes.
            "Ready|user 1|7",
            // Loading again keeps the content (no fallback); the
            // source changed, so the linked value follows it.
            "Refreshing|user 1|20",
            "Ready|user 2|20",
        ]
    );
}

thread_local! {
    static GOING_RESOURCES: Cell<Option<GoingResources>> = const { Cell::new(None) };
}

/// What [`ResourcesThatGo`] lets a test take away.
#[derive(Clone, Copy)]
struct GoingResources {
    /// The resource with no loading boundary.
    plain: Signal<bool>,
    /// The resources under the boundary.
    loads: Signal<bool>,
    /// The boundary, with what is under it.
    boundary: Signal<bool>,
}

/// Resources disposed with their owners: one loaded with no boundary,
/// and under a loading boundary one whose first load never ends beside
/// one that loaded.
#[component]
fn ResourcesThatGo() -> impl IntoElement {
    let going = GoingResources {
        plain: signal(true),
        loads: signal(true),
        boundary: signal(true),
    };
    GOING_RESOURCES.with(|g| g.set(Some(going)));
    view()
        .child(when(going.plain, || {
            let loaded = resource(|| Some(1u32), |v, _| async move { Ok::<_, ()>(v) });
            text(move || format!("plain {:?}", loaded.get()))
        }))
        .child(when(going.boundary, move || {
            crate::element::loading(
                move || {
                    view().child(text("content")).child(when(going.loads, || {
                        let slow = resource(
                            || Some(()),
                            |(), _| std::future::pending::<Result<u32, ()>>(),
                        );
                        let quick = resource(|| Some(2u32), |v, _| async move { Ok::<_, ()>(v) });
                        text(move || format!("loads {:?} {:?}", slow.get(), quick.get()))
                    }))
                },
                || text("wait"),
            )
        }))
}

#[test]
fn resources_go_with_their_owners_and_give_back_their_loading_boundary() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ResourcesThatGo>(|| ()));
    c.commit();
    c.run_component_tasks();
    c.commit();
    let shown = texts_shown(&c);
    assert!(shown.contains(&"plain Some(1)"), "{shown:?}");
    assert!(shown.contains(&"loads None Some(2)"), "{shown:?}");
    // The slow first load holds the boundary.
    assert!(shown.contains(&"wait"), "{shown:?}");
    let going = GOING_RESOURCES.with(Cell::get).unwrap();
    let take = |c: &mut Core<FakeEngine>, what: Signal<bool>| {
        {
            let _entered = c.components.runtime.enter();
            what.set(false);
        }
        c.commit();
    };
    take(&mut c, going.plain);
    assert!(!texts_shown(&c).iter().any(|t| t.starts_with("plain")));
    // The slow load went with its resource: nothing holds the boundary.
    take(&mut c, going.loads);
    let shown = texts_shown(&c);
    assert!(!shown.contains(&"wait"), "{shown:?}");
    assert!(shown.contains(&"content"), "{shown:?}");
    // The boundary goes with a resource whose first load still runs.
    {
        let _entered = c.components.runtime.enter();
        going.loads.set(true);
    }
    c.commit();
    c.run_component_tasks();
    c.commit();
    assert!(texts_shown(&c).contains(&"loads None Some(2)"));
    take(&mut c, going.boundary);
    assert!(!texts_shown(&c).contains(&"content"));
    assert_eq!(c.components.executor.task_count(), 0);
}

/// Runs the tasks and commits until `done` holds of what was shown.
fn run_until(c: &mut Core<FakeEngine>, done: impl Fn(&[String]) -> bool) -> Vec<String> {
    let mut shown = Vec::new();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < end {
        c.run_component_tasks();
        if let Some(batch) = c.commit() {
            shown.extend(texts(&batch));
            if done(&shown) {
                return shown;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("not done: {shown:?}");
}

#[test]
fn state_tasks_props_and_the_environment() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .unwrap();
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Clock>().register::<Loader>();
    c.set_components(registry);
    c.set_task_runtime(runtime.handle().clone());
    let mount = |c: &mut Core<FakeEngine>, id: NodeId, name: &str| {
        apply(
            c,
            vec![
                Op::Create { id, tag: Tag::View },
                Op::SetProp {
                    id,
                    prop: Prop::Component(name.into()),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
            ],
        )
    };
    mount(&mut c, 2, std::any::type_name::<Clock>());
    assert_eq!(texts(&c.commit().unwrap()), ["0 narrow"]);

    // The interval (a task: a timer, then an update) ticks to 3,
    // reports it and stops.
    let shown = run_until(&mut c, |s| s.iter().any(|t| t == "3 narrow"));
    assert!(shown.starts_with(&["1 narrow".to_owned()]));
    let events = js_events(&mut c);
    assert!(
        matches!(&events[..], [(2, EventKind::NativeEvent, EventPayload::Native { name, .. })] if &**name == "done")
    );
    std::thread::sleep(std::time::Duration::from_millis(60));
    c.run_component_tasks();
    assert!(c.commit().is_none(), "stopped");

    // A prop change reaches what reads it.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: rust_prop::<ClockProps>("start", Some(json!(10))),
        }],
    );
    assert_eq!(texts(&c.commit().unwrap()), ["10 narrow"]);

    // What a binding read of the environment updates it; the rest does
    // not.
    let env = crate::element::Environment {
        window: size_pt(390.0, 844.0),
        ..Default::default()
    };
    c.set_environment(crate::element::Environment {
        keyboard_height: px(300.0),
        ..env
    });
    assert!(c.commit().is_none());
    c.set_viewport(size_pt(800.0, 600.0));
    assert!(texts(&c.commit().unwrap()).contains(&"10 wide".to_owned()));

    // A task with background work and a tokio timer.
    mount(&mut c, 4, std::any::type_name::<Loader>());
    assert!(texts(&c.commit().unwrap()).contains(&"loading".to_owned()));
    run_until(&mut c, |s| s.iter().any(|t| t == "loaded 3628800"));

    // A released component's tasks end with it.
    mount(&mut c, 6, std::any::type_name::<Clock>());
    c.commit();
    assert_eq!(c.components.executor.task_count(), 1);
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: ROOT_ID,
                child: 6,
            },
            Op::Release { id: 6 },
        ],
    );
    c.commit();
    assert_eq!(c.components.executor.task_count(), 0);
}

/// A form: an input it controls, a scroll view, a modal while the
/// name is long enough, a canvas drawing its length.
#[component]
fn Form(_props: FormProps) -> impl IntoElement {
    let name = signal(String::new());
    let focused = signal(false);
    let field = element_ref();
    view()
        .child(
            scroll().bounces(false).child(
                input()
                    .element_ref(&field)
                    .value(move || name.get())
                    .placeholder(move || {
                        if name.with(String::is_empty) {
                            "Name"
                        } else {
                            ""
                        }
                    })
                    .on_change(move |text: &str| name.set(text.to_owned()))
                    .on_focus(move |_: &()| focused.set(true)),
            ),
        )
        .child(canvas(move || {
            let len = name.with(String::len) as f32;
            Painter::new().fill_rect(0.0, 0.0, len, 4.0)
        }))
        .child(when(
            move || name.with(String::len) > 2,
            // `nsh_base::dialog` is this, and nsh-base depends on the core.
            #[allow(deprecated)]
            move || {
                modal()
                    .close_on_swipe(false)
                    .child(text(move || format!("Hi {}", name.get())))
            },
        ))
        .child(text(move || if focused.get() { "focused" } else { "idle" }))
        // Back to the field: focus it, the caret at the end.
        .child(view().on_press(move |_: &()| {
            field.focus();
            field.set_selection(3, 3);
            // As an app allowing a paste it heard first.
            field.insert_text("!");
        }))
}

#[derive(Clone, PartialEq, Props)]
struct FormProps {}

#[test]
fn host_elements_take_typed_props_and_events() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Form>();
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
                prop: Prop::Component(std::any::type_name::<Form>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let created = |batch: &MountBatch, wanted: ViewKind| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Create { id, kind } if *kind == wanted => Some(*id),
            _ => None,
        })
    };
    let input = created(&batch, ViewKind::Input).expect("an input");
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button listens to presses");
    assert!(created(&batch, ViewKind::Scroll).is_some());
    assert!(created(&batch, ViewKind::Modal).is_none(), "no modal yet");
    let placeholder = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Input { config, .. } => Some(config.placeholder.clone()),
            _ => None,
        })
    };
    assert_eq!(placeholder(&batch).as_deref(), Some("Name"));
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Canvas { .. }))
    );
    assert_eq!(texts(&batch), ["idle"]);

    // Typing: the component gets the text, the placeholder goes back to
    // its default, the modal appears, the canvas draws again; the
    // input's value is the platform's already, so it is not sent back.
    c.input_changed(input, "Ada", 1);
    assert!(c.component_event(
        input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "Ada".into(),
            count: 1
        }
    ));
    assert!(c.component_event(input, EventKind::Focus, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(placeholder(&batch).as_deref(), Some(""));
    assert!(created(&batch, ViewKind::Modal).is_some());
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Canvas { .. }))
    );
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::InputValue { .. }))
    );
    assert_eq!(texts(&batch), ["Hi Ada", "focused"]);

    // The ref's commands reach the input it is on, in the next batch.
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let commands: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Command { id, command } => Some((*id, command.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        commands,
        [
            (input, Command::Focus),
            (input, Command::SetSelection { start: 3, end: 3 }),
            (input, Command::InsertText("!".into()))
        ]
    );
}

/// Measures its box when pressed (and a ref no element carries).
#[component]
fn Ruler() -> impl IntoElement {
    let target = element_ref();
    let unused = element_ref();
    let shown = signal(String::new());
    view()
        .p_4()
        .child(
            view()
                .pl(px(10.0))
                .child(view().element_ref(&target).w(px(30.0)).h(px(20.0))),
        )
        .child(text(move || shown.get()))
        .child(view().w(px(5.0)).h(px(5.0)).on_press(move |_: &()| {
            let (target, unused) = (target.measure(), unused.measure());
            spawn(async move {
                let (m, none) = (target.await, unused.await);
                let m = m.expect("laid out");
                shown.set(format!(
                    "{},{} {}x{} at {},{} {}",
                    m.frame.origin.x.0,
                    m.frame.origin.y.0,
                    m.frame.size.width.0,
                    m.frame.size.height.0,
                    m.page.x.0,
                    m.page.y.0,
                    none.is_none()
                ));
            });
        }))
}

#[test]
fn element_refs_measure_with_the_commits_layout() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Ruler>();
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
                prop: Prop::Component(std::any::type_name::<Ruler>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button listens to presses");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    // The frame in its parent (past the parent's padding), the corner
    // in the surface (past the component's padding too); the ref no
    // element carries measures nothing.
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.contains(" at ")));
    assert_eq!(shown.last().unwrap(), "10,0 30x20 at 26,16 true");
}

thread_local! {
    static MEASURED_OPEN: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
    static MEASURED_HEARD: Cell<u32> = const { Cell::new(0) };
    static DIRECTION_STAGE: Cell<Option<Signal<u8>>> = const { Cell::new(None) };
}

#[component]
fn DirectionProbe() -> impl IntoElement {
    let stage = signal(0_u8);
    DIRECTION_STAGE.set(Some(stage));
    let target = element_ref();
    let direction = target.layout_rtl();
    view()
        .child(
            view()
                .direction(move || {
                    if stage.get() == 0 {
                        LayoutDirection::Ltr
                    } else {
                        LayoutDirection::Rtl
                    }
                })
                .child(when(
                    move || stage.get() < 3,
                    move || {
                        view().element_ref(&target).direction(move || {
                            if stage.get() == 2 {
                                LayoutDirection::Ltr
                            } else {
                                LayoutDirection::Inherit
                            }
                        })
                    },
                )),
        )
        .child(when(
            move || stage.get() == 3,
            move || view().element_ref(&target).direction(LayoutDirection::Rtl),
        ))
        .child(text(move || format!("{:?}", direction.get())))
}

#[test]
fn direction_watch_follows_style_inheritance_retarget_and_detach() {
    let mut core = core();
    core.mount_root(&crate::element::Root::new::<DirectionProbe>(|| ()));
    let mut labels = texts(&core.commit().unwrap());
    assert_eq!(labels.pop().as_deref(), Some("Some(false)"));
    for (stage, expected) in [
        (1, "Some(true)"),
        (2, "Some(false)"),
        (3, "Some(true)"),
        (4, "None"),
    ] {
        {
            let _entered = core.components.runtime.enter();
            DIRECTION_STAGE.get().unwrap().set(stage);
        }
        assert!(
            texts(&core.commit().unwrap()).iter().any(|s| s == expected),
            "stage {stage}"
        );
        assert!(core.commit().is_none(), "settles in one batch");
    }
}

/// A pane that keeps its width and moves when `MEASURED_OPEN` changes,
/// holding a bar that pads its 40 x 20 title clear of the 78 points at
/// the window's left, from where a measure watch says it is (as
/// `nsh-base`'s `TitleBar`).
#[component]
fn MeasuredBar() -> impl IntoElement {
    let open = signal(true);
    MEASURED_OPEN.with(|o| o.set(Some(open)));
    let bar = element_ref();
    let x = signal(0.0_f32);
    crate::element::watch_measure(
        move || bar.node(),
        move |m: &crate::Measurement, _: crate::Size<crate::Points>| {
            MEASURED_HEARD.with(|h| h.set(h.get() + 1));
            x.set(m.page.x.0);
        },
    );
    view().child(
        view()
            .absolute()
            .top(px(0.0))
            .left(move || px(if open.get() { 120.0 } else { 0.0 }))
            .w(px(200.0))
            .child(
                view()
                    .element_ref(&bar)
                    .flex_row()
                    .pl(move || px((78.0 - x.get()).max(0.0)))
                    .child(view().w(px(40.0)).h(px(20.0))),
            ),
    )
}

/// The x of the frame the batch sent the 40 x 20 title, if it sent one.
fn title_x(batch: &MountBatch) -> Option<f32> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::Frame { frame, .. }
            if frame.size.width.0 == 40.0 && frame.size.height.0 == 20.0 =>
        {
            Some(frame.origin.x.0)
        }
        _ => None,
    })
}

#[test]
fn a_measure_watch_hears_an_ancestors_move_in_the_batch_that_moves_it() {
    MEASURED_HEARD.with(|h| h.set(0));
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<MeasuredBar>(|| ()));
    // Placed from the first batch: the pane starts past the 78 points.
    let batch = c.commit().unwrap();
    assert_eq!(title_x(&batch), Some(0.0));
    assert_eq!(MEASURED_HEARD.with(Cell::get), 1, "heard once found");
    assert!(c.commit().is_none(), "settled in its first batch");
    // The pane moves to the window's left keeping its width: the bar's
    // frame in its parent stays, so only the watch can tell.
    let open = MEASURED_OPEN.with(Cell::get).unwrap();
    {
        let _entered = c.components.runtime.enter();
        open.set(false);
    }
    let batch = c.commit().unwrap();
    assert_eq!(
        title_x(&batch),
        Some(78.0),
        "the batch that moves the pane pads the title clear"
    );
    assert_eq!(MEASURED_HEARD.with(Cell::get), 2);
    assert!(c.commit().is_none(), "nothing left for a later batch");
    // Back: the padding goes in the same batch, and a round that moves
    // nothing tells the watch nothing.
    {
        let _entered = c.components.runtime.enter();
        open.set(true);
    }
    let batch = c.commit().unwrap();
    assert_eq!(title_x(&batch), Some(0.0));
    assert_eq!(MEASURED_HEARD.with(Cell::get), 3);
    assert!(c.commit().is_none());
}

thread_local! {
    static PAIRED_OPEN: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
    static PAIRED_FIRST: Cell<u32> = const { Cell::new(0) };
    static PAIRED_SECOND: Cell<u32> = const { Cell::new(0) };
}

/// Two measure watches of one moving view: the first, on its second
/// report, ends the owner of the second.
#[component]
fn PairedWatches() -> impl IntoElement {
    let open = signal(true);
    PAIRED_OPEN.with(|o| o.set(Some(open)));
    let second_lives = signal(true);
    let moving = element_ref();
    crate::element::watch_measure(
        move || moving.node(),
        move |_: &crate::Measurement, _: crate::Size<crate::Points>| {
            PAIRED_FIRST.with(|n| n.set(n.get() + 1));
            if PAIRED_FIRST.with(Cell::get) == 2 {
                second_lives.set(false);
            }
        },
    );
    view()
        .child(
            view()
                .element_ref(&moving)
                .absolute()
                .left(move || px(if open.get() { 120.0 } else { 0.0 }))
                .w(px(40.0))
                .h(px(20.0)),
        )
        .child(dynamic(move || {
            if second_lives.get() {
                // Its target reads a signal of its own owner, gone
                // with it: asked after that, it would fail.
                let tracking = signal(true);
                crate::element::watch_measure(
                    move || tracking.get().then(|| moving.node()).flatten(),
                    |_: &crate::Measurement, _: crate::Size<crate::Points>| {
                        PAIRED_SECOND.with(|n| n.set(n.get() + 1))
                    },
                );
            }
            view()
        }))
}

#[test]
fn a_measure_watch_ended_by_an_earlier_handler_hears_nothing_more() {
    PAIRED_FIRST.with(|n| n.set(0));
    PAIRED_SECOND.with(|n| n.set(0));
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<PairedWatches>(|| ()));
    while c.commit().is_some() {}
    assert_eq!(PAIRED_FIRST.with(Cell::get), 1);
    assert_eq!(PAIRED_SECOND.with(Cell::get), 1);
    let open = PAIRED_OPEN.with(Cell::get).unwrap();
    {
        let _entered = c.components.runtime.enter();
        open.set(false);
    }
    while c.commit().is_some() {}
    assert_eq!(PAIRED_FIRST.with(Cell::get), 2);
    assert_eq!(
        PAIRED_SECOND.with(Cell::get),
        1,
        "the second watch's owner ended before the core reached it"
    );
}

thread_local! {
    static RESTLESS_TEXT: Cell<Option<Signal<u32>>> = const { Cell::new(None) };
    static RESTLESS_HEARD: Cell<u32> = const { Cell::new(0) };
}

/// A view a measure watch moves away from wherever it finds it: its
/// placing never settles. And a text that changes nothing around it.
#[component]
fn Restless() -> impl IntoElement {
    let left = signal(0.0_f32);
    let count = signal(0_u32);
    RESTLESS_TEXT.with(|t| t.set(Some(count)));
    let moving = element_ref();
    crate::element::watch_measure(
        move || moving.node(),
        move |m: &crate::Measurement, _: crate::Size<crate::Points>| {
            RESTLESS_HEARD.with(|n| n.set(n.get() + 1));
            left.set(if m.page.x.0 < 50.0 { 100.0 } else { 0.0 });
        },
    );
    view()
        .child(
            view()
                .element_ref(&moving)
                .absolute()
                .left(move || px(left.get()))
                .w(px(40.0))
                .h(px(20.0)),
        )
        .child(text(move || format!("count {}", count.get())))
}

#[test]
fn a_measure_watch_that_never_settles_stops_with_its_commit() {
    RESTLESS_HEARD.with(|n| n.set(0));
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Restless>(|| ()));
    let _ = c.commit().expect("the first frame");
    let heard = RESTLESS_HEARD.with(Cell::get);
    assert!(heard > 1, "it moved its view again within the commit");
    // Nothing moves the view any more: later commits leave it alone.
    let count = RESTLESS_TEXT.with(Cell::get).unwrap();
    for n in 1..=3 {
        {
            let _entered = c.components.runtime.enter();
            count.set(n);
        }
        assert!(c.commit().is_some(), "the text changes");
        assert_eq!(RESTLESS_HEARD.with(Cell::get), heard, "commit {n}");
    }
}

/// Reads its box's text when pressed (and a ref no element carries):
/// the texts inside it in order, one hidden left out.
#[component]
fn Reader() -> impl IntoElement {
    let target = element_ref();
    let unused = element_ref();
    let shown = signal(String::new());
    view()
        .child(
            view()
                .element_ref(&target)
                .child(text("Open "))
                .child(view().child(text("recent")).child(text(" file")))
                .child(view().hidden().child(text(" secret"))),
        )
        .child(text(move || shown.get()))
        .child(view().w(px(5.0)).h(px(5.0)).on_press(move |_: &()| {
            let (target, unused) = (target.text_content(), unused.text_content());
            spawn(async move {
                let (text, none) = (target.await, unused.await);
                shown.set(format!("read:{text}|{none}"));
            });
        }))
}

#[test]
fn element_refs_read_the_text_they_show() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Reader>();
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
                prop: Prop::Component(std::any::type_name::<Reader>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button listens to presses");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("read:")));
    assert_eq!(shown.last().unwrap(), "read:Open recent file|");
}

#[component]
fn KeyframeExits() -> impl IntoElement {
    let finite = element_ref();
    let endless = element_ref();
    let both = element_ref();
    let animation_longer = element_ref();
    let shown = signal(String::new());
    view()
        .child(
            view()
                .element_ref(&finite)
                .w(px(10.0))
                .h(px(10.0))
                .animation(
                    KeyframeAnimation::new(Keyframes::Spin)
                        .duration(200.0)
                        .delay(50.0)
                        .iterations(1),
                ),
        )
        .child(
            view()
                .element_ref(&endless)
                .w(px(10.0))
                .h(px(10.0))
                .animation(KeyframeAnimation::new(Keyframes::Spin).duration(200.0)),
        )
        .child(
            view()
                .element_ref(&both)
                .w(px(10.0))
                .h(px(10.0))
                .transition()
                .duration(300.0)
                .animation(
                    KeyframeAnimation::new(Keyframes::Spin)
                        .duration(200.0)
                        .delay(50.0)
                        .iterations(1),
                ),
        )
        .child(
            view()
                .element_ref(&animation_longer)
                .w(px(10.0))
                .h(px(10.0))
                .transition()
                .duration(100.0)
                .animation(
                    KeyframeAnimation::new(Keyframes::Spin)
                        .duration(200.0)
                        .iterations(2),
                ),
        )
        .child(text(move || shown.get()))
        .child(view().w(px(5.0)).h(px(5.0)).on_press(move |_: &()| {
            let answers = (
                finite.transition_time(),
                endless.transition_time(),
                both.transition_time(),
                animation_longer.transition_time(),
            );
            let ms = |d: std::time::Duration| (d.as_secs_f64() * 1000.0).round() as u32;
            spawn(async move {
                let (a, b, c, d) = (
                    answers.0.await,
                    answers.1.await,
                    answers.2.await,
                    answers.3.await,
                );
                shown.set(format!("{}|{}|{}|{}", ms(a), ms(b), ms(c), ms(d)));
            });
        }))
}

#[test]
fn transition_time_answers_the_longest_of_transitions_and_finite_keyframes() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<KeyframeExits>();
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
                prop: Prop::Component(std::any::type_name::<KeyframeExits>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button listens to presses");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.contains('|')));
    assert_eq!(shown.last().unwrap(), "250|0|300|400");
}

#[derive(Clone, PartialEq, Debug)]
struct Accent(u32);

#[derive(Default, Clone)]
struct Clicks(u32);

#[derive(Clone, PartialEq, Props)]
struct WithChildren {
    children: Children,
}

/// Provides an accent to what is below it, through the app's JSX.
#[component]
fn Theming(props: WithChildren) -> impl IntoElement {
    let accent = signal(Accent(0));
    provide_context(accent);
    view()
        .on_press(move |_: &()| accent.update(|a| a.0 += 1))
        .child(props.children)
}

/// Shows the accent above it and the surface's clicks; a press counts
/// one.
#[component]
fn AccentSwatch(_props: FormProps) -> impl IntoElement {
    let accent = use_context::<Signal<Accent>>();
    let clicks = global::<Clicks>();
    view()
        .on_press(move |_: &()| clicks.update(|c| c.0 += 1))
        .child(text(move || {
            let accent = accent.map_or(0, |a| a.with(|a| a.0));
            format!("accent {accent} clicks {}", clicks.with(|c| c.0))
        }))
}

#[test]
fn context_flows_down_and_globals_reach_their_readers() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Theming>().register::<AccentSwatch>();
    c.set_components(registry);
    // <Theming><view><Swatch/></view></Theming> and a second Swatch
    // outside it.
    let host = |id, name: &str| {
        vec![
            Op::Create { id, tag: Tag::View },
            Op::SetProp {
                id,
                prop: Prop::Component(name.into()),
            },
        ]
    };
    let mut ops = host(2, std::any::type_name::<Theming>());
    ops.push(Op::Create {
        id: 4,
        tag: Tag::View,
    });
    ops.extend(host(6, std::any::type_name::<AccentSwatch>()));
    ops.extend(host(8, std::any::type_name::<AccentSwatch>()));
    for (parent, child) in [(4, 6), (2, 4), (ROOT_ID, 2), (ROOT_ID, 8)] {
        ops.push(Op::Insert {
            parent,
            child,
            before: None,
        });
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let mut shown = texts(&batch);
    shown.sort();
    assert_eq!(shown, ["accent 0 clicks 0", "accent 0 clicks 0"]);

    // A new value: only the swatch below the provider changes.
    assert!(c.component_event(2, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["accent 1 clicks 0"]);

    // A global changed by one swatch changes both.
    assert!(c.component_event(8, EventKind::Press, &EventPayload::None));
    let mut shown = texts(&c.commit().unwrap());
    shown.sort();
    assert_eq!(shown, ["accent 0 clicks 1", "accent 1 clicks 1"]);
}

thread_local! {
    /// What [`OrphanSwatch`]'s bindings found once its provider was
    /// gone.
    static ORPHAN_READS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// [`AccentSwatch`], noting a run that finds the accent above it gone
/// (where [`AccentSwatch`] would panic reading it).
#[component]
fn OrphanSwatch(_props: FormProps) -> impl IntoElement {
    let accent = use_context::<Signal<Accent>>();
    let clicks = global::<Clicks>();
    view()
        .on_press(move |_: &()| clicks.update(|c| c.0 += 1))
        .child(text(move || {
            let clicks = clicks.with(|c| c.0);
            let accent = match accent.map(|a| a.try_get().map(|a| a.0)) {
                Some(Some(accent)) => accent,
                Some(None) => {
                    ORPHAN_READS.with(|r| r.borrow_mut().push(format!("clicks {clicks}")));
                    return "gone".to_string();
                }
                None => 0,
            };
            format!("accent {accent} clicks {clicks}")
        }))
}

/// Places its children (a base component another one's view is made
/// of).
#[component]
fn ChildrenPlacer(props: WithChildren) -> impl IntoElement {
    view().child(props.children)
}

/// [`Theming`] whose view's root is another component, which places
/// the children. As it goes, after its accent (made after), it writes
/// a global (as a registration undone in a cleanup does).
#[component]
fn RootedTheming(props: WithChildren) -> impl IntoElement {
    let clicks = global::<Clicks>();
    crate::element::effect(move || {
        crate::element::cleanup(move || clicks.update(|c| c.0 += 10));
    });
    let accent = signal(Accent(0));
    provide_context(accent);
    children_placer().child(props.children)
}

/// The JS nodes of a subtree are released one by one in no set order
/// (on the web, as the browser's garbage collector finalizes them):
/// a provider's may go before those of the components JS placed in
/// it. Those go with it then, before what it made: none of their
/// bindings runs again and reads its state, which is gone.
#[test]
fn components_js_placed_in_a_released_one_go_with_it() {
    released_provider_first::<Theming>();
}

/// [`components_js_placed_in_a_released_one_go_with_it`] where the
/// component placing them is the one the provider's view is made of.
#[test]
fn components_js_placed_in_a_released_ones_root_go_with_it() {
    released_provider_first::<RootedTheming>();
}

/// Clicks a released provider adds as it goes ([`RootedTheming`]).
fn added_as_it_goes<P: 'static>() -> u32 {
    if std::any::TypeId::of::<P>() == std::any::TypeId::of::<RootedTheming>() {
        10
    } else {
        0
    }
}

fn released_provider_first<P: Component>() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<P>().register::<OrphanSwatch>();
    c.set_components(registry);
    ORPHAN_READS.with(|r| r.borrow_mut().clear());
    // <Provider><view><Swatch/></view></Provider> and a second Swatch
    // outside it.
    let host = |id, name: &str| {
        vec![
            Op::Create { id, tag: Tag::View },
            Op::SetProp {
                id,
                prop: Prop::Component(name.into()),
            },
        ]
    };
    let mut ops = host(2, std::any::type_name::<P>());
    ops.push(Op::Create {
        id: 4,
        tag: Tag::View,
    });
    ops.extend(host(6, std::any::type_name::<OrphanSwatch>()));
    ops.extend(host(8, std::any::type_name::<OrphanSwatch>()));
    for (parent, child) in [(4, 6), (2, 4), (ROOT_ID, 2), (ROOT_ID, 8)] {
        ops.push(Op::Insert {
            parent,
            child,
            before: None,
        });
    }
    apply(&mut c, ops);
    let mut shown = texts(&c.commit().unwrap());
    shown.sort();
    assert_eq!(shown, ["accent 0 clicks 0", "accent 0 clicks 0"]);

    // JS takes the provider out; its node is released before those
    // inside it.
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
    c.commit().unwrap();

    assert_eq!(ORPHAN_READS.with(|r| r.take()), Vec::<String>::new());

    // A global the swatches read changes: only the one still shown
    // runs.
    let added = added_as_it_goes::<P>();
    assert!(c.component_event(8, EventKind::Press, &EventPayload::None));
    assert_eq!(
        texts(&c.commit().unwrap()),
        [format!("accent 0 clicks {}", added + 1)]
    );
    assert_eq!(ORPHAN_READS.with(|r| r.take()), Vec::<String>::new());

    // The rest of the subtree is released later.
    apply(&mut c, vec![Op::Release { id: 4 }, Op::Release { id: 6 }]);
    c.commit().unwrap();
    assert!(c.component_event(8, EventKind::Press, &EventPayload::None));
    assert_eq!(
        texts(&c.commit().unwrap()),
        [format!("accent 0 clicks {}", added + 2)]
    );
    assert_eq!(ORPHAN_READS.with(|r| r.take()), Vec::<String>::new());
}

/// Its children are in a component of its view's ([`ChildrenPlacer`]).
#[component]
fn NestedPlacer(props: WithChildren) -> impl IntoElement {
    view().child(view().child(children_placer().child(props.children)))
}

/// [`NestedPlacer`], but the component its children are in goes and comes
/// back at each press.
#[component]
fn FoldingPlacer(props: WithChildren) -> impl IntoElement {
    let folded = signal(false);
    view()
        .on_press(move |_: &()| folded.update(|f| *f = !*f))
        .child(when(
            move || !folded.get(),
            move || children_placer().child(props.children),
        ))
}

/// [`FoldingPlacer`] providing an accent to its children, which it keeps
/// while they are folded.
#[component]
fn FoldingTheming(props: WithChildren) -> impl IntoElement {
    let folded = signal(false);
    provide_context(signal(Accent(0)));
    view()
        .on_press(move |_: &()| folded.update(|f| *f = !*f))
        .child(when(
            move || !folded.get(),
            move || children_placer().child(props.children),
        ))
}

/// Its view's root is the component its children are in, twice.
#[component]
fn RootedPlacer(props: WithChildren) -> impl IntoElement {
    rooted_once().child(props.children)
}

#[component]
fn RootedOnce(props: WithChildren) -> impl IntoElement {
    children_placer().child(props.children)
}

/// `<P><view><Swatch/></view></P>` as nodes 2, 4 and 6, shown.
fn placed_swatch<P: Component>() -> Core<FakeEngine> {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<P>().register::<AccentSwatch>();
    c.set_components(registry);
    let mut ops = component_at::<P>(2);
    ops.push(Op::Create {
        id: 4,
        tag: Tag::View,
    });
    ops.extend(component_at::<AccentSwatch>(6));
    ops.extend([insert(4, 6), insert(2, 4), insert(ROOT_ID, 2)]);
    apply(&mut c, ops);
    assert_eq!(texts(&c.commit().unwrap()), ["accent 0 clicks 0"]);
    c
}

fn component_at<C: Component>(id: NodeId) -> Vec<Op> {
    vec![
        Op::Create { id, tag: Tag::View },
        Op::SetProp {
            id,
            prop: Prop::Component(std::any::type_name::<C>().into()),
        },
    ]
}

fn insert(parent: NodeId, child: NodeId) -> Op {
    Op::Insert {
        parent,
        child,
        before: None,
    }
}

/// Swatch 6 takes a press and shows it.
fn swatch_answers(c: &mut Core<FakeEngine>, clicks: u32, what: &str) {
    assert!(
        c.component_event(6, EventKind::Press, &EventPayload::None),
        "{what}"
    );
    assert_eq!(
        texts(&c.commit().unwrap()),
        [format!("accent 0 clicks {clicks}")],
        "{what}"
    );
}

/// JS makes a component again around content it keeps
/// (`{bar(height(), content)}` when the height changes): the components in
/// the content, moved into the new one, go on when the old one is released
/// (#7518). They read nothing of it.
#[test]
fn components_js_moves_to_another_component_outlive_the_first() {
    fn moved<P: Component>() {
        let what = std::any::type_name::<P>();
        let mut c = placed_swatch::<P>();
        let mut ops = component_at::<P>(8);
        ops.extend([
            insert(8, 4),
            insert(ROOT_ID, 8),
            Op::Remove {
                parent: ROOT_ID,
                child: 2,
            },
            Op::Release { id: 2 },
        ]);
        apply(&mut c, ops);
        c.commit().unwrap();
        swatch_answers(&mut c, 1, what);
    }
    moved::<ChildrenPlacer>();
    moved::<NestedPlacer>();
    moved::<RootedPlacer>();
}

/// [`components_js_moves_to_another_component_outlive_the_first`] where the
/// first is long gone when JS places the content again.
#[test]
fn components_js_places_again_after_theirs_went_go_on() {
    fn again<P: Component>() {
        let what = std::any::type_name::<P>();
        let mut c = placed_swatch::<P>();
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
        c.commit().unwrap();
        let mut ops = component_at::<P>(8);
        ops.extend([insert(8, 4), insert(ROOT_ID, 8)]);
        apply(&mut c, ops);
        c.commit().unwrap();
        swatch_answers(&mut c, 1, what);
    }
    again::<ChildrenPlacer>();
    again::<NestedPlacer>();
    again::<RootedPlacer>();
}

/// A view that takes away the component its children are in and makes it
/// again shows the same children, which go on.
#[test]
fn components_js_placed_go_on_in_a_component_made_again() {
    fn folded<P: Component>() {
        let mut c = placed_swatch::<P>();
        for _ in 0..2 {
            assert!(c.component_event(2, EventKind::Press, &EventPayload::None));
            c.commit().unwrap();
        }
        swatch_answers(&mut c, 1, std::any::type_name::<P>());
    }
    folded::<FoldingPlacer>();
    folded::<FoldingTheming>();
}

/// A sheet that follows drags natively and springs back when let go.
#[component]
fn Sheet(_props: FormProps) -> impl IntoElement {
    let offset = animated_value(0.0);
    let state = signal("resting");
    view()
        .bind_translate_y(&offset)
        .bind_opacity(&offset.interpolate(&[0.0, 300.0], &[1.0, 0.2]))
        .pan_values(None, Some(&offset))
        .on_pan_end(move |e: &PanEvent| {
            assert_eq!(e.value_y, Some(120.0));
            let end = offset.spring(0.0, Spring::default());
            state.set("springing");
            spawn(async move {
                let finished = end.await;
                state.set(if finished { "back" } else { "stopped" });
            });
        })
        .child(text(move || state.get()))
}

#[test]
fn animated_values_bind_animate_and_end() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Sheet>();
    c.set_components(registry);
    c.set_task_runtime(runtime.handle().clone());
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Sheet>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let animations: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Animation(op) => Some(op.clone()),
            _ => None,
        })
        .collect();
    // The value and its interpolation, in the core's id range.
    let value = match animations[0] {
        crate::animation::AnimationOp::CreateValue { node, value: 0.0 } => node,
        ref op => panic!("{op:?}"),
    };
    assert_eq!(value % 2, 1, "the core's ids are odd");
    assert!(
        matches!(animations[1], crate::animation::AnimationOp::CreateInterpolate { input, .. } if input == value)
    );
    assert_eq!(texts(&batch), ["resting"]);

    // Let go: a spring starts; its end resolves the task.
    let payload = EventPayload::Pan {
        origin: point(px(40.0), px(300.0)),
        translation: point(px(0.0), px(120.0)),
        velocity_x: 0.0,
        velocity_y: 300.0,
        value_x: None,
        value_y: Some(px(120.0)),
    };
    assert!(c.component_event(2, EventKind::PanEnd, &payload));
    let batch = c.commit().unwrap();
    let animation = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Animation(crate::animation::AnimationOp::Start {
                node, animation, ..
            }) if *node == value => Some(*animation),
            _ => None,
        })
        .expect("a spring");
    assert_eq!(texts(&batch), ["springing"]);
    let mut finished = vec![
        crate::animation::Finished::new(animation, true),
        // JS's (even ids) stay for JS.
        crate::animation::Finished::new(8, true),
    ];
    c.animations_finished(&mut finished);
    assert_eq!(finished.len(), 1);
    let _guard = runtime.enter();
    assert_eq!(
        run_until(&mut c, |s| s.contains(&"back".to_owned())),
        ["back"]
    );

    // Released with the component: the value and what derives from it.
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
    let batch = [c.commit(), c.commit()];
    let released = batch
        .iter()
        .flatten()
        .flat_map(|b| &b.items)
        .filter(|i| {
            matches!(
                i,
                MountItem::Animation(crate::animation::AnimationOp::Release { .. })
            )
        })
        .count();
    assert_eq!(released, 2, "{batch:?}");
}

/// Handles made under an owner of their own, which a press disposes
/// while the view stays: the view's binding and input hold what they
/// name, so the fade goes on; the handles, shared by two listeners,
/// do nothing from then on.
#[component]
fn Outlived() -> impl IntoElement {
    let (owner, (fade, field)) =
        crate::element::create_root(|| (animated_value(1.0), element_ref()));
    let _ = fade.timing(0.0, 300.0, Easing::Linear);
    let shown = signal(String::new());
    view()
        .bind_opacity(&fade)
        .child(input().element_ref(&field))
        .child(view().on_press(move |_: &()| {
            field.focus();
            fade.set(0.5);
        }))
        .child(view().on_press(move |_: &()| {
            owner.dispose();
            fade.set(0.25);
            fade.stop();
            let _ = fade.spring(1.0, Spring::default());
            field.focus();
            let gone = fade.interpolate(&[0.0, 1.0], &[0.0, 1.0]);
            shown.set(format!("{:?} {:?}", field.node(), gone.live().is_none()));
        }))
        .child(text(move || shown.get()))
}

#[test]
fn handles_outlived_by_what_binds_them_do_nothing() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Outlived>();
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
                prop: Prop::Component(std::any::type_name::<Outlived>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let animations = |batch: &MountBatch| -> Vec<crate::animation::AnimationOp> {
        batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Animation(op) => Some(op.clone()),
                _ => None,
            })
            .collect()
    };
    let commands = |batch: &MountBatch| -> Vec<(NodeId, Command)> {
        batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Command { id, command } => Some((*id, command.clone())),
                _ => None,
            })
            .collect()
    };
    let batch = c.commit().unwrap();
    let ops = animations(&batch);
    let fade = match ops[..] {
        [
            crate::animation::AnimationOp::CreateValue { node, value: 1.0 },
            crate::animation::AnimationOp::Start { node: started, .. },
        ] if started == node => node,
        _ => panic!("{ops:?}"),
    };
    let input = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Create {
                id,
                kind: ViewKind::Input,
            } => Some(*id),
            _ => None,
        })
        .expect("an input");
    let buttons: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .collect();
    let [first, second] = buttons[..] else {
        panic!("{buttons:?}");
    };

    // The handles work while their owner lives.
    assert!(c.component_event(first, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(
        animations(&batch),
        [crate::animation::AnimationOp::Set {
            node: fade,
            value: 0.5
        }]
    );
    assert_eq!(commands(&batch), [(input, Command::Focus)]);

    // Its owner goes: the binding holds the node (no release, its fade
    // runs on); the handles do nothing and name nothing, with no panic.
    assert!(c.component_event(second, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert_eq!(animations(&batch), []);
    assert_eq!(commands(&batch), []);
    assert_eq!(texts(&batch), ["None true"]);
    assert!(c.component_event(first, EventKind::Press, &EventPayload::None));
    assert!(
        c.commit()
            .is_none_or(|b| animations(&b).is_empty() && commands(&b).is_empty())
    );

    // The node goes with the view that binds it.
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
    let released: Vec<_> = [c.commit(), c.commit()]
        .iter()
        .flatten()
        .flat_map(animations)
        .collect();
    assert_eq!(
        released,
        [crate::animation::AnimationOp::Release { node: fade }]
    );
}

/// One press derives nodes from the view's value (colors that follow
/// the appearance too); the other makes state of its own, and a task
/// that makes more.
#[component]
fn Repeated() -> impl IntoElement {
    let v = animated_value(0.0);
    let presses = signal(0);
    let colors = [AdaptiveColor {
        light: Color::BLACK.into(),
        dark: Color::TRANSPARENT.into(),
    }; 2];
    view()
        .bind_opacity(&v)
        .child(view().on_press(move |_: &()| {
            let half = v.mul(0.5);
            let _ = half.interpolate(&[0.0, 1.0], &[0.0, 1.0]);
            let _ = v.interpolate_colors(&[0.0, 1.0], &colors);
            presses.update(|n| *n += 1);
        }))
        .child(view().on_press(move |_: &()| {
            let _ = (signal(0), animated_value(1.0), element_ref(), stored(0));
            spawn(async move {
                let _ = (signal(1), animated_value(2.0));
            });
        }))
        .child(text(move || presses.get().to_string()))
}

#[test]
fn repeated_presses_do_not_grow_the_graph() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Repeated>();
    c.set_components(registry);
    let mount = |c: &mut Core<FakeEngine>, id| {
        apply(
            c,
            vec![
                Op::Create { id, tag: Tag::View },
                Op::SetProp {
                    id,
                    prop: Prop::Component(std::any::type_name::<Repeated>().into()),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
            ],
        );
        let batch = c.commit().unwrap();
        let buttons: Vec<_> = batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
                _ => None,
            })
            .collect();
        [buttons[0], buttons[1]]
    };
    let unmount = |c: &mut Core<FakeEngine>, id| {
        apply(
            c,
            vec![
                Op::Remove {
                    parent: ROOT_ID,
                    child: id,
                },
                Op::Release { id },
            ],
        );
        let _ = (c.commit(), c.commit());
    };
    let press = |c: &mut Core<FakeEngine>, button| {
        assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
        c.run_component_tasks();
        let _ = c.commit();
    };
    let slots = |c: &Core<FakeEngine>| c.components.runtime.slots_in_use();
    // What the surface makes once (its environment, the theme) first.
    let _ = mount(&mut c, 2);
    unmount(&mut c, 2);
    let empty = slots(&c);

    let [derive, make] = mount(&mut c, 4);
    for _ in 0..5 {
        press(&mut c, derive);
    }
    let derived = slots(&c);
    for _ in 0..500 {
        press(&mut c, derive);
    }
    assert_eq!(slots(&c), derived, "deriving again adds nothing");

    // State a press makes is the component's: it goes with it.
    for _ in 0..50 {
        press(&mut c, make);
    }
    assert!(slots(&c) > derived);
    unmount(&mut c, 4);
    assert_eq!(slots(&c), empty, "released with the component");
}

/// A press disposes the branch its view is in (as what closes it does,
/// unbatched), then makes state and a task.
#[component]
fn SelfClosing() -> impl IntoElement {
    let open = signal(true);
    view().child(when(open, move || {
        view().on_press(move |_: &()| {
            Owner::current().dispose();
            let _ = (signal(5), animated_value(1.0), element_ref());
            spawn(async {});
        })
    }))
}

#[test]
fn a_listener_closing_its_own_view_leaves_nothing() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<SelfClosing>();
    c.set_components(registry);
    let mount = |c: &mut Core<FakeEngine>, id| {
        apply(
            c,
            vec![
                Op::Create { id, tag: Tag::View },
                Op::SetProp {
                    id,
                    prop: Prop::Component(std::any::type_name::<SelfClosing>().into()),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
            ],
        );
        let batch = c.commit().unwrap();
        batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
                _ => None,
            })
            .unwrap()
    };
    let unmount = |c: &mut Core<FakeEngine>, id| {
        apply(
            c,
            vec![
                Op::Remove {
                    parent: ROOT_ID,
                    child: id,
                },
                Op::Release { id },
            ],
        );
        let _ = (c.commit(), c.commit());
    };
    let _ = mount(&mut c, 2);
    unmount(&mut c, 2);
    let empty = c.components.runtime.slots_in_use();
    let button = mount(&mut c, 4);
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    c.run_component_tasks();
    let _ = c.commit();
    unmount(&mut c, 4);
    assert_eq!(c.components.runtime.slots_in_use(), empty);
}

/// Its own rows indexing its data; a press clears the data. Its errors
/// show as a text.
#[component]
fn Clearable() -> impl IntoElement {
    let rows = signal((0..3).map(|i| format!("row {i}")).collect::<Vec<_>>());
    view()
        .flex_1()
        .child(
            view()
                .h(px(20.0))
                .on_press(move |_: &()| rows.set(Vec::new())),
        )
        .child(catch_error(
            move || {
                list(
                    move || rows.with(Vec::len),
                    move |at| {
                        view()
                            .h(px(40.0))
                            .child(text(move || rows.with(|r| r[at.index()].clone())))
                    },
                )
                .estimated_item_size(px(40.0))
                .flex_1()
            },
            |e, _| text(format!("failed: {}", e.message)),
        ))
}

#[test]
fn virtual_lists_drop_rows_that_are_gone() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Clearable>(|| ()));
    let batch = c.commit().unwrap();
    assert!(
        texts(&batch).contains(&"row 2".to_owned()),
        "{:?}",
        texts(&batch)
    );
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    // The cells of rows that are gone render nothing until the list
    // binds them again, never a row past the end.
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    let mut shown = Vec::new();
    for _ in 0..3 {
        if let Some(batch) = c.commit() {
            shown.extend(texts(&batch));
        }
    }
    assert!(shown.iter().all(|t| !t.starts_with("failed")), "{shown:?}");
}

// A list of wrapping texts beside a panel shown while `narrow`; a
// press toggles the panel inside `animate_layout` when `animated`.
thread_local! {
    static PANEL: Cell<(bool, bool)> = const { Cell::new((false, false)) };
}

#[component]
fn ListBesidePanel() -> impl IntoElement {
    let (animated, narrow) = PANEL.with(Cell::get);
    let narrow = signal(narrow);
    view()
        .flex_1()
        .child(view().h(px(20.0)).on_press(move |_: &()| {
            if animated {
                animate_layout(crate::LayoutAnimation {
                    create: Some(crate::LayoutTransition::new(
                        crate::LayoutCurve::EaseOut,
                        150.0,
                    )),
                    update: Some(crate::LayoutTransition::new(
                        crate::LayoutCurve::EaseInEaseOut,
                        220.0,
                    )),
                    delete: Some(crate::LayoutTransition::new(
                        crate::LayoutCurve::EaseOut,
                        150.0,
                    )),
                });
            }
            narrow.update(|n| *n = !*n);
        }))
        .child(
            view()
                .flex_row()
                .flex_1()
                .child(
                    list(6, move |at| {
                        // 160, 320 and 480 points of text at 8 a char.
                        text("x".repeat(20 * (at.index() % 3 + 1)))
                    })
                    .keys(|| 0..6)
                    .estimated_item_size(px(64.0))
                    .flex_1(),
                )
                .child(when(move || narrow.get(), || view().w(px(160.0)))),
        )
}

/// The frames of the texts shown, by length, once commits settle,
/// after a press on the button when `press`.
fn text_frames(c: &mut Core<FakeEngine>, press: bool) -> Vec<(usize, Bounds<Points>)> {
    let mut frames = std::collections::HashMap::new();
    let mut texts = std::collections::HashMap::new();
    let mut button_id = None;
    let mut take = |batch: MountBatch, button_id: &mut Option<NodeId>| {
        for item in batch.items {
            match item {
                MountItem::Frame { id, frame } => {
                    frames.insert(id, frame);
                }
                MountItem::Text { id, text, .. } => {
                    texts.insert(id, text.text.chars().count());
                }
                MountItem::Events { id, events } if events.contains(EventKind::Press) => {
                    *button_id = Some(id);
                }
                _ => {}
            }
        }
    };
    for _ in 0..4 {
        if let Some(batch) = c.commit() {
            take(batch, &mut button_id);
        }
    }
    if press && let Some(id) = button_id {
        assert!(c.component_event(id, EventKind::Press, &EventPayload::None));
        for _ in 0..4 {
            if let Some(batch) = c.commit() {
                take(batch, &mut button_id);
            }
        }
    }
    let mut out: Vec<_> = texts
        .into_iter()
        .filter_map(|(id, chars)| Some((chars, *frames.get(&id)?)))
        .collect();
    out.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.origin.y.0.total_cmp(&b.1.origin.y.0))
    });
    out
}

/// #1830: a list narrowed inside `animate_layout` measures its rows at
/// the new width, as it does without the animation.
#[test]
fn a_list_narrowed_inside_a_layout_animation_measures_its_rows_again() {
    for animated in [false, true] {
        let mut c = core();
        PANEL.with(|p| p.set((animated, false)));
        c.mount_root(&crate::element::Root::new::<ListBesidePanel>(|| ()));
        let toggled = text_frames(&mut c, true);
        let mut fresh = core();
        PANEL.with(|p| p.set((false, true)));
        fresh.mount_root(&crate::element::Root::new::<ListBesidePanel>(|| ()));
        let expected = text_frames(&mut fresh, false);
        assert!(!expected.is_empty());
        for (chars, frame) in &expected {
            // 160 points wide: one line per 20 characters.
            assert_eq!(
                frame.size.height.0,
                (*chars / 20) as f32 * 16.0,
                "{expected:?}"
            );
        }
        let heights = |f: &[(usize, Bounds<Points>)]| {
            f.iter()
                .map(|(n, b)| (*n, b.size.height.0))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            heights(&toggled),
            heights(&expected),
            "animated: {animated}"
        );
    }
}

/// A long list of its own rows: row 1 holds a field, row 2 a menu (an
/// overlay) while it is open; a press closes the menu.
#[component]
fn RowsWithFieldAndMenu() -> impl IntoElement {
    let menu = signal(true);
    view()
        .flex_1()
        .child(view().h(px(20.0)).on_press(move |_: &()| menu.set(false)))
        .child(
            list(500, move |at| {
                view()
                    .h(px(40.0))
                    .child(text(move || format!("row {}", at.index())))
                    .child(when(
                        move || at.index() == 1,
                        || view().focusable(true).child(text("field")),
                    ))
                    .child(when(
                        move || at.index() == 2 && menu.get(),
                        || overlay().child(text("menu")),
                    ))
            })
            .estimated_item_size(px(40.0))
            .flex_1(),
        )
}

/// A row holding the keyboard focus or an open overlay stays rendered
/// while the list scrolls far away: recycled, its field would lose the
/// focus and its menu close. Once they are gone, the row is recycled.
#[test]
fn virtual_lists_keep_rows_with_the_focus_or_an_open_overlay() {
    use crate::tailwind::state::FOCUSED;
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<RowsWithFieldAndMenu>(|| ()));
    let batch = c.commit().unwrap();
    let list = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Create { id, kind } if *kind == ViewKind::Scroll => Some(*id),
            _ => None,
        })
        .expect("a list");
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    let text_node = |content: &str| {
        batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Text { id, text, .. } if text.text == content => Some(*id),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no text {content:?}"))
    };
    let field = {
        let key = c.key(text_node("field")).unwrap();
        c.nodes[c.nodes[key as usize].parent as usize].id
    };
    let menu = text_node("menu");
    c.set_states(field, FOCUSED);
    let _ = c.commit();
    let bound = |c: &Core<FakeEngine>, row: u32| {
        let key = c.key(list).unwrap();
        let list = c.nodes[key as usize].list.as_ref().unwrap();
        list.slots.iter().any(|s| s.index == Some(row))
    };
    let scroll = |c: &mut Core<FakeEngine>, y: f32, applied| {
        c.set_scroll_offset(list, point(px(0.0), px(y)), applied);
        for _ in 0..3 {
            let _ = c.commit();
        }
    };
    scroll(&mut c, 4000.0, 1);
    scroll(&mut c, 12000.0, 2);
    assert!(
        bound(&c, 1) && c.key(field).is_ok(),
        "the focused row stays"
    );
    assert!(
        bound(&c, 2) && c.key(menu).is_ok(),
        "the row with the open menu stays"
    );
    // The focus leaves and the menu closes: the rows go.
    c.set_states(field, 0);
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    let _ = c.commit();
    scroll(&mut c, 16000.0, 3);
    assert!(!bound(&c, 1) && !bound(&c, 2));
}

/// A long list of keyed rows, each a stop of Tab; a press moves row 10
/// to the third place, another moves row 3 past the rendered rows.
#[component]
fn MovingRows() -> impl IntoElement {
    let rows = signal((0..100).map(|i| format!("r{i}")).collect::<Vec<_>>());
    let move_row = move |from: usize, to: usize| {
        move |_: &()| {
            rows.update(|r| {
                let row = r.remove(from);
                r.insert(to, row);
            })
        }
    };
    view()
        .flex_1()
        .child(view().h(px(20.0)).label("up").on_press(move_row(10, 2)))
        .child(view().h(px(20.0)).label("down").on_press(move_row(3, 90)))
        .child(
            list(
                move || rows.with(Vec::len),
                move |at| {
                    view()
                        .h(px(40.0))
                        .focusable(true)
                        .child(text(move || rows.with(|r| r[at.index()].clone())))
                },
            )
            .keys(move || rows.get())
            .estimated_item_size(px(40.0))
            .flex_1(),
        )
}

/// A keyed row that moves keeps its cell, and so do the rows it passes:
/// nothing is made or drawn again, only placed, and the focus in a row
/// that moved stays where it is.
#[test]
fn virtual_lists_move_keyed_rows_with_their_cells() {
    use crate::tailwind::state::FOCUSED;
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<MovingRows>(|| ()));
    let batch = c.commit().unwrap();
    let text_node = |content: &str| {
        batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Text { id, text, .. } if text.text == content => Some(*id),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no text {content:?}"))
    };
    let row = |c: &Core<FakeEngine>, text: NodeId| {
        let key = c.key(text).unwrap();
        c.nodes[c.nodes[key as usize].parent as usize].id
    };
    let buttons: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .collect();
    let press = |c: &mut Core<FakeEngine>, label: &str| {
        let button = buttons[usize::from(label == "down")];
        assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
        let mut batches = Vec::new();
        while let Some(batch) = c.commit() {
            batches.push(batch);
        }
        batches
    };
    let (moved, passed) = (text_node("r10"), text_node("r5"));
    let focused = row(&c, passed);
    c.set_states(focused, FOCUSED);
    let _ = c.commit();
    for label in ["up", "down"] {
        let batches = press(&mut c, label);
        let items: Vec<&MountItem> = batches.iter().flat_map(|b| &b.items).collect();
        assert!(
            !items.iter().any(|i| matches!(i, MountItem::Create { .. })),
            "{label}: {items:?}"
        );
        // Only a row coming into the window is drawn: row 3's cell,
        // moved past it, shows it.
        let drawn = items
            .iter()
            .filter(|i| matches!(i, MountItem::Text { .. }))
            .count();
        assert_eq!(drawn, usize::from(label == "down"), "{label}: {items:?}");
        assert!(c.key(moved).is_ok() && c.key(passed).is_ok(), "{label}");
        assert_eq!(c.focus.map(|(_, id)| id), Some(focused), "{label}");
    }
}

/// A change to `ChangingRows`'s rows.
type RowsChange = fn(&mut Vec<String>);

thread_local! {
    /// How many rows `ChangingRows` starts with.
    static CHANGING_ROWS: Cell<usize> = const { Cell::new(100) };
    /// What a press does to `ChangingRows`'s rows.
    static ROWS_CHANGE: Cell<Option<RowsChange>> = const { Cell::new(None) };
}

/// Keyed rows, `r0`, `r1`, ...; a press changes them as
/// [`ROWS_CHANGE`] says.
#[component]
fn ChangingRows() -> impl IntoElement {
    let count = CHANGING_ROWS.get();
    let rows = signal((0..count).map(|i| format!("r{i}")).collect::<Vec<_>>());
    view()
        .flex_1()
        .child(view().h(px(20.0)).on_press(move |_: &()| {
            let change = ROWS_CHANGE.get().expect("a change");
            rows.update(change);
        }))
        .child(
            list(
                move || rows.with(Vec::len),
                move |at| {
                    view()
                        .h(px(40.0))
                        .child(text(move || rows.with(|r| r[at.index()].clone())))
                },
            )
            .keys(move || rows.get())
            .estimated_item_size(px(40.0))
            .flex_1(),
        )
}

/// Keyed rows, `r0`..`r5`; rows named `n...` are taller than the
/// estimate. A press replaces rows 1 and 2 with two new ones.
#[component]
fn ReplacedRows() -> impl IntoElement {
    let rows = signal((0..6).map(|i| format!("r{i}")).collect::<Vec<_>>());
    view()
        .flex_1()
        .child(view().h(px(20.0)).on_press(move |_: &()| {
            rows.update(|r| {
                r.splice(1..3, ["n1", "n2"].map(String::from));
            })
        }))
        .child(
            list(
                move || rows.with(Vec::len),
                move |at| {
                    let tall = move || {
                        rows.with(|r| r.get(at.index()).is_some_and(|r| r.starts_with('n')))
                    };
                    view()
                        .h(move || px(if tall() { 100.0 } else { 40.0 }))
                        .child(text(move || {
                            rows.with(|r| r.get(at.index()).cloned().unwrap_or_default())
                        }))
                },
            )
            .keys(move || rows.get())
            .estimated_item_size(px(40.0))
            .flex_1(),
        )
}

/// Rows replaced in place (old keys gone, new ones at their indexes):
/// a cell that takes back the new row at its index is measured in the
/// same commit, so the rows after it are placed after its real size,
/// not over it while nothing else lays the list out again.
#[test]
fn replaced_keyed_rows_are_measured_before_the_rows_after_them_are_placed() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ReplacedRows>(|| ()));
    while c.commit().is_some() {}
    let list = c
        .nodes
        .iter()
        .find(|(_, n)| n.list.is_some())
        .map(|(k, _)| k as Key)
        .expect("a list");
    let button = c
        .nodes
        .iter()
        .find(|(_, n)| n.events.contains(EventKind::Press))
        .map(|(_, n)| n.id)
        .expect("the button");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    while c.commit().is_some() {}
    let cells: Vec<(String, f32, f32)> = {
        let l = c.nodes[list as usize].list.as_ref().unwrap();
        let mut cells: Vec<(String, f32, f32)> = l
            .slots
            .iter()
            .filter(|s| s.ready().is_some())
            .map(|s| {
                let frame = c.nodes[s.cell as usize].frame;
                let text = texts_in(&c, s.cell);
                (text, frame.origin.y.0, frame.size.height.0)
            })
            .collect();
        cells.sort_by(|a, b| a.1.total_cmp(&b.1));
        cells
    };
    let names: Vec<&str> = cells.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(names, ["r0", "n1", "n2", "r3", "r4", "r5"], "{cells:?}");
    for w in cells.windows(2) {
        assert_eq!(w[0].1 + w[0].2, w[1].1, "{cells:?}");
    }
}

/// The raw texts inside cell `cell`, joined.
fn texts_in(c: &Core<FakeEngine>, cell: Key) -> String {
    let mut out = String::new();
    let mut stack = vec![cell];
    while let Some(k) = stack.pop() {
        let n = &c.nodes[k as usize];
        if n.kind == Kind::RawText {
            out.push_str(&n.text);
        }
        if let Some(r) = c.runs.values().find(|r| r.block == k) {
            out.push_str(&r.text);
        }
        stack.extend(n.children.iter().rev());
    }
    out
}

/// The rows two or more cells show at once: each row is in one cell,
/// spare cells included (which keep showing their last row).
fn rows_shown_twice(c: &Core<FakeEngine>) -> Vec<String> {
    let mut shown = std::collections::HashMap::<&str, u32>::new();
    for text in texts_shown(c) {
        if !text.is_empty() {
            *shown.entry(text).or_default() += 1;
        }
    }
    let mut twice: Vec<String> = shown
        .into_iter()
        .filter(|&(_, n)| n > 1)
        .map(|(t, _)| t.to_owned())
        .collect();
    twice.sort();
    twice
}

/// The raw texts in the tree: those with a node, and those a text block
/// shows without one (its only run).
fn texts_shown(c: &Core<FakeEngine>) -> Vec<&str> {
    c.nodes
        .iter()
        .filter(|(_, n)| n.kind == Kind::RawText)
        .map(|(_, n)| n.text.as_str())
        .chain(
            c.runs
                .values()
                .filter(|r| r.block != NO_KEY)
                .map(|r| r.text.as_str()),
        )
        .collect()
}

/// A row that goes leaves its cell spare, and the rows after it move up
/// into theirs; data replaced or cut short leaves spare cells too.
/// No row shows in two cells at any point: the spare ones show rows no
/// other cell does, or nothing, so a row's elements are found once.
#[test]
fn spare_list_cells_never_show_a_row_another_cell_shows() {
    // The window holds about 34 rows wherever it is (one more in the
    // middle, where both its edges cut a row): scrolled from the middle
    // to an end, a cell is spare.
    let cases: [(&str, usize, &[f32], RowsChange); 8] = [
        // At the end: the gone row's cell stays spare, the rows after
        // it move up into theirs.
        ("drop at the end", 100, &[2000.0, 3560.0], |r| {
            r.remove(90);
        }),
        ("drop the last", 100, &[2000.0, 3560.0], |r| {
            r.pop();
        }),
        ("drop at the start", 100, &[2000.0, 0.0], |r| {
            r.remove(3);
        }),
        ("drop two", 100, &[2000.0, 0.0], |r| {
            r.drain(3..5);
        }),
        ("replace", 100, &[2000.0, 0.0], |r| {
            *r = (0..100).map(|i| format!("s{i}")).collect();
        }),
        ("move", 100, &[2000.0, 0.0], |r| {
            let row = r.remove(30);
            r.insert(2, row);
        }),
        ("cut short", 100, &[2000.0, 0.0], |r| r.truncate(5)),
        // Every row in the window: no row comes for the gone one.
        ("short list", 10, &[], |r| {
            r.remove(3);
        }),
    ];
    let mut failures = Vec::new();
    for (name, count, scrolls, change) in cases {
        CHANGING_ROWS.set(count);
        let mut c = core();
        c.mount_root(&crate::element::Root::new::<ChangingRows>(|| ()));
        let batch = c.commit().unwrap();
        let list = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Create { id, kind } if *kind == ViewKind::Scroll => Some(*id),
                _ => None,
            })
            .expect("a list");
        let button = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
                _ => None,
            })
            .expect("a button");
        let mut check = |c: &Core<FakeEngine>, when: String| {
            let twice = rows_shown_twice(c);
            if !twice.is_empty() {
                failures.push(format!("{name}, {when}: {twice:?}"));
            }
        };
        let settle = |c: &mut Core<FakeEngine>| {
            for _ in 0..4 {
                let _ = c.commit();
            }
        };
        settle(&mut c);
        let mut applied = 0;
        for &y in scrolls {
            applied += 1;
            c.set_scroll_offset(list, point(px(0.0), px(y)), applied);
            settle(&mut c);
            check(&c, format!("scrolled to {y}"));
        }
        let mut rows: Vec<String> = (0..count).map(|i| format!("r{i}")).collect();
        change(&mut rows);
        ROWS_CHANGE.set(Some(change));
        assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
        // At every commit, not only once the list settled; the cells
        // that take the new rows are bound again, not made.
        let mut made = 0;
        for round in 0..4 {
            let batch = c.commit();
            let items = batch.iter().flat_map(|b| &b.items);
            made += items
                .filter(|i| matches!(i, MountItem::Create { .. }))
                .count();
            check(&c, format!("round {round}"));
        }
        // And as the list scrolls on.
        for y in [400.0, 1600.0, 0.0] {
            applied += 1;
            c.set_scroll_offset(list, point(px(0.0), px(y)), applied);
            settle(&mut c);
            check(&c, format!("then at {y}"));
        }
        // Two rows gone, one spare cell: the second new row takes a
        // cell whose row went, and makes its content (a view, a text).
        let allowed = if name == "drop two" { 2 } else { 0 };
        if made != allowed {
            failures.push(format!("{name}: {made} views made"));
        }
        // Back at the start, the rows in the viewport show, once each.
        let shown = texts_shown(&c);
        for row in rows.iter().take(11) {
            if !shown.contains(&row.as_str()) {
                failures.push(format!("{name}: {row} does not show"));
            }
        }
    }
    CHANGING_ROWS.set(100);
    assert_eq!(failures, Vec::<String>::new());
}

thread_local! {
    /// Every value the id memo of a `KeyedIdRows` cell took: the cell's
    /// number and the id.
    static IDS_READ: std::cell::RefCell<Vec<(u32, Option<String>)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// How many times a `KeyedIdRows` row's content was made again for
    /// the id it already showed.
    static ROWS_REMADE: Cell<u32> = const { Cell::new(0) };
    /// The `KeyedIdRows` cells made so far (their numbers).
    static ID_CELLS: Cell<u32> = const { Cell::new(0) };
    /// The rows inserted so far (their keys).
    static INSERTED: Cell<u32> = const { Cell::new(0) };
}

/// Keyed rows, `r0`, `r1`, ..., whose cells read their row's id in a
/// memo and make the row's content from it, as an app does to keep a
/// row's state with its item; a press changes the rows as
/// [`ROWS_CHANGE`] says.
#[component]
fn KeyedIdRows() -> impl IntoElement {
    let count = CHANGING_ROWS.get();
    let rows = signal((0..count).map(|i| format!("r{i}")).collect::<Vec<_>>());
    view()
        .flex_1()
        .child(view().h(px(20.0)).on_press(move |_: &()| {
            let change = ROWS_CHANGE.get().expect("a change");
            rows.update(change);
        }))
        .child(
            list(
                move || rows.with(Vec::len),
                move |at| {
                    let cell = ID_CELLS.get();
                    ID_CELLS.set(cell + 1);
                    let id = computed(move || {
                        let id = rows.with(|r| r.get(at.index()).cloned());
                        IDS_READ.with_borrow_mut(|read| read.push((cell, id.clone())));
                        id
                    });
                    let shown: std::rc::Rc<std::cell::RefCell<Option<Option<String>>>> =
                        std::rc::Rc::default();
                    view().h(px(40.0)).child(dynamic(move || {
                        let id = id.get();
                        if shown.replace(Some(id.clone())).as_ref() == Some(&id) {
                            ROWS_REMADE.set(ROWS_REMADE.get() + 1);
                        }
                        text(id.unwrap_or_default())
                    }))
                },
            )
            .keys(move || rows.get())
            .estimated_item_size(px(40.0))
            .flex_1(),
        )
}

/// A keyed list's cells read their rows at their new indices as soon as
/// the rows change: a memo of a cell's row never sees another row on
/// the way (the row now at the cell's old index), so content made from
/// it is not made again. However long the list is, and however often
/// its rows changed before.
#[test]
fn keyed_list_cells_never_read_another_row_on_the_way() {
    let changes: [(&str, RowsChange); 4] = [
        ("move to the top", |r| {
            let row = r.remove(5);
            r.insert(0, row);
        }),
        ("remove", |r| {
            r.remove(3);
        }),
        ("insert", |r| {
            let n = INSERTED.get();
            INSERTED.set(n + 1);
            r.insert(4, format!("n{n}"));
        }),
        ("reorder", |r| r[..12].reverse()),
    ];
    let mut failures = Vec::new();
    for count in [40, 2000] {
        CHANGING_ROWS.set(count);
        let mut c = core();
        c.mount_root(&crate::element::Root::new::<KeyedIdRows>(|| ()));
        let batch = c.commit().unwrap();
        let button = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
                _ => None,
            })
            .expect("a button");
        for _ in 0..4 {
            let _ = c.commit();
        }
        // The id each cell showed last.
        let mut shown = std::collections::HashMap::new();
        for (cell, id) in IDS_READ.take() {
            shown.insert(cell, id);
        }
        // The order the graph runs the memos in follows the history of
        // the rows' changes: go through the changes a few times.
        for round in 0..4 {
            for (name, change) in changes {
                IDS_READ.with_borrow_mut(Vec::clear);
                ROWS_REMADE.set(0);
                ROWS_CHANGE.set(Some(change));
                assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
                let mut made = 0;
                for _ in 0..4 {
                    let batch = c.commit();
                    made += batch
                        .iter()
                        .flat_map(|b| &b.items)
                        .filter(|i| matches!(i, MountItem::Create { .. }))
                        .count();
                }
                let case = format!("{count} rows, round {round}, {name}");
                // Each cell's memo went from the id it showed (if it
                // showed one) straight to the id it settled on: no
                // other row on the way.
                let mut taken = std::collections::HashMap::<u32, Vec<Option<String>>>::new();
                for (cell, id) in IDS_READ.take() {
                    let ids = taken.entry(cell).or_default();
                    if ids.last() != Some(&id) {
                        ids.push(id);
                    }
                }
                for (cell, ids) in taken {
                    let settled = ids.last().cloned().expect("an id");
                    let before = shown.insert(cell, settled.clone());
                    let straight = match &ids[..] {
                        [_] => true,
                        [from, _] => before.as_ref() == Some(from),
                        _ => false,
                    };
                    if !straight {
                        failures.push(format!("{case}: cell {cell} took {ids:?}"));
                    }
                }
                let remade = ROWS_REMADE.get();
                if remade != 0 {
                    failures.push(format!("{case}: {remade} rows made again"));
                }
                if matches!(name, "move to the top" | "reorder") && made != 0 {
                    failures.push(format!("{case}: {made} views made"));
                }
            }
        }
    }
    CHANGING_ROWS.set(100);
    assert_eq!(failures, Vec::<String>::new());
}

/// The cell of a keyed row that goes can be the first to read the new
/// rows (the graph runs what reads them in an order their earlier
/// changes left): reading its position lets the cell's content go, the
/// running memo with it, and nothing fails.
#[test]
fn keyed_list_cell_whose_row_goes_can_read_first() {
    let changes: [RowsChange; 2] = [|r| r.swap(0, 1), |r| drop(r.remove(0))];
    CHANGING_ROWS.set(3);
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<KeyedIdRows>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("a button");
    for _ in 0..4 {
        let _ = c.commit();
    }
    for change in changes {
        ROWS_CHANGE.set(Some(change));
        assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
        assert!(c.components.runtime.take_failures().is_empty());
        for _ in 0..4 {
            let _ = c.commit();
        }
    }
    let mut shown: Vec<&str> = texts_shown(&c)
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect();
    shown.sort();
    CHANGING_ROWS.set(100);
    assert_eq!(shown, ["r0", "r2"]);
}

/// A long list of its own rows, each a stop of Tab.
#[component]
fn FocusableRows() -> impl IntoElement {
    list(500, move |at| {
        view()
            .h(px(40.0))
            .focusable(true)
            .child(text(move || format!("item {}", at.index())))
    })
    .estimated_item_size(px(40.0))
    .flex_1()
}

/// The rows on either side of the one holding the keyboard focus stay
/// rendered with it, wherever the list scrolls: Tab and Shift+Tab find
/// the next stop in the list, not the view after it.
#[test]
fn virtual_lists_keep_the_rows_beside_the_focused_one() {
    use crate::tailwind::state::FOCUSED;
    // The focused row, the rows kept with it, rows that go. At the
    // list's start there is no row before.
    for (focused, kept, gone) in [(5, &[4, 5, 6][..], &[3, 7][..]), (0, &[0, 1], &[2])] {
        let mut c = core();
        c.mount_root(&crate::element::Root::new::<FocusableRows>(|| ()));
        let batch = c.commit().unwrap();
        let list = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Create { id, kind } if *kind == ViewKind::Scroll => Some(*id),
                _ => None,
            })
            .expect("a list");
        let content = format!("item {focused}");
        let row = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Text { id, text, .. } if text.text == content => Some(*id),
                _ => None,
            })
            .map(|id| {
                let key = c.key(id).unwrap();
                c.nodes[c.nodes[key as usize].parent as usize].id
            })
            .unwrap_or_else(|| panic!("no text {content:?}"));
        let bound = |c: &Core<FakeEngine>, row: u32| {
            let key = c.key(list).unwrap();
            let list = c.nodes[key as usize].list.as_ref().unwrap();
            list.slots.iter().any(|s| s.index == Some(row))
        };
        let scroll = |c: &mut Core<FakeEngine>, y: f32, applied| {
            c.set_scroll_offset(list, point(px(0.0), px(y)), applied);
            for _ in 0..3 {
                let _ = c.commit();
            }
        };
        c.set_states(row, FOCUSED);
        let _ = c.commit();
        scroll(&mut c, 12000.0, 1);
        for &i in kept {
            assert!(bound(&c, i), "row {i} stays with row {focused}");
        }
        for &i in gone {
            assert!(!bound(&c, i), "row {i} goes");
        }
        // The focus leaves: they go too.
        c.set_states(row, 0);
        let _ = c.commit();
        scroll(&mut c, 16000.0, 2);
        for &i in kept {
            assert!(!bound(&c, i), "row {i} goes");
        }
    }
}

/// What a branch of `ScopedRows` provides to what it makes.
#[derive(Clone)]
struct BranchContext(&'static str);

thread_local! {
    /// Whether a row of `ScopedRows` ran after its branch went.
    static RAN_AFTER_BRANCH: Cell<bool> = const { Cell::new(false) };
}

/// Its own rows in a branch that provides a context and holds a signal
/// of its own; a press closes the branch and changes what the rows read.
#[component]
fn ScopedRows() -> impl IntoElement {
    let (open, tick) = (signal(true), signal(0u32));
    view()
        .flex_1()
        .child(view().h(px(20.0)).on_press(move |_: &()| {
            batch(|| {
                tick.update(|t| *t += 1);
                open.set(false);
            })
        }))
        .child(when(open, move || {
            provide_context(BranchContext("provided"));
            let local = signal(1u32);
            list(3, move |at| {
                let label = use_context::<BranchContext>().map_or("missing", |c| c.0);
                effect(move || {
                    tick.get();
                    if local.try_get().is_none() {
                        RAN_AFTER_BRANCH.with(|r| r.set(true));
                    }
                });
                view()
                    .h(px(40.0))
                    .child(text(format!("{label} {}", at.index())))
            })
            .estimated_item_size(px(40.0))
            .flex_1()
        }))
}

#[test]
fn virtual_list_rows_belong_to_the_run_that_made_the_list() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ScopedRows>(|| ()));
    let batch = c.commit().unwrap();
    // The rows see what the branch around the list provides.
    let shown = texts(&batch);
    assert!(shown.contains(&"provided 0".to_owned()), "{shown:?}");
    assert!(!shown.iter().any(|t| t.starts_with("missing")), "{shown:?}");
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    // They go with the branch: nothing of theirs runs once it went.
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    for _ in 0..3 {
        let _ = c.commit();
    }
    assert!(!RAN_AFTER_BRANCH.with(Cell::get));
}

thread_local! {
    static REOWNED_CONTROL:
        Cell<Option<(Signal<bool>, Owner, Owner)>> = const { Cell::new(None) };
    static REOWNED_B_ROW:
        Cell<Option<Signal<u32>>> = const { Cell::new(None) };
}

#[component]
fn ReownedVirtualList() -> impl IntoElement {
    let use_b = signal(false);
    let (owner_a, list_a) = crate::element::create_root(|| {
        list(1, |_| text("A").h(px(40.0)))
            .estimated_item_size(px(40.0))
            .flex_1()
    });
    let (owner_b, list_b) = crate::element::create_root(|| {
        list(1, |_| {
            let live = signal(7u32);
            REOWNED_B_ROW.with(|r| r.set(Some(live)));
            text("B").h(px(40.0))
        })
        .estimated_item_size(px(40.0))
        .flex_1()
    });
    REOWNED_CONTROL.with(|c| c.set(Some((use_b, owner_a, owner_b))));
    // These independent roots require explicit disposal.
    cleanup(move || {
        owner_a.dispose();
        owner_b.dispose();
    });
    view().flex_1().child(dynamic(move || {
        if use_b.get() {
            list_b.clone()
        } else {
            list_a.clone()
        }
    }))
}

#[test]
fn disposing_a_lists_previous_creator_keeps_its_current_rows() {
    REOWNED_B_ROW.with(|r| r.set(None));
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ReownedVirtualList>(|| ()));
    let first = c.commit().unwrap();
    assert_eq!(texts(&first), ["A"]);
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
        .expect("the list");

    let (use_b, owner_a, owner_b) = REOWNED_CONTROL.with(Cell::get).unwrap();
    let _entered = c.components.runtime.enter();
    assert!(owner_a.is_live() && owner_b.is_live());
    use_b.set(true);
    let switched = c.commit().unwrap();
    assert_eq!(texts(&switched), ["B"]);
    // Switching creators retains the native list instead of replacing it.
    assert!(
        !switched
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id } if *id == list))
    );
    assert!(!switched.items.iter().any(|i| matches!(
        i,
        MountItem::Create {
            kind: ViewKind::Scroll,
            ..
        }
    )));
    assert!(owner_a.is_live() && owner_b.is_live());
    let row = REOWNED_B_ROW.with(Cell::get).expect("B rendered");
    assert_eq!(row.try_get(), Some(7));

    owner_a.dispose();
    assert!(owner_b.is_live(), "B's creator remains live");
    assert_eq!(
        row.try_get(),
        Some(7),
        "A's cleanup must not dispose the retained list's B row"
    );
}

#[derive(Clone, PartialEq, Props)]
struct ScopedItemsProps {
    items: Items,
}

#[component]
fn ScopedItemsHost(props: ScopedItemsProps) -> impl IntoElement {
    view().flex_1().list(
        props.items,
        |list| list.flex_1().estimated_item_size(px(40.0)),
        |row, _| row,
    )
}

#[component]
fn ScopedItemsCaller() -> impl IntoElement {
    view().flex_1().child(when(true, || {
        provide_context(BranchContext("provided"));
        ScopedItemsHost::element(ScopedItemsProps::initial())
            .flex_1()
            .items(list(1, |at| {
                let label = use_context::<BranchContext>().map_or("missing", |c| c.0);
                text(format!("{label} {}", at.index())).h(px(40.0))
            }))
    }))
}

#[test]
fn virtual_rows_passed_as_items_see_their_creators_context() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ScopedItemsCaller>(|| ()));
    let batch = c.commit().unwrap();
    assert_eq!(texts(&batch), ["provided 0"]);
}

/// A chat: its own rows in a list that follows its end; a press makes
/// the last row taller (a reply streaming in).
#[component]
fn Chat() -> impl IntoElement {
    let tall = signal(false);
    view()
        .flex_1()
        .child(
            view()
                .h(px(20.0))
                .on_press(move |_: &()| tall.update(|t| *t = !*t)),
        )
        .child(
            list(20, move |at| {
                view().h(move || {
                    px(if tall.get() && at.is_last() {
                        120.0
                    } else {
                        40.0
                    })
                })
            })
            .estimated_item_size(px(40.0))
            .follow_end(px(10.0))
            .flex_1(),
        )
}

#[test]
fn virtual_lists_follow_their_end() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Chat>(|| ()));
    let batch = c.commit().unwrap();
    let created = |kind: ViewKind| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Create { id, kind: k } if *k == kind => Some(*id),
            _ => None,
        })
    };
    let list = created(ViewKind::Scroll).expect("a list");
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    let scrolled = |batch: &MountBatch| -> f32 {
        batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::ScrollBy { id, dy, .. } if *id == list => Some(dy.0),
                _ => None,
            })
            .sum()
    };
    // At its end (20 rows of 40 in 460 points), the last row grows by
    // 80: the list scrolls with it.
    c.set_scroll_offset(list, point(px(0.0), px(800.0 - 460.0)), 0);
    assert!(c.commit().is_none(), "every row is bound already");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    assert_eq!(scrolled(&c.commit().unwrap()), 80.0);
    // Scrolled up, what is visible stays as the last row shrinks and
    // grows again.
    c.set_scroll_offset(list, point(px(0.0), px(100.0)), 1);
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    assert_eq!(scrolled(&c.commit().unwrap()), 0.0);
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    assert_eq!(scrolled(&c.commit().unwrap()), 0.0);
}

#[component]
fn ToggleFollowEndChat() -> impl IntoElement {
    let tall = signal(false);
    let follow = signal(true);
    view()
        .flex_1()
        .child(
            view()
                .h(px(20.0))
                .on_press(move |_: &()| tall.update(|t| *t = !*t)),
        )
        .child(
            view()
                .h(px(20.0))
                .on_press(move |_: &()| follow.update(|f| *f = !*f)),
        )
        .child(
            list(20, move |at| {
                view().h(move || {
                    px(if tall.get() && at.is_last() {
                        120.0
                    } else {
                        40.0
                    })
                })
            })
            .estimated_item_size(px(40.0))
            .follow_end(move || follow.get().then_some(px(10.0)))
            .flex_1(),
        )
}

#[test]
fn virtual_lists_toggle_follow_end_reactively() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ToggleFollowEndChat>(|| ()));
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
    let buttons: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .collect();
    let [grow_button, toggle_follow_button] = buttons[..] else {
        panic!("expected two buttons, got {buttons:?}");
    };
    let scrolled = |batch: &MountBatch| -> f32 {
        batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::ScrollBy { id, dy, .. } if *id == list => Some(dy.0),
                _ => None,
            })
            .sum()
    };

    // Start at the end (20 rows of 40 in 440 points).
    c.set_scroll_offset(list, point(px(0.0), px(800.0 - 440.0)), 0);
    assert!(c.commit().is_none(), "every row is bound already");

    // Disable follow_end reactively without remounting: growing the last row
    // leaves the scroll offset alone.
    assert!(c.component_event(toggle_follow_button, EventKind::Press, &EventPayload::None));
    assert!(c.commit().is_some());
    assert!(c.component_event(grow_button, EventKind::Press, &EventPayload::None));
    assert_eq!(scrolled(&c.commit().unwrap()), 0.0);

    // Shrink back, re-enable follow_end, and grow again: it follows the end.
    assert!(c.component_event(grow_button, EventKind::Press, &EventPayload::None));
    assert_eq!(scrolled(&c.commit().unwrap()), 0.0);
    assert!(c.component_event(toggle_follow_button, EventKind::Press, &EventPayload::None));
    assert!(c.commit().is_some());
    assert!(c.component_event(grow_button, EventKind::Press, &EventPayload::None));
    assert_eq!(scrolled(&c.commit().unwrap()), 80.0);
}

thread_local! {
    /// How many times `Opened` was made on this thread.
    static SETUPS: Cell<u32> = const { Cell::new(0) };
}

/// A drawer whose content (lazy children) shows while it is open.
#[derive(Clone, Copy, PartialEq, Props)]
struct DrawerProps {
    #[prop(default)]
    open: crate::element::Prop<bool>,
    #[prop(lazy)]
    children: Children,
}

#[component]
fn Drawer(props: DrawerProps) -> impl IntoElement {
    view().child(when(props.open, move || view().p_2().child(props.children)))
}

/// Content with state of its own: the how-manieth it was made.
#[component]
fn Opened() -> impl IntoElement {
    let n = SETUPS.with(|s| {
        s.set(s.get() + 1);
        s.get()
    });
    view().child(text(format!("opened {n}")))
}

/// Renders a drawer with content, opened and closed by a press.
#[component]
fn Shelf() -> impl IntoElement {
    let open = signal(false);
    view()
        .child(
            view()
                .h(px(10.0))
                .on_press(move |_: &()| open.update(|o| *o = !*o)),
        )
        .child(drawer().open(open).child(opened()))
}

#[test]
fn lazy_children_a_component_passes_are_made_while_placed() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Shelf>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    let instances = c.components.instances.len();
    assert_eq!(SETUPS.with(Cell::get), 0, "closed: not made");
    let events = js_events(&mut c);
    assert!(events.is_empty(), "nothing for JS: {events:?}");

    // Opened: made, and placed in the same commit.
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["opened 1"]);
    assert_eq!(c.components.instances.len(), instances + 1);
    // Closed: released.
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    c.commit();
    assert_eq!(c.components.instances.len(), instances);
    // Opened again: made afresh.
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["opened 2"]);
    let events = js_events(&mut c);
    assert!(events.is_empty(), "nothing for JS: {events:?}");
}

/// A drawer in a drawer, both open while one signal says so: closing
/// closes both regions in one commit.
#[component]
fn NestedShelf() -> impl IntoElement {
    let open = signal(false);
    view()
        .child(
            view()
                .h(px(10.0))
                .on_press(move |_: &()| open.update(|o| *o = !*o)),
        )
        .child(
            drawer()
                .open(open)
                .child(drawer().open(open).child(text("deep"))),
        )
}

/// The outer drawer's region goes first: the run of the view that
/// passed the inner drawer its children is disposed, with the signal
/// saying whether the inner one places them, before the inner drawer's
/// own region (closing in the same commit) says it does not any more.
#[test]
fn nested_lazy_children_close_together() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<NestedShelf>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    let instances = c.components.instances.len();
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["deep"]);
    // Both close in one commit: released, nothing written to what the
    // disposed run made.
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    c.commit();
    assert_eq!(c.components.instances.len(), instances);
    // And open again.
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    assert_eq!(texts(&c.commit().unwrap()), ["deep"]);
}

/// A lazy component forwarding its children into a nested lazy component
/// through an inner reactive region (`dynamic`).
#[derive(Clone, Copy, PartialEq, Props)]
struct WrappedDrawerProps {
    #[prop(default)]
    open: crate::element::Prop<bool>,
    #[prop(lazy)]
    children: crate::element::Prop<Children>,
}

#[component]
fn WrappedDrawer(props: WrappedDrawerProps) -> impl IntoElement {
    drawer()
        .open(props.open)
        .child(dynamic(move || props.children.get()))
}

#[test]
fn nested_region_children_reset_on_close() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<WrappedDrawer>();
    c.set_components(registry);
    let set_open = |v: bool| Op::SetProp {
        id: 2,
        prop: rust_prop::<WrappedDrawerProps>("open", Some(json!(v))),
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<WrappedDrawer>().into()),
            },
            set_open(true),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let take_children_wanted = |c: &mut Core<_>| {
        let mut events = Vec::new();
        c.take_events(&mut events);
        events.into_iter().find_map(|e| match e {
            crate::element::JsEvent::Children { host: 2, wanted } => Some(wanted),
            _ => None,
        })
    };
    c.commit();
    assert_eq!(
        take_children_wanted(&mut c),
        Some(true),
        "opening places children and requests lazy JS children"
    );
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 100,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 2,
                child: 100,
                before: None,
            },
        ],
    );
    c.commit();

    // Closing collapses the outer lazy region and releases the inner dynamic region:
    // `children_at` must reset to `Placement::None` so `wanted: false` fires and
    // reopening does not log "a view places its children once".
    apply(&mut c, vec![set_open(false)]);
    c.commit();
    assert_eq!(
        c.components.instances[&2].children_at,
        crate::core::components::Placement::None,
        "children_at cleared when nested region holding Part::Children is released"
    );
    assert_eq!(
        take_children_wanted(&mut c),
        Some(false),
        "closing notifies JS to drop lazy children"
    );
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 100,
        }],
    );
    c.commit();

    // Reopening places children cleanly again.
    apply(&mut c, vec![set_open(true)]);
    c.commit();
    assert_ne!(
        c.components.instances[&2].children_at,
        crate::core::components::Placement::None,
        "reopening places children again"
    );
    assert_eq!(
        take_children_wanted(&mut c),
        Some(true),
        "reopening requests lazy JS children again"
    );
}

/// Pastes the clipboard's text when pressed, if it holds some.
#[component]
fn Paster() -> impl IntoElement {
    let pasted = signal(String::new());
    view()
        .child(text(move || format!("pasted {}", pasted.get())))
        .child(view().h(px(10.0)).on_press(move |_: &()| {
            let (has, text) = (clipboard_has_text(), clipboard_text());
            spawn(async move {
                let value = if has.await { text.await } else { "-".into() };
                pasted.set(value);
            });
        }))
}

#[test]
fn components_read_the_clipboard() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Paster>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    let reads: Vec<_> = c
        .commit()
        .unwrap()
        .items
        .into_iter()
        .filter_map(|i| match i {
            MountItem::Command {
                id: ROOT_ID,
                command: Command::ReadClipboard { id, has_only },
            } => Some((id, has_only)),
            _ => None,
        })
        .collect();
    assert_eq!(reads, [(1, true), (2, false)]);
    // The platform answers both on the root.
    for (id, has_only) in reads {
        let mut payload = vec![
            ("id", crate::PayloadValue::Number(f64::from(id))),
            ("has", crate::PayloadValue::Bool(true)),
        ];
        if !has_only {
            payload.push(("text", crate::PayloadValue::Str("hello".into())));
        }
        assert!(c.component_event(ROOT_ID, EventKind::Clipboard, &EventPayload::Map(payload)));
    }
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("pasted h")));
    assert_eq!(shown.last().unwrap(), "pasted hello");
}

#[test]
fn a_clipboard_of_the_embedders_own_answers_in_place_of_the_platform() {
    use crate::clipboard::{ClipboardBackend, MemoryClipboard};
    let clipboard = std::sync::Arc::new(MemoryClipboard::new(Some("hello".into())));
    let mut c = core();
    c.set_clipboard(Some(clipboard.clone()));
    c.mount_root(&crate::element::Root::new::<Paster>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    // Nothing goes to the platform: the reads are answered from it.
    let items = c.commit().map(|b| b.items).unwrap_or_default();
    assert!(
        !items.iter().any(|i| matches!(
            i,
            MountItem::Command {
                command: Command::ReadClipboard { .. },
                ..
            }
        )),
        "{items:?}"
    );
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("pasted h")));
    assert_eq!(shown.last().unwrap(), "pasted hello");
    clipboard.set_text(None);
    assert_eq!(clipboard.text(), None);
}

/// Copies twice when pressed and shows what became of each write.
#[component]
fn Copier() -> impl IntoElement {
    let results = signal(String::new());
    view()
        .child(text(move || format!("copied {}", results.get())))
        .child(view().h(px(10.0)).on_press(move |_: &()| {
            let (first, second) = (
                set_clipboard_text("a"),
                set_clipboard_item(ClipboardItem {
                    text: "b".into(),
                    html: Some("<b>b</b>".into()),
                }),
            );
            spawn(async move {
                let (first, second) = (first.await, second.await);
                results.set(format!("{first:?} {second:?}"));
            });
        }))
}

fn press_copier(c: &mut Core<FakeEngine>) -> Vec<Command> {
    c.mount_root(&crate::element::Root::new::<Copier>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    c.commit()
        .map(|b| b.items)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i {
            MountItem::Command {
                id: ROOT_ID,
                command,
            } => Some(command),
            _ => None,
        })
        .collect()
}

#[test]
fn clipboard_writes_answer_requested_where_the_platform_cannot_tell() {
    let mut c = core();
    let sent = press_copier(&mut c);
    assert_eq!(sent.len(), 2, "{sent:?}");
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("copied R")));
    assert_eq!(shown.last().unwrap(), "copied Requested Requested");
}

#[test]
fn clipboard_writes_answer_what_the_platform_reports_in_order() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        clipboard_write_result: true,
        ..Default::default()
    });
    let sent = press_copier(&mut c);
    assert!(matches!(
        sent[..],
        [Command::SetClipboard(_), Command::SetClipboardItem(_)]
    ));
    for written in [true, false] {
        let payload = EventPayload::Map(vec![("written", crate::PayloadValue::Bool(written))]);
        assert!(c.component_event(ROOT_ID, EventKind::ClipboardWrite, &payload));
    }
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("copied W")));
    assert_eq!(shown.last().unwrap(), "copied Written Failed");
}

#[test]
fn clipboard_writes_to_the_embedders_clipboard_are_written() {
    let clipboard = std::sync::Arc::new(crate::clipboard::MemoryClipboard::new(None));
    let mut c = core();
    c.set_clipboard(Some(clipboard.clone()));
    let sent = press_copier(&mut c);
    assert!(sent.is_empty(), "{sent:?}");
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("copied W")));
    assert_eq!(shown.last().unwrap(), "copied Written Written");
}

/// Pastes the clipboard's image and files when pressed.
#[component]
fn ImagePaster() -> impl IntoElement {
    let pasted = signal(String::new());
    view()
        .child(text(move || format!("pasted {}", pasted.get())))
        .child(view().h(px(10.0)).on_press(move |_: &()| {
            let (has, image, files) = (clipboard_has_image(), clipboard_image(), clipboard_files());
            spawn(async move {
                let has = has.await;
                let image = image
                    .await
                    .map(|i| format!("{}x{} {}", i.size.width.0, i.size.height.0, i.url));
                let files = files.await.join(",");
                pasted.set(format!("{has} {image:?} {files}"));
            });
        }))
}

#[test]
fn components_read_images_and_files_from_the_clipboard() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ImagePaster>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    let reads: Vec<_> =
        c.commit()
            .unwrap()
            .items
            .into_iter()
            .filter_map(|i| match i {
                MountItem::Command {
                    id: ROOT_ID,
                    command:
                        command @ (Command::ReadClipboardImage { .. }
                        | Command::ReadClipboardFiles { .. }),
                } => Some(command),
                _ => None,
            })
            .collect();
    assert_eq!(
        reads,
        [
            Command::ReadClipboardImage {
                id: 1,
                has_only: true
            },
            Command::ReadClipboardImage {
                id: 2,
                has_only: false
            },
            Command::ReadClipboardFiles { id: 3 },
        ]
    );
    use crate::PayloadValue::{Bool, Number, Str};
    let answers = [
        vec![("id", Number(1.0)), ("has", Bool(true))],
        vec![
            ("id", Number(2.0)),
            ("has", Bool(true)),
            ("uri", Str("data:image/png;base64,AA==".into())),
            ("width", Number(4.0)),
            ("height", Number(3.0)),
        ],
        vec![
            ("id", Number(3.0)),
            ("has", Bool(true)),
            ("files", Str("file:///tmp/a%20b.png\nfile:///tmp/c/".into())),
        ],
    ];
    for payload in answers {
        assert!(c.component_event(ROOT_ID, EventKind::Clipboard, &EventPayload::Map(payload)));
    }
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("pasted t")));
    assert_eq!(
        shown.last().unwrap(),
        "pasted true Some(\"4x3 data:image/png;base64,AA==\") file:///tmp/a%20b.png,file:///tmp/c/"
    );
}

/// Renders a drawing offscreen when pressed (`Painter::render`).
#[component]
fn OffscreenRenderer() -> impl IntoElement {
    let shown = signal(String::new());
    view()
        .child(text(move || format!("render {}", shown.get())))
        .child(view().h(px(10.0)).on_press(move |_: &()| {
            let image = crate::element::Painter::new()
                .fill_color(crate::Color(0xff00_00ff))
                .fill_rect(0.0, 0.0, 30.0, 20.0)
                .render(
                    crate::Size::new(px(30.0), px(20.0)),
                    crate::canvas::render::RenderOptions {
                        scale: Some(2.0),
                        ..Default::default()
                    },
                );
            spawn(async move {
                shown.set(match image.await {
                    Ok(bytes) => format!("ok {}", bytes.len()),
                    Err(e) => format!("failed {}", e.code().unwrap_or("")),
                });
            });
        }))
}

fn press_offscreen_renderer(canvas_render: bool) -> (Core<FakeEngine>, Vec<Command>) {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        canvas_render,
        ..Default::default()
    });
    c.mount_root(&crate::element::Root::new::<OffscreenRenderer>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    let renders = c
        .commit()
        .map(|b| b.items)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i {
            MountItem::Command {
                id: ROOT_ID,
                command: command @ Command::RenderCanvas { .. },
            } => Some(command),
            _ => None,
        })
        .collect();
    (c, renders)
}

#[test]
fn components_render_drawings_offscreen() {
    let (mut c, renders) = press_offscreen_renderer(true);
    let [
        Command::RenderCanvas {
            id,
            drawing,
            width,
            height,
            scale,
            ..
        },
    ] = &renders[..]
    else {
        panic!("one render: {renders:?}");
    };
    assert_eq!((*width, *height, *scale), (60, 40, 2.0));
    assert!(
        drawing
            .ops
            .iter()
            .any(|op| matches!(op, crate::canvas::CanvasOp::FillRect(_)))
    );
    assert!(c.component_event(
        ROOT_ID,
        EventKind::CanvasImage,
        &EventPayload::CanvasImage {
            id: *id,
            result: Ok(vec![1, 2, 3, 4])
        },
    ));
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("render ok")));
    assert_eq!(shown.last().unwrap(), "render ok 4");
}

fn render_id(renders: &[Command]) -> u32 {
    match renders {
        [Command::RenderCanvas { id, .. }] => *id,
        _ => panic!("one render: {renders:?}"),
    }
}

#[test]
fn offscreen_renders_take_ids_unique_in_the_process() {
    // A replaced core's render may still be answered: the new core's
    // requests must not share its number.
    let (_old, old) = press_offscreen_renderer(true);
    let (mut c, renders) = press_offscreen_renderer(true);
    let (old, id) = (render_id(&old), render_id(&renders));
    assert_ne!(old, id);
    assert!(c.component_event(
        ROOT_ID,
        EventKind::CanvasImage,
        &EventPayload::CanvasImage {
            id: old,
            result: Ok(vec![9]),
        },
    ));
    assert!(c.component_event(
        ROOT_ID,
        EventKind::CanvasImage,
        &EventPayload::CanvasImage {
            id,
            result: Ok(vec![1, 2]),
        },
    ));
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("render ok")));
    assert_eq!(shown.last().unwrap(), "render ok 2");
}

#[test]
fn offscreen_renders_too_large_for_the_platform_fail_with_the_quota_code() {
    let (mut c, renders) = press_offscreen_renderer(true);
    assert!(c.component_event(
        ROOT_ID,
        EventKind::CanvasImage,
        &EventPayload::CanvasImage {
            id: render_id(&renders),
            result: Err(crate::canvas::render::RenderFailure::TooLarge(
                "over the device's bitmap limit".into()
            )),
        },
    ));
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("render failed")));
    assert_eq!(
        shown.last().unwrap(),
        "render failed ERR_NSH_QUOTA_EXCEEDED"
    );
}

#[test]
fn offscreen_renders_fail_by_their_deadline_and_drop_late_answers() {
    let (mut c, renders) = press_offscreen_renderer(true);
    let id = render_id(&renders);
    c.timeout_canvas_render(id);
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("render failed")));
    assert_eq!(shown.last().unwrap(), "render failed ETIMEDOUT");
    assert!(c.components.canvas_renders.is_empty());
    assert!(c.component_event(
        ROOT_ID,
        EventKind::CanvasImage,
        &EventPayload::CanvasImage {
            id,
            result: Ok(vec![1]),
        },
    ));
    c.run_component_tasks();
    let shown = c.commit().map(|b| texts(&b)).unwrap_or_default();
    assert!(
        !shown.iter().any(|t| t.starts_with("render ok")),
        "{shown:?}"
    );
}

#[test]
fn components_render_nothing_offscreen_where_the_platform_renders_none() {
    let (mut c, renders) = press_offscreen_renderer(false);
    assert!(renders.is_empty(), "{renders:?}");
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("render failed")));
    assert_eq!(
        shown.last().unwrap(),
        "render failed ERR_FEATURE_UNAVAILABLE_ON_PLATFORM"
    );
}

/// An offscreen render checks its images as a canvas drawing does: a
/// source the app may not load is dropped before the platform sees it,
/// one it may is rewritten to what the check granted.
#[test]
fn offscreen_renders_check_their_images() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        canvas_render: true,
        ..Default::default()
    });
    c.set_access(Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(
            &serde_json::json!({ "network": { "hosts": ["docs.example.com"] } }),
        )
        .unwrap(),
        granted: None,
    }));
    let image = |uri: &str| crate::canvas::CanvasOp::DrawImage {
        image: crate::canvas::CanvasImage { uri: uri.into() },
        source: None,
        dest: [crate::canvas::Num::Const(0.0); 4],
    };
    let (_answer, slot) = crate::element::task::Answer::new();
    c.start_canvas_render(
        crate::canvas::render::RenderRequest {
            drawing: crate::canvas::Drawing {
                ops: vec![
                    image("https://docs.example.com/a/../x.png"),
                    image("https://refused.example.com/x.png"),
                ],
                ..Default::default()
            },
            size: crate::Size::new(px(30.0), px(20.0)),
            ..Default::default()
        },
        slot,
    );
    let batch = c.commit().unwrap();
    let uris: Vec<String> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Command {
                command: Command::RenderCanvas { drawing, .. },
                ..
            } => Some(drawing),
            _ => None,
        })
        .flat_map(|d| d.ops.iter())
        .filter_map(|op| match op {
            crate::canvas::CanvasOp::DrawImage { image, .. } => Some(image.uri.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(uris, ["https://docs.example.com/x.png"]);
}

#[test]
fn components_read_images_over_the_limit_as_none() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ImagePaster>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    c.commit().unwrap();
    use crate::PayloadValue::{Bool, Number, Str};
    let limit = crate::platform::clipboard::MAX_IMAGE_BYTES;
    let answers = [
        vec![("id", Number(1.0)), ("has", Bool(true))],
        // The size of an image the platform left out.
        vec![
            ("id", Number(2.0)),
            ("has", Bool(true)),
            ("tooLarge", Number((limit + 1) as f64)),
        ],
        vec![
            ("id", Number(3.0)),
            ("has", Bool(false)),
            ("files", Str(String::new())),
        ],
    ];
    for payload in answers {
        assert!(c.component_event(ROOT_ID, EventKind::Clipboard, &EventPayload::Map(payload)));
    }
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("pasted t")));
    assert_eq!(shown.last().unwrap(), "pasted true None ");
}

#[test]
fn clipboard_images_need_the_capability() {
    let mut c = core();
    c.set_access(std::sync::Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(&serde_json::json!({})).unwrap(),
        granted: None,
    }));
    c.mount_root(&crate::element::Root::new::<ImagePaster>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    let items = c.commit().map(|b| b.items).unwrap_or_default();
    assert!(
        !items.iter().any(|i| matches!(i, MountItem::Command { .. })),
        "nothing reaches the platform"
    );
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("pasted f")));
    assert_eq!(shown.last().unwrap(), "pasted false None ");
}

/// Picks up to two photos when pressed and shows what came.
#[component]
fn PhotoPicker() -> impl IntoElement {
    let picked = signal(String::new());
    view()
        .child(text(move || format!("picked {}", picked.get())))
        .child(view().h(px(10.0)).on_press(move |_: &()| {
            let files = pick_images(crate::picker::PickRequest::new(true, 2));
            spawn(async move {
                let files = files.await;
                let shown: Vec<String> = files
                    .iter()
                    .map(|f| {
                        format!(
                            "{} {} {}x{} {}",
                            f.name,
                            f.mime,
                            f.size.width.0,
                            f.size.height.0,
                            f.data.len()
                        )
                    })
                    .collect();
                picked.set(format!("{} [{}]", files.len(), shown.join(", ")));
            });
        }))
}

/// A 3×2 PNG's header.
fn png_header() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0,
        0, 3, 0, 0, 0, 2, 8, 6, 0, 0, 0,
    ]
}

fn press_picker(c: &mut Core<FakeEngine>) -> Vec<MountItem> {
    c.mount_root(&crate::element::Root::new::<PhotoPicker>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    c.commit().map(|b| b.items).unwrap_or_default()
}

#[test]
fn picked_files_answer_the_pick() {
    let mut c = core();
    let items = press_picker(&mut c);
    let picks: Vec<_> = items
        .into_iter()
        .filter_map(|i| match i {
            MountItem::Command {
                id: ROOT_ID,
                command: Command::PickImages { id, request },
            } => Some((id, request)),
            _ => None,
        })
        .collect();
    assert_eq!(picks.len(), 1);
    let (id, request) = picks[0];
    assert_eq!(request.limit, 2);
    let file = |name: &str| crate::picker::PickedFile {
        name: name.into(),
        data: crate::ImageData::new(png_header()),
        ..Default::default()
    };
    // The platform's answer is completed (type, size, extension) and
    // cut to the request's limit.
    let files = vec![file("IMG_1"), file("b.png"), file("c.png")];
    assert!(c.component_event(
        ROOT_ID,
        EventKind::Pick,
        &EventPayload::Picked { id, files }
    ));
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("picked 2")));
    assert_eq!(
        shown.last().unwrap(),
        "picked 2 [IMG_1.png image/png 3x2 29, b.png image/png 3x2 29]"
    );
}

struct TestPicker;

impl crate::picker::PickerBackend for TestPicker {
    fn pick_images(&self, request: crate::picker::PickRequest) -> crate::picker::PickFuture {
        assert_eq!(request.limit, 2);
        Box::pin(async {
            vec![crate::picker::PickedFile::new(
                "x.png",
                "",
                crate::ImageData::new(png_header()),
            )]
        })
    }
}

#[test]
fn a_picker_of_the_embedder_answers_in_place_of_the_platform() {
    let mut c = core();
    c.set_picker(Some(std::sync::Arc::new(TestPicker)));
    let items = press_picker(&mut c);
    assert!(
        !items.iter().any(|i| matches!(i, MountItem::Command { .. })),
        "nothing reaches the platform"
    );
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("picked 1")));
    assert_eq!(shown.last().unwrap(), "picked 1 [x.png image/png 3x2 29]");
}

#[test]
fn picks_need_the_capability() {
    let mut c = core();
    c.set_access(std::sync::Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(&serde_json::json!({})).unwrap(),
        granted: None,
    }));
    let items = press_picker(&mut c);
    assert!(
        !items.iter().any(|i| matches!(i, MountItem::Command { .. })),
        "nothing reaches the platform"
    );
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("picked 0")));
    assert_eq!(shown.last().unwrap(), "picked 0 []");
}

/// Asks whether the app's settings page opens here and opens it when
/// its button is pressed; shows both answers.
#[component]
fn SettingsOpener() -> impl IntoElement {
    use crate::mobile::{app_settings_available, open_app_settings};
    let shown = signal(String::new());
    view()
        .child(text(move || format!("settings{}", shown.get())))
        .child(view().h(px(10.0)).on_press(move |_: &()| {
            let available = app_settings_available();
            let opened = open_app_settings();
            spawn(async move {
                let available = available.await;
                let opened = match opened.await {
                    Ok(opened) => opened.to_string(),
                    Err(error) => format!("{error:?}"),
                };
                shown.set(format!(" {available} {opened}"));
            });
        }))
}

/// Mounts [`SettingsOpener`] in `environment` with `capabilities`
/// declared (`None`: none), presses its button and returns the requests
/// that reached the platform.
fn press_settings_opener(
    environment: crate::element::Environment,
    capabilities: Option<serde_json::Value>,
) -> (Core<FakeEngine>, Vec<u32>) {
    let mut c = core();
    if let Some(capabilities) = capabilities {
        c.set_access(std::sync::Arc::new(crate::access::Access {
            declared: crate::access::Capabilities::from_json(&capabilities).unwrap(),
            granted: None,
        }));
    }
    c.set_environment(environment);
    c.mount_root(&crate::element::Root::new::<SettingsOpener>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    let items = c.commit().map(|b| b.items).unwrap_or_default();
    let requests = items
        .into_iter()
        .filter_map(|i| match i {
            MountItem::Command {
                id: ROOT_ID,
                command: Command::OpenAppSettings { id },
            } => Some(id),
            _ => None,
        })
        .collect();
    (c, requests)
}

#[test]
fn app_settings_fail_at_once_where_the_platform_has_none() {
    let (mut c, requests) = press_settings_opener(Default::default(), None);
    assert!(requests.is_empty(), "nothing reaches the platform");
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("settings ")));
    assert_eq!(shown.last().unwrap(), "settings false Unavailable");
}

#[test]
fn app_settings_open_on_the_platform_and_answer_what_it_reports() {
    let (mut c, requests) = press_settings_opener(
        crate::element::Environment {
            app_settings: true,
            ..Default::default()
        },
        Some(serde_json::json!({ "application": true })),
    );
    assert_eq!(requests.len(), 1, "one request reaches the platform");
    // An answer of another request settles nothing.
    let answer = |id: u32, opened: bool| {
        EventPayload::Map(vec![
            ("id", crate::PayloadValue::Number(f64::from(id))),
            ("opened", crate::PayloadValue::Bool(opened)),
        ])
    };
    assert!(c.component_event(
        ROOT_ID,
        EventKind::OpenAppSettings,
        &answer(requests[0].wrapping_add(1), false)
    ));
    c.run_component_tasks();
    assert!(c.commit().is_none_or(|b| texts(&b).is_empty()));
    assert!(c.component_event(
        ROOT_ID,
        EventKind::OpenAppSettings,
        &answer(requests[0], true)
    ));
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("settings ")));
    assert_eq!(shown.last().unwrap(), "settings true true");
}

#[test]
fn app_settings_need_the_application_capability_when_capabilities_are_declared() {
    let (mut c, requests) = press_settings_opener(
        crate::element::Environment {
            app_settings: true,
            ..Default::default()
        },
        Some(serde_json::json!({ "share": true })),
    );
    assert!(requests.is_empty(), "nothing reaches the platform");
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("settings ")));
    assert_eq!(shown.last().unwrap(), "settings false Denied");
}

/// Turns launching at login on, reads it, turns it off and reads it
/// again when its button is pressed, all asked at once; shows each
/// answer in the order it was asked.
#[component]
fn LoginSwitch() -> impl IntoElement {
    use crate::{
        desktop::LaunchAtLoginError,
        element::desktop::{launch_at_login, set_launch_at_login},
    };
    let shown = signal(String::new());
    let add = move |line: String| shown.set(format!("{} {line}", untracked(|| shown.get())));
    let said = |answer: Result<(), LaunchAtLoginError>| match answer {
        Ok(()) => "ok".to_owned(),
        Err(LaunchAtLoginError::System(e)) => {
            format!("failed-{}", crate::element::io_code(&e).unwrap_or("none"))
        }
        Err(e) => format!("{e:?}"),
    };
    view()
        .child(text(move || format!("login{}", shown.get())))
        .child(view().h(px(10.0)).on_press(move |_: &()| {
            let on = set_launch_at_login(true);
            let read = launch_at_login();
            let off = set_launch_at_login(false);
            let again = launch_at_login();
            spawn(async move {
                add(said(on.await));
                add(read.await.to_string());
                add(said(off.await));
                add(again.await.to_string());
            });
        }))
}

/// The login item of a test: the calls it got, in order.
#[derive(Default)]
struct FakeLoginItem {
    calls: std::sync::Mutex<Vec<Option<bool>>>,
    enabled: std::sync::Mutex<bool>,
    /// Changes fail as the system's refusal does.
    refuses: bool,
    /// The platform has no login item for the app (a sandbox).
    sandboxed: bool,
}

impl crate::desktop::LoginItemBackend for FakeLoginItem {
    fn status(&self) -> std::io::Result<crate::desktop::LoginItemStatus> {
        use crate::desktop::LoginItemStatus;
        self.calls.lock().unwrap().push(None);
        Ok(if self.sandboxed {
            LoginItemStatus::Unavailable
        } else if *self.enabled.lock().unwrap() {
            LoginItemStatus::Enabled
        } else {
            LoginItemStatus::Disabled
        })
    }

    fn set(&self, enabled: bool) -> std::io::Result<crate::desktop::LoginItemStatus> {
        if self.refuses {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        // A slow registration: what was asked after it still waits.
        if enabled {
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        if !self.sandboxed {
            *self.enabled.lock().unwrap() = enabled;
        }
        self.calls.lock().unwrap().push(Some(enabled));
        self.status()
    }
}

/// Mounts [`LoginSwitch`] in `c`, presses it and gives what it showed
/// once the four answers came.
fn switch_login_item(
    c: &mut Core<FakeEngine>,
    backend: Option<std::sync::Arc<FakeLoginItem>>,
) -> String {
    c.set_login_item(backend.map(|b| b as std::sync::Arc<dyn crate::desktop::LoginItemBackend>));
    c.mount_root(&crate::element::Root::new::<LoginSwitch>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    let shown = run_until(c, |s| {
        s.last()
            .is_some_and(|t| t.starts_with("login") && t.split(' ').count() == 5)
    });
    shown.last().unwrap().clone()
}

#[test]
fn launch_at_login_needs_the_application() {
    // It acts on the application as a whole, as quit and restart do:
    // an app declaring capabilities needs `application`, and without it
    // reads that it does not launch at login and cannot change it, the
    // backend untouched.
    let declared = |caps: serde_json::Value| {
        std::sync::Arc::new(crate::access::Access {
            declared: crate::access::Capabilities::from_json(&caps).unwrap(),
            granted: None,
        })
    };
    let backend = std::sync::Arc::new(FakeLoginItem::default());
    let mut c = core();
    c.set_access(declared(serde_json::json!({})));
    let shown = switch_login_item(&mut c, Some(backend.clone()));
    assert_eq!(shown, "login Denied false Denied false");
    assert!(backend.calls.lock().unwrap().is_empty());
    let mut c = core();
    c.set_access(declared(serde_json::json!({ "application": true })));
    let shown = switch_login_item(&mut c, Some(backend.clone()));
    assert_eq!(shown, "login ok true ok false");
}

#[test]
fn without_a_backend_the_app_has_no_login_item() {
    // Reading answers `false`; changing it fails.
    let shown = switch_login_item(&mut core(), None);
    assert_eq!(shown, "login Unavailable false Unavailable false");
}

#[test]
fn the_backend_reads_and_changes_the_login_item_in_order() {
    let backend = std::sync::Arc::new(FakeLoginItem::default());
    let shown = switch_login_item(&mut core(), Some(backend.clone()));
    assert_eq!(shown, "login ok true ok false");
    // Each change reads the status after it; the slow registration ran
    // before what was asked after it.
    assert_eq!(
        *backend.calls.lock().unwrap(),
        [Some(true), None, None, Some(false), None, None]
    );
}

#[test]
fn the_systems_refusal_and_a_sandbox_reach_the_app() {
    let refuses = std::sync::Arc::new(FakeLoginItem {
        refuses: true,
        ..Default::default()
    });
    let shown = switch_login_item(&mut core(), Some(refuses));
    assert_eq!(shown, "login failed-EACCES false failed-EACCES false");
    // Where the platform has no login item for the app, a change fails
    // as without a backend.
    let sandboxed = std::sync::Arc::new(FakeLoginItem {
        sandboxed: true,
        ..Default::default()
    });
    let shown = switch_login_item(&mut core(), Some(sandboxed));
    assert_eq!(shown, "login Unavailable false Unavailable false");
}

/// Shows the later launches of the app it hears.
#[component]
fn Relaunched() -> impl IntoElement {
    let shown = signal(String::new());
    spawn(async move {
        loop {
            let launch = next_second_instance().await;
            let line = format!("{} in {}", launch.args.join(","), launch.cwd);
            shown.set(format!("{} [{line}]", untracked(|| shown.get())));
        }
    });
    view().child(text(move || format!("launches{}", shown.get())))
}

#[test]
fn later_launches_wait_for_the_app_and_come_in_order() {
    use crate::single_instance::SecondInstance;
    let mut c = core();
    let launch = |c: &mut Core<FakeEngine>, args: &[&str]| {
        let args = args.iter().map(|a| a.to_string()).collect();
        c.component_event(
            crate::ROOT_ID,
            EventKind::SecondInstance,
            &SecondInstance::new(args, "/home/u").to_payload(),
        );
    };
    // Before the app listens: kept for it.
    launch(&mut c, &["a.txt"]);
    c.mount_root(&crate::element::Root::new::<Relaunched>(|| ()));
    c.commit();
    launch(&mut c, &["--new", "b.txt"]);
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.contains("b.txt")));
    assert_eq!(
        shown.last().unwrap(),
        "launches [a.txt in /home/u] [--new,b.txt in /home/u]"
    );
    // Not a launch: dropped.
    assert!(!c.component_event(
        crate::ROOT_ID,
        EventKind::SecondInstance,
        &EventPayload::None
    ));
}

/// Adds `line` to what `shown` says.
fn say(shown: Signal<String>, line: String) {
    shown.set(format!("{} {line}", untracked(|| shown.get())));
}

/// Reports `url` as a link the system handed the app.
fn open_link(c: &mut Core<FakeEngine>, url: &str) {
    c.component_event(
        crate::ROOT_ID,
        EventKind::UrlScheme,
        &EventPayload::Map(vec![(
            crate::url_scheme::URL,
            crate::PayloadValue::Str(url.to_owned()),
        )]),
    );
}

/// Hears the app's links as long as it runs, as an app does, and once
/// more in a second task that starts after it, as a module waiting for
/// one link does.
#[component]
fn TwoLinkListeners() -> impl IntoElement {
    let shown = signal(String::new());
    spawn(async move {
        loop {
            say(shown, format!("app:{}", next_url_scheme_open().await));
        }
    });
    spawn(async move {
        say(shown, format!("once:{}", next_url_scheme_open().await));
    });
    view().child(text(move || format!("links{}", shown.get())))
}

#[test]
fn a_later_link_listener_leaves_the_earlier_listening() {
    let mut c = core();
    c.set_url_schemes(["myapp"]);
    c.mount_root(&crate::element::Root::new::<TwoLinkListeners>(|| ()));
    c.commit();
    c.run_component_tasks();
    c.commit();
    open_link(&mut c, "myapp://a");
    run_until(&mut c, |s| s.iter().any(|t| t.contains("once:")));
    open_link(&mut c, "myapp://b");
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.contains("app:myapp://b")));
    // Both heard the first; the app's listener still hears the next.
    assert_eq!(
        shown.last().unwrap(),
        "links app:myapp://a once:myapp://a app:myapp://b"
    );
}

/// Runs the tasks and commits for 100 ms, past the listeners' timers,
/// adding the texts shown.
fn settle(c: &mut Core<FakeEngine>, shown: &mut Vec<String>) {
    let end = std::time::Instant::now() + std::time::Duration::from_millis(100);
    while std::time::Instant::now() < end {
        run_briefly(c, shown);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// Runs the tasks and commits a few times, adding the texts shown: not
/// long enough for the listeners' timers.
fn run_briefly(c: &mut Core<FakeEngine>, shown: &mut Vec<String>) {
    for _ in 0..5 {
        c.run_component_tasks();
        if let Some(batch) = c.commit() {
            shown.extend(texts(&batch));
        }
    }
}

/// The last text shown that starts with `prefix`.
fn last_shown(shown: &[String], prefix: &str) -> String {
    shown
        .iter()
        .rfind(|t| t.starts_with(prefix))
        .cloned()
        .unwrap_or_default()
}

/// The node that takes presses.
fn pressable(items: &[MountItem]) -> NodeId {
    items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .unwrap()
}

/// Two listeners hearing the app's links as long as it runs, as the TS
/// runtime's and a Rust module's, each taking a while over a link; a
/// press starts a third.
#[component]
fn LinkLoops() -> impl IntoElement {
    let a = signal(String::new());
    let b = signal(String::new());
    let c = signal(String::new());
    let listen = move |heard: Signal<String>| {
        spawn(async move {
            loop {
                say(heard, next_url_scheme_open().await);
                timer(std::time::Duration::from_millis(20)).await;
            }
        });
    };
    listen(a);
    listen(b);
    view()
        .child(text(move || format!("a:{}", a.get())))
        .child(text(move || format!("b:{}", b.get())))
        .child(text(move || format!("c:{}", c.get())))
        .child(view().h(px(10.0)).on_press(move |_: &()| listen(c)))
}

#[test]
fn listeners_in_a_loop_hear_every_link_of_a_burst() {
    let mut c = core();
    c.set_url_schemes(["myapp"]);
    // The link that launched the app, before anything listened.
    open_link(&mut c, "myapp://launch");
    c.mount_root(&crate::element::Root::new::<LinkLoops>(|| ()));
    let mut shown: Vec<String> = c.commit().map(|b| texts(&b)).unwrap_or_default();
    settle(&mut c, &mut shown);
    // Links in a burst, before the listeners run again.
    open_link(&mut c, "myapp://1");
    open_link(&mut c, "myapp://2");
    open_link(&mut c, "myapp://3");
    settle(&mut c, &mut shown);
    // Each loop hears the links that came while it handled the one
    // before; the one that came while nothing listened goes to the
    // first listener only.
    assert_eq!(
        [last_shown(&shown, "a:"), last_shown(&shown, "b:")],
        [
            "a: myapp://launch myapp://1 myapp://2 myapp://3",
            "b: myapp://1 myapp://2 myapp://3"
        ]
    );
}

#[test]
fn a_new_listener_does_not_hear_links_that_came_while_others_listened() {
    let mut c = core();
    c.set_url_schemes(["myapp"]);
    c.mount_root(&crate::element::Root::new::<LinkLoops>(|| ()));
    let batch = c.commit().unwrap();
    let button = pressable(&batch.items);
    let mut shown = texts(&batch);
    settle(&mut c, &mut shown);
    // The second comes while both loops handle the first: theirs, not
    // the third listener's, which starts after it and asks before they
    // ask again.
    open_link(&mut c, "myapp://1");
    run_briefly(&mut c, &mut shown);
    open_link(&mut c, "myapp://2");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    run_briefly(&mut c, &mut shown);
    settle(&mut c, &mut shown);
    open_link(&mut c, "myapp://3");
    settle(&mut c, &mut shown);
    assert_eq!(
        [
            last_shown(&shown, "a:"),
            last_shown(&shown, "b:"),
            last_shown(&shown, "c:")
        ],
        [
            "a: myapp://1 myapp://2 myapp://3",
            "b: myapp://1 myapp://2 myapp://3",
            "c: myapp://3"
        ]
    );
}

/// Hears the app's links in a loop; a second task listens once, then
/// again only after a later launch of the app.
#[component]
fn OccasionalLinkListener() -> impl IntoElement {
    let a = signal(String::new());
    let once = signal(String::new());
    spawn(async move {
        loop {
            say(a, next_url_scheme_open().await);
        }
    });
    spawn(async move {
        say(once, next_url_scheme_open().await);
        next_second_instance().await;
        say(once, next_url_scheme_open().await);
        say(once, next_url_scheme_open().await);
    });
    view()
        .child(text(move || format!("a:{}", a.get())))
        .child(text(move || format!("once:{}", once.get())))
}

#[test]
fn a_task_that_listened_hears_what_came_since_at_its_next_call() {
    use crate::single_instance::SecondInstance;
    let mut c = core();
    c.set_url_schemes(["myapp"]);
    c.mount_root(&crate::element::Root::new::<OccasionalLinkListener>(|| ()));
    let mut shown: Vec<String> = c.commit().map(|b| texts(&b)).unwrap_or_default();
    settle(&mut c, &mut shown);
    for url in ["myapp://1", "myapp://2", "myapp://3"] {
        open_link(&mut c, url);
        settle(&mut c, &mut shown);
    }
    c.component_event(
        crate::ROOT_ID,
        EventKind::SecondInstance,
        &SecondInstance::new(Vec::new(), "/").to_payload(),
    );
    settle(&mut c, &mut shown);
    // The task listens as long as it lives: its next calls get the
    // links that came since its last, which the loop handled long ago.
    assert_eq!(
        [last_shown(&shown, "a:"), last_shown(&shown, "once:")],
        [
            "a: myapp://1 myapp://2 myapp://3",
            "once: myapp://1 myapp://2 myapp://3"
        ]
    );
}

/// Hears the app's links as long as it runs; a press starts a sign-in
/// session that waits for one link of `auth`, and a second press one
/// it drops before the link comes.
#[component]
fn LinksAndSession() -> impl IntoElement {
    let shown = signal(String::new());
    let presses = std::rc::Rc::new(std::cell::Cell::new(0));
    spawn(async move {
        loop {
            say(shown, format!("app:{}", next_url_scheme_open().await));
        }
    });
    view()
        .child(text(move || format!("links{}", shown.get())))
        .child(view().h(px(10.0)).on_press(move |_: &()| {
            presses.set(presses.get() + 1);
            if presses.get() == 1 {
                spawn(async move {
                    say(shown, "waits".into());
                    let callback = next_url_scheme_open_for("Auth");
                    say(shown, format!("session:{}", callback.await));
                });
            } else {
                spawn(async move {
                    drop(next_url_scheme_open_for("auth"));
                    say(shown, "gave-up".into());
                });
            }
        }))
}

#[test]
fn a_wait_for_a_scheme_takes_its_link_and_leaves_the_app_listening() {
    let mut c = core();
    c.set_url_schemes(["myapp", "auth"]);
    // Came before the session: the app's.
    open_link(&mut c, "auth://early");
    c.mount_root(&crate::element::Root::new::<LinksAndSession>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .unwrap();
    run_until(&mut c, |s| s.iter().any(|t| t.contains("app:auth://early")));
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    run_until(&mut c, |s| s.iter().any(|t| t.contains("waits")));
    open_link(&mut c, "myapp://orders/1");
    open_link(&mut c, "AUTH://cb?code=1");
    open_link(&mut c, "myapp://orders/2");
    open_link(&mut c, "auth://after");
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.contains("app:auth://after")));
    // The session took its callback alone; the app heard the rest, the
    // scheme's links after the session ended included.
    assert_eq!(
        shown.last().unwrap(),
        "links app:auth://early waits app:myapp://orders/1 session:AUTH://cb?code=1 \
             app:myapp://orders/2 app:auth://after"
    );
    // The callback is not the app's address.
    assert_eq!(c.app_url_cell().get().as_deref(), Some("auth://after"));
    // A session that gave up takes nothing.
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    run_until(&mut c, |s| s.iter().any(|t| t.contains("gave-up")));
    open_link(&mut c, "auth://late");
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.contains("app:auth://late")));
    assert!(shown.last().unwrap().ends_with("gave-up app:auth://late"));
}

/// Waits for a link and drops the wait before it comes (as the losing
/// branch of a `select!`), then, on a press, listens.
#[component]
fn DroppedLinkWait() -> impl IntoElement {
    let shown = signal(String::new());
    spawn(async move {
        drop(next_url_scheme_open());
        say(shown, "dropped".into());
    });
    view()
        .child(text(move || format!("links{}", shown.get())))
        .child(view().h(px(10.0)).on_press(move |_: &()| {
            spawn(async move {
                say(shown, format!("heard:{}", next_url_scheme_open().await));
            });
        }))
}

#[test]
fn a_dropped_link_wait_leaves_the_link_for_the_next_listener() {
    let mut c = core();
    c.set_url_schemes(["myapp"]);
    c.mount_root(&crate::element::Root::new::<DroppedLinkWait>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .unwrap();
    c.run_component_tasks();
    c.commit();
    // Nothing listens: kept for the next listener, not given to the
    // dropped wait.
    open_link(&mut c, "myapp://kept");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.contains("heard:")));
    assert_eq!(shown.last().unwrap(), "links dropped heard:myapp://kept");
}

/// Asks for the permission, shows a notification and sets the badge when
/// its button is pressed; shows the answers and the presses.
#[component]
fn Notifier() -> impl IntoElement {
    let shown = signal(String::new());
    let add = move |line: String| shown.set(format!("{} {line}", untracked(|| shown.get())));
    spawn(async move {
        loop {
            let press = next_notification_press().await;
            let action = press.action.map_or_else(String::new, |a| format!("/{a}"));
            add(format!("pressed {}{action}", press.id));
        }
    });
    view()
        .child(text(move || format!("said{}", shown.get())))
        .child(view().h(px(10.0)).on_press(move |_: &()| {
            set_badge(3);
            close_notification("a");
            close_all_notifications();
            spawn(async move {
                let permission = request_notification_permission().await;
                add(permission.as_str().to_owned());
                let shown = show_notification(crate::notifications::Notification::new(
                    "a", "Title", "Body",
                ))
                .await;
                add(format!("shown {shown}"));
            });
        }))
}

/// Mounts [`Notifier`] and presses its button: the commands sent.
fn notify(c: &mut Core<FakeEngine>) -> Vec<crate::notifications::NotificationCommand> {
    c.mount_root(&crate::element::Root::new::<Notifier>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .unwrap();
    let mut commands = notification_commands(&batch.items);
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    commands.extend(notification_commands(
        &c.commit().map(|b| b.items).unwrap_or_default(),
    ));
    commands
}

/// Runs the tasks: the commands they and what came before them sent.
fn tasks_commands(c: &mut Core<FakeEngine>) -> Vec<crate::notifications::NotificationCommand> {
    c.run_component_tasks();
    notification_commands(&c.commit().map(|b| b.items).unwrap_or_default())
}

fn notification_commands(items: &[MountItem]) -> Vec<crate::notifications::NotificationCommand> {
    items
        .iter()
        .filter_map(|i| match i {
            MountItem::Command {
                id: ROOT_ID,
                command: Command::Notification(command),
            } => Some(command.clone()),
            _ => None,
        })
        .collect()
}

fn notification_event(c: &mut Core<FakeEngine>, fields: Vec<(&'static str, PayloadValue)>) {
    assert!(c.component_event(ROOT_ID, EventKind::Notification, &EventPayload::Map(fields)));
}

#[test]
fn notifications_go_through_the_platform() {
    use crate::notifications::{NotificationCommand as N, NotificationEvent as Field};
    let mut c = core();
    c.set_environment(crate::element::Environment {
        notifications: true,
        ..Default::default()
    });
    let mut commands = notify(&mut c);
    commands.extend(tasks_commands(&mut c));
    assert_eq!(
        commands[..],
        [
            N::SetBadge(3),
            N::Close("a".into()),
            N::CloseAll,
            N::Listen,
            N::Permission { id: 0, ask: true }
        ]
    );
    notification_event(
        &mut c,
        vec![
            (Field::ID, PayloadValue::Number(0.0)),
            (Field::PERMISSION, PayloadValue::Str("granted".into())),
        ],
    );
    let commands = tasks_commands(&mut c);
    let [
        N::Show {
            id: 1,
            notification,
        },
    ] = &commands[..]
    else {
        panic!("one notification: {commands:?}");
    };
    assert_eq!(
        *notification,
        crate::notifications::Notification::new("a", "Title", "Body")
    );
    notification_event(
        &mut c,
        vec![
            (Field::ID, PayloadValue::Number(1.0)),
            (Field::SHOWN, PayloadValue::Bool(true)),
        ],
    );
    run_until(&mut c, |s| s.iter().any(|t| t.contains("shown true")));
    // One after the other: the second waits for the listener to come back.
    notification_event(
        &mut c,
        vec![(Field::PRESSED, PayloadValue::Str("a".into()))],
    );
    notification_event(
        &mut c,
        vec![
            (Field::PRESSED, PayloadValue::Str("b".into())),
            (Field::ACTION, PayloadValue::Str("reply".into())),
        ],
    );
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.contains("pressed b")));
    assert_eq!(
        shown.last().unwrap(),
        "said granted shown true pressed a pressed b/reply"
    );
}

#[test]
fn notifications_answer_at_once_where_the_platform_shows_none() {
    use crate::notifications::NotificationCommand as N;
    let mut c = core();
    // The badge is the platform's to do or ignore.
    assert_eq!(notify(&mut c), vec![N::SetBadge(3)]);
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.contains("shown")));
    assert_eq!(shown.last().unwrap(), "said unavailable shown false");
}

#[test]
fn notifications_need_the_capability() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        notifications: true,
        ..Default::default()
    });
    c.set_access(std::sync::Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(&serde_json::json!({})).unwrap(),
        granted: None,
    }));
    assert_eq!(notify(&mut c), vec![]);
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.contains("shown")));
    assert_eq!(shown.last().unwrap(), "said unavailable shown false");
}

/// Shows whether a web view's ref gives trusted input here.
#[component]
fn WebInputCheck() -> impl IntoElement {
    let available = signal(String::from("asking"));
    spawn(async move {
        available.set(format!("web input {}", web_input_available().await));
    });
    text(move || available.get())
}

/// What [`WebInputCheck`] shows on a platform that does (`platform`)
/// or does not deliver trusted web input, with the capabilities
/// `declared` (`None`: none declared).
fn web_input_available_with(platform: bool, declared: Option<serde_json::Value>) -> String {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        web_input: platform,
        ..Default::default()
    });
    if let Some(declared) = declared {
        c.set_access(std::sync::Arc::new(crate::access::Access {
            declared: crate::access::Capabilities::from_json(&declared).unwrap(),
            granted: None,
        }));
    }
    c.mount_root(&crate::element::Root::new::<WebInputCheck>(|| ()));
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("web input")));
    shown.last().unwrap().clone()
}

/// Evaluates a script that never answers in a web view, with a short
/// timeout, and shows whether the platform evaluates and how it ended.
#[component]
fn EvaluateCheck() -> impl IntoElement {
    let shown = signal(String::from("asking"));
    let page = element_ref();
    spawn(async move {
        let available = web_evaluate_available().await;
        let options = EvaluateOptions {
            timeout: std::time::Duration::from_millis(5),
        };
        let code = match page.evaluate("new Promise(() => {})", options).await {
            Ok(evaluation) => format!("value {}", evaluation.value),
            Err(error) => error.code().unwrap_or("none").to_owned(),
        };
        shown.set(format!("evaluate {available} {code}"));
    });
    view()
        .child(web_view("about:blank").element_ref(&page))
        .child(text(move || shown.get()))
}

#[test]
fn evaluate_answers_by_its_timeout_where_the_platform_evaluates() {
    let shown = |platform: bool| {
        let mut c = core();
        c.set_environment(crate::element::Environment {
            web_evaluate: platform,
            ..Default::default()
        });
        c.mount_root(&crate::element::Root::new::<EvaluateCheck>(|| ()));
        let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("evaluate ")));
        shown.last().unwrap().clone()
    };
    assert_eq!(shown(true), "evaluate true ETIMEDOUT");
    assert_eq!(
        shown(false),
        "evaluate false ERR_FEATURE_UNAVAILABLE_ON_PLATFORM"
    );
}

#[test]
fn web_input_is_available_where_the_platform_delivers_it_and_the_app_holds_the_grant() {
    let granted = || Some(serde_json::json!({ "webview": { "hosts": [], "input": true } }));
    assert_eq!(web_input_available_with(true, granted()), "web input true");
    // The platform does not deliver it.
    assert_eq!(
        web_input_available_with(false, granted()),
        "web input false"
    );
    // Web views without `input`, or no declaration at all: not granted.
    assert_eq!(
        web_input_available_with(
            true,
            Some(serde_json::json!({ "webview": { "hosts": [] } }))
        ),
        "web input false"
    );
    assert_eq!(web_input_available_with(true, None), "web input false");
    assert_eq!(web_input_available_with(false, None), "web input false");
}

/// Shows whether a web view shows a page here.
#[component]
fn WebViewCheck() -> impl IntoElement {
    let available = signal(String::from("asking"));
    spawn(async move {
        available.set(format!("web views {}", web_view_available().await));
    });
    text(move || available.get())
}

/// What [`WebViewCheck`] shows on a platform that does (`platform`) or
/// does not show web views, with the capabilities `declared` (`None`:
/// none declared).
fn web_view_available_with(platform: bool, declared: Option<serde_json::Value>) -> String {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        web_views: platform,
        ..Default::default()
    });
    if let Some(declared) = declared {
        c.set_access(std::sync::Arc::new(crate::access::Access {
            declared: crate::access::Capabilities::from_json(&declared).unwrap(),
            granted: None,
        }));
    }
    c.mount_root(&crate::element::Root::new::<WebViewCheck>(|| ()));
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("web views")));
    shown.last().unwrap().clone()
}

#[test]
fn web_views_are_available_where_the_platform_shows_them_and_the_app_holds_the_grant() {
    assert_eq!(web_view_available_with(true, None), "web views true");
    assert_eq!(web_view_available_with(false, None), "web views false");
    let hosts = || Some(serde_json::json!({ "webview": { "hosts": [] } }));
    assert_eq!(web_view_available_with(true, hosts()), "web views true");
    assert_eq!(web_view_available_with(false, hosts()), "web views false");
    // Capabilities without `webview`: not granted.
    assert_eq!(
        web_view_available_with(true, Some(serde_json::json!({}))),
        "web views false"
    );
}

/// A web view that says when the platform shows none.
#[component]
fn UnavailableWeb() -> impl IntoElement {
    let heard = signal(String::from("waiting"));
    view().child(text(move || heard.get())).child(
        web_view("https://example.com/")
            .on_unavailable(move |message: &str| heard.set(format!("unavailable: {message}"))),
    )
}

/// What `root` ([`UnavailableWeb`]) shows once the core's events reached it,
/// on a platform that does (`platform`) or does not show web views.
fn unavailable_web_with(root: &crate::element::Root, platform: bool) -> Vec<String> {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        web_views: platform,
        ..Default::default()
    });
    c.mount_root(root);
    let mut shown = texts(&c.commit().unwrap());
    let mut events = Vec::new();
    c.take_events(&mut events);
    for event in events {
        if let crate::element::JsEvent::Event(id, kind, payload) = event {
            c.component_event(id, kind, &payload);
        }
    }
    if let Some(batch) = c.commit() {
        shown.extend(texts(&batch));
    }
    shown
}

#[test]
fn a_web_view_where_the_platform_shows_none_fails_at_once() {
    for root in [
        crate::element::Root::new::<UnavailableWeb>(|| ()),
        crate::element::Root::new::<UnavailableRootWeb>(|| ()),
    ] {
        let shown = unavailable_web_with(&root, false);
        assert!(
            shown.last().unwrap().starts_with("unavailable: "),
            "{shown:?}"
        );
        assert_eq!(unavailable_web_with(&root, true), ["waiting"]);
    }
}

thread_local! {
    /// What [`UnavailableRootWeb`] shows.
    static ROOT_WEB: Cell<Option<crate::element::Signal<String>>> = const { Cell::new(None) };
}

/// A web view as a component's root.
#[component]
fn RootWeb() -> impl IntoElement {
    let heard = ROOT_WEB.get().unwrap();
    web_view("https://example.com/")
        .on_unavailable(move |message: &str| heard.set(format!("unavailable: {message}")))
}

/// [`RootWeb`] as the root of another component.
#[component]
fn NestedRootWeb() -> impl IntoElement {
    root_web()
}

#[component]
fn UnavailableRootWeb() -> impl IntoElement {
    let heard = signal(String::from("waiting"));
    ROOT_WEB.set(Some(heard));
    view()
        .child(text(move || heard.get()))
        .child(nested_root_web())
}

/// A web view that says when its page's process ended.
#[component]
fn TerminatedWeb() -> impl IntoElement {
    let heard = signal(String::from("waiting"));
    view().child(text(move || heard.get())).child(
        web_view("https://example.com/")
            .on_unavailable(move |_: &str| heard.set("unavailable".into()))
            .on_process_terminated(move |message: &str| {
                heard.set(format!("terminated: {message}"))
            }),
    )
}

/// What [`TerminatedWeb`] shows after the platform reports `error`.
fn terminated_web_after(error: EventPayload) -> String {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<TerminatedWeb>(|| ()));
    let batch = c.commit().unwrap();
    let web = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Create { id, kind, .. } if *kind == ViewKind::WebView => Some(*id),
            _ => None,
        })
        .unwrap();
    c.component_event(web, EventKind::Error, &error);
    texts(&c.commit().unwrap()).last().unwrap().clone()
}

#[test]
fn a_web_view_hears_when_its_page_process_ended() {
    let error = |code: Option<&str>| {
        let mut fields = vec![("message", PayloadValue::Str("gone".into()))];
        if let Some(code) = code {
            fields.push(("code", PayloadValue::Str(code.into())));
        }
        EventPayload::Map(fields)
    };
    assert_eq!(
        terminated_web_after(error(Some(crate::element::codes::WEBVIEW_TERMINATED))),
        "terminated: gone"
    );
    assert_eq!(
        terminated_web_after(error(Some(crate::element::codes::UNAVAILABLE))),
        "unavailable"
    );
}

/// Shows whether the platform draws shader views, and picks a branch
/// by it as an app picks a shader or its own drawing.
#[component]
fn ShaderCheck() -> impl IntoElement {
    view()
        .child(text(move || format!("shaders {}", shaders_available())))
        .child(when(shaders_available, || text("shader")).otherwise(|| text("canvas")))
}

#[component]
fn RefusedFill() -> impl IntoElement {
    let message = signal(String::new());
    let program = crate::shader::Shader::compile(
        "fn shade(uv: vec2f) -> vec4f { return vec4f(uv, 0., 1.); }",
    )
    .unwrap();
    view()
        .child(
            shader()
                .source(program)
                .on_error(move |event: &ShaderErrorEvent| message.set(event.message.clone())),
        )
        .child(text(move || message.get()))
}

#[test]
fn a_rust_shader_listener_receives_the_refusal_message() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<RefusedFill>(|| ()));
    let (id, revision) = c
        .commit()
        .unwrap()
        .items
        .into_iter()
        .find_map(|item| match item {
            MountItem::Shader {
                id,
                layer: Some(layer),
            } => Some((id, layer.source_revision)),
            _ => None,
        })
        .unwrap();
    let payload = c.shader_pipeline_refused(id, revision).unwrap();
    assert!(c.component_event(id, EventKind::Error, &payload));
    assert_eq!(texts(&c.commit().unwrap()), ["Shader pipeline refused"]);
}

#[component]
fn ReadyEffect() -> impl IntoElement {
    let ready = signal(0);
    let program = crate::shader::Shader::compile(
        "fn shade(uv: vec2f) -> vec4f { return vec4f(uv, 0., 1.); }",
    )
    .unwrap();
    view()
        .child(
            shader()
                .source(program.clone())
                .on_ready(move |_: &()| ready.update(|n| *n += 1)),
        )
        .child(
            shader_effect()
                .source(program)
                .on_ready(move |_: &()| ready.update(|n| *n += 10)),
        )
        .child(text(move || format!("ready {}", ready.get())))
}

#[test]
fn a_shader_and_an_effect_report_their_first_frame_once_per_source() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ReadyEffect>(|| ()));
    let layers: Vec<_> = c
        .commit()
        .unwrap()
        .items
        .into_iter()
        .filter_map(|item| match item {
            MountItem::Shader {
                id,
                layer: Some(layer),
            } => Some((id, layer.source_revision)),
            _ => None,
        })
        .collect();
    assert_eq!(layers.len(), 2, "{layers:?}");
    for &(id, revision) in &layers {
        assert_ne!(revision, 0, "effects carry a revision too");
        assert_eq!(
            c.shader_first_frame(id, revision.wrapping_add(1_000_000)),
            None
        );
        let payload = c.shader_first_frame(id, revision).unwrap();
        assert!(c.component_event(id, EventKind::Ready, &payload));
        assert_eq!(c.shader_first_frame(id, revision), None, "once per source");
    }
    assert_eq!(texts(&c.commit().unwrap()), ["ready 11"]);
}

thread_local! {
    /// What the [`RootShader`]s made next draw as, and the value of the last
    /// one made.
    static ROOT_SHADER: Cell<fn() -> crate::element::ShaderView> = const { Cell::new(shader) };
    static ROOT_VALUE: Cell<Option<crate::element::Signal<u64>>> = const { Cell::new(None) };
}

/// A component whose root is a shader element.
#[component]
fn RootShader() -> impl IntoElement {
    let value = signal(0u64);
    ROOT_VALUE.set(Some(value));
    let program = crate::shader::Shader::compile(
        "fn shade(uv: vec2f) -> vec4f { return vec4f(uv, nsh.progress, 1.); }",
    )
    .unwrap();
    ROOT_SHADER.get()()
        .source(program)
        .value(move || crate::shader::TransitionKey::Number(value.get()))
}

/// [`RootShader`] in a view, and as the root of another component.
#[component]
fn RootShaderInView() -> impl IntoElement {
    view().child(root_shader())
}

#[component]
fn RootShaderAsRoot() -> impl IntoElement {
    root_shader()
}

/// Every shader element, and the role its layer has.
fn shader_elements() -> [(
    fn() -> crate::element::ShaderView,
    crate::shader::ShaderRole,
); 5] {
    use crate::shader::ShaderRole as R;
    [
        (shader, R::Fill),
        (shader_effect, R::Effect),
        (shader_transition, R::Transition),
        (screen_effect, R::Screen),
        (screen_transition, R::ScreenTransition),
    ]
}

/// The layers `batch` mounts.
fn layers(batch: &MountBatch) -> Vec<(NodeId, crate::shader::ShaderRole)> {
    batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Shader {
                id,
                layer: Some(layer),
            } => Some((*id, layer.role)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_components_root_draws_as_any_shader_element() {
    use crate::shader::ShaderRole as R;
    let roots = [
        crate::element::Root::new::<RootShader>(|| ()),
        crate::element::Root::new::<RootShaderInView>(|| ()),
        crate::element::Root::new::<RootShaderAsRoot>(|| ()),
    ];
    for (element, role) in shader_elements() {
        for (at, root) in roots.iter().enumerate() {
            ROOT_SHADER.set(element);
            let mut c = core();
            c.mount_root(root);
            let batch = c.commit().unwrap();
            let shown = layers(&batch);
            let [(id, shown)] = shown[..] else {
                panic!("{role:?} in root {at}: {shown:?}");
            };
            assert_eq!(shown, role, "root {at}");
            // Only a transition runs when its value changes.
            let value = ROOT_VALUE.get().unwrap();
            {
                let _entered = c.components.runtime.enter();
                value.set(1);
            }
            let runs = c.commit().is_some_and(|batch| {
                batch.items.iter().any(
                    |item| matches!(item, MountItem::ShaderTransition { id: at, .. } if *at == id),
                )
            });
            assert_eq!(
                runs,
                matches!(role, R::Transition | R::ScreenTransition),
                "{role:?} in root {at}"
            );
        }
    }
}

/// JS makes the host, and gives it a style: in the batch the component is
/// made in, or in one sent before, where the host stays a view with the
/// shader inside it.
#[test]
fn a_shader_root_draws_on_a_host_js_makes() {
    for (element, role) in shader_elements() {
        for sent in [false, true] {
            ROOT_SHADER.set(element);
            let mut c = core();
            let mut registry = crate::element::Registry::new();
            registry.register::<RootShader>();
            c.set_components(registry);
            apply(
                &mut c,
                vec![
                    Op::Create {
                        id: 2,
                        tag: Tag::View,
                    },
                    Op::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                ],
            );
            if sent {
                c.commit().unwrap();
            }
            apply(
                &mut c,
                vec![
                    Op::SetProp {
                        id: 2,
                        prop: Prop::Component(std::any::type_name::<RootShader>().into()),
                    },
                    style_op(
                        2,
                        &[
                            ("width", StyleValue::Number(40.0)),
                            ("height", StyleValue::Number(30.0)),
                        ],
                    ),
                ],
            );
            let batch = c.commit().unwrap();
            let shown = layers(&batch);
            let [(id, shown)] = shown[..] else {
                panic!("{role:?}, sent {sent}: {shown:?}");
            };
            assert_eq!(shown, role);
            assert_eq!(id != 2, sent, "{role:?}");
            assert_eq!(
                frame_of(&batch, 2).unwrap().size,
                size_pt(40.0, 30.0),
                "{role:?}, sent {sent}"
            );
        }
    }
}

#[test]
fn shaders_available_follows_what_the_platform_reports() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ShaderCheck>(|| ()));
    // The default environment, as headless runs have it.
    assert_eq!(texts(&c.commit().unwrap()), ["shaders true", "shader"]);
    // The platform found no GPU: what read it shows the change.
    c.set_environment(crate::element::Environment {
        shaders: false,
        ..Default::default()
    });
    assert_eq!(texts(&c.commit().unwrap()), ["shaders false", "canvas"]);
}

/// Picks Markdown files, then trashes the first one picked and opens a
/// relative path, when pressed; shows what each answered.
#[component]
fn PathActions() -> impl IntoElement {
    let shown = signal(String::new());
    view()
        .child(text(move || format!("paths {}", shown.get())))
        .child(view().h(px(10.0)).on_press(move |_: &()| {
            let picked = file_dialog()
                .filter(FileFilter::new("Markdown", [".MD", "markdown"]))
                .open_files();
            spawn(async move {
                let picked = picked.await;
                let paths = picked.as_ref().ok().cloned().unwrap_or_default();
                let trashed = match paths.first() {
                    Some(first) => Some(move_to_trash(first.clone()).await),
                    None => None,
                };
                let opened = open_path("notes.md").await;
                shown.set(format!("{picked:?} {trashed:?} {opened:?}"));
            });
        }))
}

fn press_path_actions(c: &mut Core<FakeEngine>) -> Vec<MountItem> {
    c.mount_root(&crate::element::Root::new::<PathActions>(|| ()));
    let batch = c.commit().unwrap();
    let button = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the button");
    assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
    c.commit().map(|b| b.items).unwrap_or_default()
}

fn file_requests(items: Vec<MountItem>) -> Vec<(u32, crate::file_dialog::FileRequest)> {
    items
        .into_iter()
        .filter_map(|i| match i {
            MountItem::Command {
                id: ROOT_ID,
                command: Command::FileRequest { id, request },
            } => Some((id, *request)),
            _ => None,
        })
        .collect()
}

#[test]
fn the_platform_answers_file_requests() {
    use crate::file_dialog::{FileDialog, FileFilter, FileRequest, OpenDialogKind};
    let mut c = core();
    c.set_environment(crate::element::Environment {
        file_requests: true,
        ..Default::default()
    });
    let requests = file_requests(press_path_actions(&mut c));
    // The dialog gets the extensions as it takes them.
    let expected = FileDialog::new()
        .filter(FileFilter::new("Markdown", ["md", "markdown"]))
        .into_open_dialog(OpenDialogKind::Files, true);
    assert_eq!(requests.len(), 1);
    let (pick, request) = requests.into_iter().next().unwrap();
    assert_eq!(request, FileRequest::OpenDialog(expected));
    let picked = vec![note_path("a.md"), note_path("b.md")];
    assert!(c.component_event(
        ROOT_ID,
        EventKind::FileRequest,
        &EventPayload::file_answer(pick, picked.clone())
    ));
    // The task goes on to the trash.
    let mut trash = None;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while trash.is_none() && std::time::Instant::now() < end {
        c.run_component_tasks();
        let items = c.commit().map(|b| b.items).unwrap_or_default();
        trash = file_requests(items).into_iter().next();
    }
    let (trash, request) = trash.expect("the trash request");
    assert_eq!(request, FileRequest::MoveToTrash(note_path("a.md")));
    assert!(c.component_event(
        ROOT_ID,
        EventKind::FileRequest,
        &EventPayload::file_failed(trash, "no trash on this volume")
    ));
    // A relative path never reaches the platform.
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("paths O")));
    assert_eq!(
        shown.last().unwrap(),
        &format!(
            r#"paths Ok({picked:?}) Some(Err("no trash on this volume")) Err("`notes.md` is not an absolute path")"#
        )
    );
}

/// A picked note's path, absolute where the tests run: the platform
/// refuses a rooted path without a drive on Windows.
fn note_path(name: &str) -> std::path::PathBuf {
    let notes = if cfg!(windows) { r"C:\notes" } else { "/notes" };
    std::path::Path::new(notes).join(name)
}

#[test]
fn a_cancelled_dialog_is_no_error() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        file_requests: true,
        ..Default::default()
    });
    let (pick, _) = file_requests(press_path_actions(&mut c))
        .into_iter()
        .next()
        .expect("the dialog");
    assert!(c.component_event(
        ROOT_ID,
        EventKind::FileRequest,
        &EventPayload::file_answer(pick, Vec::new())
    ));
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("paths O")));
    assert_eq!(
        shown.last().unwrap(),
        r#"paths Ok([]) None Err("`notes.md` is not an absolute path")"#
    );
}

#[test]
fn file_requests_fail_at_once_without_file_dialogs() {
    let mut c = core();
    let items = press_path_actions(&mut c);
    assert!(
        file_requests(items).is_empty(),
        "nothing reaches the platform"
    );
    let shown = run_until(&mut c, |s| s.iter().any(|t| t.starts_with("paths E")));
    assert_eq!(
        shown.last().unwrap(),
        r#"paths Err("this platform has no file dialogs, file manager or trash") None Err("this platform has no file dialogs, file manager or trash")"#
    );
}

/// Shows a fallback while a component below it failed; a press tries
/// again.
#[component]
fn Boundary(props: WithChildren) -> impl IntoElement {
    let retry = stored(None::<crate::element::Reset>);
    view()
        .on_press(move |_: &()| {
            if let Some(reset) = retry.replace(None) {
                reset.reset();
            }
        })
        .child(catch_error(
            move || props.children,
            move |e, reset| {
                retry.replace(Some(reset));
                text(format!("oops: {} ({})", e.component, e.message))
            },
        ))
}

/// Panics when pressed, and in a binding once `explode` is set.
#[derive(Clone, Copy, PartialEq, Props)]
struct FaultyProps {
    #[prop(default)]
    explode: crate::element::Prop<bool>,
}

#[component]
fn Faulty(props: FaultyProps) -> impl IntoElement {
    view()
        .on_press(|_: &()| panic!("pressed"))
        .child(text(move || {
            assert!(!props.explode.get(), "exploded");
            "fine"
        }))
}

#[test]
fn errors_of_components_go_to_the_nearest_boundary() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Boundary>().register::<Faulty>();
    c.set_components(registry);
    let host = |id, name: &str| {
        vec![
            Op::Create { id, tag: Tag::View },
            Op::SetProp {
                id,
                prop: Prop::Component(name.into()),
            },
        ]
    };
    let mut ops = host(2, std::any::type_name::<Boundary>());
    ops.push(Op::Create {
        id: 4,
        tag: Tag::View,
    });
    ops.extend(host(6, std::any::type_name::<Faulty>()));
    for (parent, child) in [(4, 6), (2, 4), (ROOT_ID, 2)] {
        ops.push(Op::Insert {
            parent,
            child,
            before: None,
        });
    }
    apply(&mut c, ops);
    assert_eq!(texts(&c.commit().unwrap()), ["fine"]);

    // A listener panics: the boundary shows its fallback.
    assert!(c.component_event(6, EventKind::Press, &EventPayload::None));
    assert_eq!(
        texts(&c.commit().unwrap()),
        [format!(
            "oops: {} (pressed)",
            std::any::type_name::<Faulty>()
        )]
    );
    // Again: the content is back.
    assert!(c.component_event(2, EventKind::Press, &EventPayload::None));
    c.commit();

    // A binding panics: the same.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 6,
            prop: rust_prop::<FaultyProps>("explode", Some(serde_json::json!(true))),
        }],
    );
    assert_eq!(
        texts(&c.commit().unwrap()),
        [format!(
            "oops: {} (exploded)",
            std::any::type_name::<Faulty>()
        )]
    );
}

/// A sentence with a link, a bold span and a badge inside it.
#[component]
fn Sentence() -> impl IntoElement {
    let taps = signal(0);
    let long = signal(false);
    view().child(
        text(move || format!("Tapped {} ", taps.get()))
            .text_size(px(16.0))
            .child(text("the link").underline().on_press(move |_: &()| {
                taps.update(|t| *t += 1);
                long.set(true);
            }))
            .child(", ")
            .child(text("bold").font_weight(FontWeight::BOLD))
            .child(when(long, || " and more"))
            .child(view().size(px(10.0)).bg(rgb(0xff0000))),
    )
}

#[test]
fn rust_texts_nest_spans_links_and_inline_views() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Sentence>(|| ()));
    let batch = c.commit().unwrap();
    let text = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
    };
    let t = text(&batch).expect("one paragraph");
    assert_eq!(t.text, "Tapped 0 the link, bold\u{fffc}");
    assert_eq!(t.attachments.len(), 1, "the view sits in the text");
    assert!(t.spans.iter().any(|s| s.style.font_weight == 700));
    let link = t.links[0];
    assert_eq!((link.start, link.end), (9, 17));
    // Only the block and the inline view have native views.
    let views = batch
        .items
        .iter()
        .filter(|i| matches!(i, MountItem::Create { .. }))
        .count();
    assert_eq!(views, 3, "the root's host, the text and the view");
    // The link takes the press; the content changes in place.
    assert!(c.component_event(link.node, EventKind::Press, &EventPayload::None));
    let t = text(&c.commit().unwrap()).expect("built again");
    // A piece added between a span and the view goes in its place.
    assert_eq!(t.text, "Tapped 1 the link, bold and more\u{fffc}");
}

/// A sentence with a link going somewhere (as `TextView` gives its
/// links their URL), a link that is only pressed, and a span with an
/// `href` that takes no presses. Each press on the second link moves
/// the first one's `href` on: another URL, then none.
#[component]
fn LinksGoingSomewhere() -> impl IntoElement {
    let presses = signal(0);
    let href = move || match presses.get() {
        0 => Some(SharedString::from("https://example.com/a")),
        1 => Some(SharedString::from("https://example.com/b")),
        _ => None,
    };
    view().child(
        text("Read ")
            .child(text("the docs").on_press(|_: &()| {}).__link_href(href))
            .child(" or ")
            .child(
                text("this")
                    .on_press(move |_: &()| presses.update(|p| *p += 1))
                    .__link_href(|| None::<SharedString>),
            )
            .child(" and ")
            .child(text("that").__link_href(|| Some(SharedString::from("/that")))),
    )
}

#[test]
fn a_links_href_is_in_its_blocks_text_as_metadata() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<LinksGoingSomewhere>(|| ()));
    let text = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
    };
    let t = text(&c.commit().unwrap()).expect("one paragraph");
    assert_eq!(t.text, "Read the docs or this and that");
    // Two links: "the docs" goes somewhere, "this" nowhere; "that"
    // takes no presses, so it is no link and its `href` is not kept.
    assert_eq!(
        t.links.iter().map(|l| (l.start, l.end)).collect::<Vec<_>>(),
        [(5, 13), (17, 21)]
    );
    assert_eq!(
        t.link_hrefs,
        [crate::LinkHref::new(0, "https://example.com/a")]
    );
    assert_eq!(t.link_href(0), Some("https://example.com/a"));
    assert_eq!(t.link_href(1), None);

    // A new `href` is metadata: the text is mounted again with it, its
    // typesetting and layout kept.
    let this = t.links[1].node;
    let prepares = c.text_engine.prepares.get();
    let layouts = c.text_engine.layouts.get();
    assert!(c.component_event(this, EventKind::Press, &EventPayload::None));
    let t = text(&c.commit().unwrap()).expect("mounted again");
    assert_eq!(
        t.link_hrefs,
        [crate::LinkHref::new(0, "https://example.com/b")]
    );
    assert_eq!(c.text_engine.prepares.get(), prepares);
    assert_eq!(c.text_engine.layouts.get(), layouts);
    // None: the link stays a link, going nowhere.
    assert!(c.component_event(this, EventKind::Press, &EventPayload::None));
    let t = text(&c.commit().unwrap()).expect("mounted again");
    assert_eq!(t.links.len(), 2);
    assert_eq!(t.link_hrefs, []);
    assert_eq!(c.text_engine.layouts.get(), layouts);
}

/// A sentence whose link has a hint (as `nsh-base` gives a link its
/// URL): an overlay inside the span.
#[component]
fn HintedLink() -> impl IntoElement {
    view().child(
        text("Read ")
            .child(
                text("the docs").on_press(|_: &()| {}).child(
                    crate::element::overlay()
                        .hint(std::time::Duration::from_millis(500))
                        .pointer_events(crate::props::PointerEvents::None)
                        .child(text("https://example.com/docs")),
                ),
            )
            .child(" today"),
    )
}

#[test]
fn a_link_of_a_text_is_its_hints_anchor_where_the_pointer_came() {
    let clock = crate::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        idiom: crate::platform::Idiom::Desktop,
        ..crate::element::Environment::default()
    });
    c.mount_root(&crate::element::Root::new::<HintedLink>(|| ()));
    let mut paragraph = None;
    for _ in 0..2 {
        if let Some(batch) = c.commit() {
            for item in &batch.items {
                if let MountItem::Text { text, .. } = item
                    && text.text.starts_with("Read")
                {
                    paragraph = Some(text.clone());
                }
            }
        }
    }
    let t = paragraph.expect("the paragraph");
    assert_eq!(t.text, "Read the docs today", "the hint is no text of it");
    let link = t.links[0];
    // The platforms tell the link when the pointer comes over its
    // characters and leaves them.
    assert!(link.events.contains(EventKind::MouseEnter));
    assert!(link.events.contains(EventKind::MouseLeave));

    let at = crate::geometry::point(px(60.0), px(8.0));
    let mouse = EventPayload::Mouse(crate::MouseEvent::new(
        crate::geometry::point(px(20.0), px(8.0)),
        at,
        crate::keymap::Modifiers::default(),
        None,
    ));
    c.component_event(link.node, EventKind::MouseEnter, &mouse);
    c.run_component_tasks();
    clock.advance_to(crate::time::now() + std::time::Duration::from_millis(500));
    c.run_component_tasks();
    let batch = c.commit().expect("the hint shows");
    assert!(
        texts(&batch)
            .iter()
            .any(|t| t == "https://example.com/docs"),
        "{:?}",
        texts(&batch)
    );
    // Below where the pointer came (the default placement), not
    // against the whole paragraph.
    let overlay = inserts(&batch)
        .into_iter()
        .find(|&(p, ..)| p == ROOT_ID)
        .map(|(_, child, _)| child)
        .expect("the hint in the root view");
    let frame = frame_of(&batch, overlay).expect("placed");
    assert!(frame.origin.y >= px(8.0), "{frame:?}");

    // Leaving the link hides it.
    c.component_event(link.node, EventKind::MouseLeave, &mouse);
    let batch = c.commit().expect("the hint hides");
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id } if *id == overlay))
    );
}

#[test]
fn a_context_menu_or_press_hides_a_links_hint() {
    let clock = crate::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        idiom: crate::platform::Idiom::Desktop,
        ..crate::element::Environment::default()
    });
    c.mount_root(&crate::element::Root::new::<HintedLink>(|| ()));
    let mut paragraph = None;
    for _ in 0..2 {
        if let Some(batch) = c.commit() {
            for item in &batch.items {
                if let MountItem::Text { text, .. } = item
                    && text.text.starts_with("Read")
                {
                    paragraph = Some(text.clone());
                }
            }
        }
    }
    let link = paragraph.expect("the paragraph").links[0];
    let at = crate::geometry::point(px(60.0), px(8.0));
    let mouse = EventPayload::Mouse(crate::MouseEvent::new(
        crate::geometry::point(px(20.0), px(8.0)),
        at,
        crate::keymap::Modifiers::default(),
        None,
    ));
    let rest = |c: &mut Core<FakeEngine>| {
        c.run_component_tasks();
        clock.advance_to(crate::time::now() + std::time::Duration::from_millis(500));
        c.run_component_tasks();
    };
    let menu = EventPayload::ContextMenu(crate::ContextMenuEvent::default());
    for kind in [EventKind::ContextMenu, EventKind::PressDown] {
        c.component_event(link.node, EventKind::MouseEnter, &mouse);
        rest(&mut c);
        let batch = c.commit().expect("the hint shows");
        let overlay = inserts(&batch)
            .into_iter()
            .find(|&(p, ..)| p == ROOT_ID)
            .map(|(_, child, _)| child)
            .expect("the hint in the root view");
        let payload = if kind == EventKind::ContextMenu {
            &menu
        } else {
            &EventPayload::None
        };
        c.component_event(link.node, kind, payload);
        let batch = c.commit().expect("the hint hides");
        assert!(
            batch
                .items
                .iter()
                .any(|i| matches!(i, MountItem::Remove { id } if *id == overlay)),
            "{kind:?}"
        );
        // Resting on there still does not bring it back.
        c.component_event(link.node, EventKind::MouseMove, &mouse);
        rest(&mut c);
        assert!(
            c.commit()
                .is_none_or(|b| !texts(&b).iter().any(|t| t == "https://example.com/docs")),
            "{kind:?}"
        );
        c.component_event(link.node, EventKind::MouseLeave, &mouse);
        c.commit();
        clock.advance_to(crate::time::now() + std::time::Duration::from_secs(5));
    }

    // A pending hint stops waiting too.
    c.component_event(link.node, EventKind::MouseEnter, &mouse);
    c.run_component_tasks();
    c.component_event(link.node, EventKind::ContextMenu, &menu);
    rest(&mut c);
    assert!(
        c.commit()
            .is_none_or(|b| !texts(&b).iter().any(|t| t == "https://example.com/docs"))
    );
}

#[test]
fn a_link_hint_shows_at_the_same_place_each_time() {
    let clock = crate::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        idiom: crate::platform::Idiom::Desktop,
        ..crate::element::Environment::default()
    });
    c.mount_root(&crate::element::Root::new::<HintedLink>(|| ()));
    let mut paragraph = None;
    for _ in 0..2 {
        if let Some(batch) = c.commit() {
            for item in &batch.items {
                if let MountItem::Text { text, .. } = item
                    && text.text.starts_with("Read")
                {
                    paragraph = Some(text.clone());
                }
            }
        }
    }
    let link = paragraph.expect("the paragraph").links[0];
    let mouse = |x: f32, y: f32| {
        EventPayload::Mouse(crate::MouseEvent::new(
            crate::geometry::point(px(x - 40.0), px(y)),
            crate::geometry::point(px(x), px(y)),
            crate::keymap::Modifiers::default(),
            None,
        ))
    };
    let rest = mouse(90.0, 12.0);
    let mut origins = Vec::new();
    // The pointer comes over the link's line at its top, then at its
    // bottom, and rests at the same point both times.
    for came in [mouse(60.0, 2.0), mouse(60.0, 15.0)] {
        c.component_event(link.node, EventKind::MouseEnter, &came);
        c.run_component_tasks();
        c.component_event(link.node, EventKind::MouseMove, &rest);
        c.run_component_tasks();
        clock.advance_to(crate::time::now() + std::time::Duration::from_millis(500));
        c.run_component_tasks();
        let batch = c.commit().expect("the hint shows");
        let overlay = inserts(&batch)
            .into_iter()
            .find(|&(p, ..)| p == ROOT_ID)
            .map(|(_, child, _)| child)
            .expect("the hint in the root view");
        if let Some(frame) = frame_of(&batch, overlay) {
            origins.push(frame.origin);
        } else {
            // Not moved since it last showed.
            origins.push(*origins.last().expect("placed the first time"));
        }
        // Moving on while it shows leaves it where it is.
        c.component_event(link.node, EventKind::MouseMove, &mouse(120.0, 14.0));
        assert!(c.commit().is_none_or(|b| frame_of(&b, overlay).is_none()));
        c.component_event(link.node, EventKind::MouseLeave, &rest);
        c.commit();
        // Past the grace period: the next comes after its delay.
        clock.advance_to(crate::time::now() + std::time::Duration::from_secs(5));
        c.run_component_tasks();
        c.commit();
    }
    // Below where it rested, the same both times.
    assert_eq!(origins[0].y, px(12.0), "{origins:?}");
    assert_eq!(origins[0], origins[1], "{origins:?}");
}

/// A link of a text that takes no presses (as a `RichEditor`'s link
/// mark: the editor's touches place the caret), in a scroll view, with
/// a hint; beside a span taking presses with one inside it.
#[component]
fn HoverOnlyLink() -> impl IntoElement {
    let hint = |url: &'static str| {
        crate::element::overlay()
            .hint(std::time::Duration::from_millis(500))
            .pointer_events(crate::props::PointerEvents::None)
            .child(text(url))
    };
    scroll().h(px(100.0)).child(
        view().h(px(1000.0)).child(
            text("Read ")
                .child(text("the docs").child(hint("https://example.com/docs")))
                .child(" or ")
                .child(
                    text("pressed ")
                        .on_press(|_: &()| {})
                        .child(text("inner").child(hint("https://example.com/inner"))),
                ),
        ),
    )
}

#[test]
fn a_link_taking_no_presses_hears_the_pointer_for_its_hint_only() {
    let clock = crate::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        idiom: crate::platform::Idiom::Desktop,
        ..crate::element::Environment::default()
    });
    c.mount_root(&crate::element::Root::new::<HoverOnlyLink>(|| ()));
    let mut paragraph = None;
    let mut scroller = None;
    // The hint's watch comes after the first merge: the span is a
    // link of its text from the next.
    for _ in 0..3 {
        if let Some(batch) = c.commit() {
            for item in &batch.items {
                match item {
                    MountItem::Text { text, .. } if text.text.starts_with("Read") => {
                        paragraph = Some(text.clone());
                    }
                    MountItem::Create { id, kind } if *kind == ViewKind::Scroll => {
                        scroller = Some(*id);
                    }
                    _ => {}
                }
            }
        }
    }
    let t = paragraph.expect("the paragraph");
    let scroller = scroller.expect("the scroll view");
    assert_eq!(t.text, "Read the docs or pressed inner");
    let docs = *t
        .links
        .iter()
        .find(|l| (l.start, l.end) == (5, 13))
        .expect("the hinted span is a link of its text");
    // The pointer only: no press, no stop of Tab.
    assert!(docs.events.contains(EventKind::MouseEnter));
    assert!(docs.events.contains(EventKind::MouseLeave));
    assert!(!docs.events.contains(EventKind::Press));
    assert!(!docs.focus_stop);
    // Inside a span taking presses, a hinted span is no link: the
    // pressable one stays the innermost link of those characters.
    let inner = t.link_at(26).expect("a link there");
    assert!(inner.events.contains(EventKind::Press), "{inner:?}");
    assert_eq!((inner.start, inner.end), (17, 30));

    let at = crate::geometry::point(px(60.0), px(8.0));
    let mouse = EventPayload::Mouse(crate::MouseEvent::new(
        crate::geometry::point(px(20.0), px(8.0)),
        at,
        crate::keymap::Modifiers::default(),
        None,
    ));
    c.component_event(docs.node, EventKind::MouseEnter, &mouse);
    c.run_component_tasks();
    clock.advance_to(crate::time::now() + std::time::Duration::from_millis(500));
    c.run_component_tasks();
    let batch = c.commit().expect("the hint shows");
    assert!(
        texts(&batch)
            .iter()
            .any(|t| t == "https://example.com/docs"),
        "{:?}",
        texts(&batch)
    );
    let overlay = inserts(&batch)
        .into_iter()
        .find(|&(p, ..)| p == ROOT_ID)
        .map(|(_, child, _)| child)
        .expect("the hint in the root view");
    // Placed where the pointer came, against the span, not the block.
    let frame = frame_of(&batch, overlay).expect("placed");
    assert!(frame.origin.y >= px(8.0), "{frame:?}");

    // The content scrolls under a still pointer: the link moved away
    // from where the hint points, so it hides.
    c.set_scroll_offset(
        scroller,
        crate::geometry::point(px(0.0), px(40.0)),
        u32::MAX,
    );
    let batch = c.commit().expect("the hint hides");
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id } if *id == overlay)),
        "{:?}",
        batch.items
    );
    // The pointer coming over the link again shows it there.
    c.component_event(docs.node, EventKind::MouseEnter, &mouse);
    c.run_component_tasks();
    clock.advance_to(crate::time::now() + std::time::Duration::from_millis(500));
    c.run_component_tasks();
    let batch = c.commit().expect("shown again");
    assert!(
        texts(&batch)
            .iter()
            .any(|t| t == "https://example.com/docs")
            || inserts(&batch)
                .iter()
                .any(|&(p, child, _)| p == ROOT_ID && child == overlay),
        "{:?}",
        batch.items
    );
}

/// A sentence whose spans style their hover and press, a link and a
/// span that takes no presses, and one inside the link.
#[component]
fn StatefulSpans() -> impl IntoElement {
    view().child(
        text("Read ")
            .child(
                text("the docs")
                    .on_press(|_: &()| {})
                    .hover(|s| s.underline())
                    .active(|s| s.text_color(rgb(0xff0000))),
            )
            .child(" or ")
            .child(text("this").hover(|s| s.underline()))
            .child(" and ")
            .child(
                text("pressed ")
                    .on_press(|_: &()| {})
                    .child(text("inner").hover(|s| s.underline())),
            ),
    )
}

#[test]
fn a_span_takes_its_hover_and_press_styles_where_the_pointer_is() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        idiom: crate::platform::Idiom::Desktop,
        ..crate::element::Environment::default()
    });
    c.mount_root(&crate::element::Root::new::<StatefulSpans>(|| ()));
    let paragraph = |c: &mut Core<_>| {
        let batch = c.commit()?;
        batch.items.iter().find_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
    };
    let style_at = |t: &crate::AttributedText, at: u32| {
        t.spans
            .iter()
            .find(|s| s.start <= at && at < s.end)
            .expect("a run there")
            .style
    };
    let t = paragraph(&mut c).expect("the paragraph");
    assert_eq!(t.text, "Read the docs or this and pressed inner");
    let docs = *t.link_at(5).expect("the link");
    let this = *t
        .link_at(17)
        .expect("a span with hover styles hears the pointer");
    // The platforms tell a span when the pointer comes over its
    // characters and leaves them, and when a press goes in and out.
    for link in [docs, this] {
        assert!(link.events.contains(EventKind::MouseEnter), "{link:?}");
        assert!(link.events.contains(EventKind::MouseLeave), "{link:?}");
    }
    assert!(docs.events.contains(EventKind::PressDown));
    assert!(docs.events.contains(EventKind::PressUp));
    // A span that only hovers takes no press and no stop of Tab.
    assert!(!this.events.contains(EventKind::Press));
    assert!(!this.events.contains(EventKind::PressDown));
    assert!(!this.focus_stop);
    // Inside a span taking presses, the pressable one stays the link.
    let inner = t.link_at(34).expect("a link there");
    assert_eq!((inner.start, inner.end), (26, 39));
    assert!(!style_at(&t, 5).decoration.underline);
    let color = style_at(&t, 5).color;

    let mouse = EventPayload::Mouse(crate::MouseEvent::new(
        crate::geometry::point(px(20.0), px(8.0)),
        crate::geometry::point(px(60.0), px(8.0)),
        crate::keymap::Modifiers::default(),
        None,
    ));
    c.component_event(docs.node, EventKind::MouseEnter, &mouse);
    let t = paragraph(&mut c).expect("the span hovered");
    assert!(style_at(&t, 5).decoration.underline);
    assert!(!style_at(&t, 4).decoration.underline, "only the span's run");
    assert!(!style_at(&t, 17).decoration.underline);

    let press = EventPayload::Press(crate::PressEvent::default());
    c.component_event(docs.node, EventKind::PressDown, &press);
    let t = paragraph(&mut c).expect("the span pressed");
    assert_ne!(style_at(&t, 5).color, color);
    assert!(style_at(&t, 5).decoration.underline);
    c.component_event(docs.node, EventKind::PressUp, &press);
    let t = paragraph(&mut c).expect("the press ended");
    assert_eq!(style_at(&t, 5).color, color);

    c.component_event(docs.node, EventKind::MouseLeave, &mouse);
    c.component_event(this.node, EventKind::MouseEnter, &mouse);
    let t = paragraph(&mut c).expect("the pointer moved on");
    assert!(!style_at(&t, 5).decoration.underline);
    assert!(style_at(&t, 17).decoration.underline);
    c.component_event(this.node, EventKind::MouseLeave, &mouse);
    let t = paragraph(&mut c).expect("the pointer left");
    assert!(!style_at(&t, 17).decoration.underline);
}

/// The ids never wrap onto the root's and live nodes' (#7460).
#[test]
fn running_out_of_node_ids_panics_and_hands_out_no_more() {
    let mut c = core();
    c.components.next_id = u32::MAX - 2;
    assert_eq!(c.components.alloc(), u32::MAX - 2);
    assert_eq!(c.components.alloc(), u32::MAX);
    for _ in 0..2 {
        let stopped =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| c.components.alloc()));
        let message = crate::element::component::panic_message(stopped.expect_err("no id is left"));
        assert!(message.contains("NSH node ids ran out"), "{message}");
    }
}
