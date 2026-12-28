//! The host attributes a view gives a nested component's element go on the
//! node of that component's root, over the root's own: its tooltip, focus
//! stop and the screen readers' description, value, actions, active
//! descendant and controlled element.

use std::{cell::RefCell, time::Duration};

use super::*;
use crate::{
    AccessibilityActionDef, AccessibilityValue, PayloadValue,
    element::{Props, Root, Scope},
    prelude::*,
};

thread_local! {
    static HEARD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static STEP: Cell<Option<Signal<u8>>> = const { Cell::new(None) };
}

fn action(name: &str, label: Option<&str>) -> AccessibilityActionDef {
    AccessibilityActionDef {
        name: name.into(),
        label: label.map(Into::into),
    }
}

fn heard() -> Vec<String> {
    HEARD.with(|h| std::mem::take(&mut *h.borrow_mut()))
}

#[derive(Clone, PartialEq, Props)]
struct ActsProps {
    /// What its root says of itself.
    #[prop(default = "own".into())]
    says: crate::element::Prop<SharedString>,
}

/// A pressable root that describes itself, offers `activate` and hears the
/// actions performed on it.
#[component]
fn Acts(props: ActsProps, _cx: Scope<NoEvent>) -> impl IntoElement {
    view()
        .size_10()
        .label("acts")
        .accessibility_description(props.says)
        .accessibility_actions(vec![action("activate", None)])
        .on_press(|| {})
        .on_accessibility_action(|name: &str| {
            HEARD.with(|h| h.borrow_mut().push(format!("own {name}")))
        })
}

/// [`Acts`] given every host attribute while the step is 0, none after; a
/// row and a list it names.
#[component]
fn Gives() -> impl IntoElement {
    let step = signal(0u8);
    STEP.with(|s| s.set(Some(step)));
    let row = element_ref();
    let list = element_ref();
    view()
        .child(dynamic(move || {
            let acts = acts();
            match step.get() {
                0 => acts
                    .accessibility_description("given")
                    .accessibility_value(Some(AccessibilityValue {
                        text: Some("3 of 5".into()),
                        ..AccessibilityValue::default()
                    }))
                    .accessibility_actions(vec![action("pin", Some("Pin"))])
                    .on_accessibility_action(|name: &str| {
                        HEARD.with(|h| h.borrow_mut().push(format!("given {name}")))
                    })
                    .focusable(false)
                    .accessibility_active_descendant(Some(row))
                    .accessibility_controls(Some(list)),
                _ => acts,
            }
        }))
        .child(
            view()
                .label("list")
                .element_ref(&list)
                .child(view().label("row").element_ref(&row)),
        )
}

/// The view props node `id` has.
fn props_of(c: &Core<FakeEngine>, id: NodeId) -> crate::ViewProps {
    c.nodes[c.key(id).unwrap() as usize]
        .props
        .as_deref()
        .cloned()
        .unwrap_or_default()
}

/// The id of the view labeled `label`.
fn labeled(c: &Core<FakeEngine>, label: &str) -> NodeId {
    c.nodes
        .iter()
        .find(|(_, n)| {
            n.props
                .as_deref()
                .is_some_and(|p| p.accessibility.label.as_deref() == Some(label))
        })
        .map(|(_, n)| n.id)
        .unwrap_or_else(|| panic!("no view labeled {label}"))
}

fn perform(c: &mut Core<FakeEngine>, id: NodeId, name: &str) {
    c.component_event(
        id,
        EventKind::AccessibilityAction,
        &EventPayload::Map(vec![("actionName", PayloadValue::Str(name.into()))]),
    );
}

fn set_step(c: &mut Core<FakeEngine>, to: u8) {
    let step = STEP.with(Cell::get).unwrap();
    let _entered = c.components.runtime.enter();
    step.set(to);
}

#[test]
fn host_attributes_given_a_component_go_on_its_roots_node_and_go_back() {
    heard();
    let mut c = core();
    c.mount_root(&Root::new::<Gives>(|| ()));
    c.commit().unwrap();
    let root = labeled(&c, "acts");
    let a11y = props_of(&c, root).accessibility;
    assert_eq!(a11y.description.as_deref(), Some("given"));
    assert_eq!(a11y.value.and_then(|v| v.text).as_deref(), Some("3 of 5"));
    // The root's own actions, then the ones given it.
    assert_eq!(
        a11y.actions,
        [action("activate", None), action("pin", Some("Pin"))]
    );
    assert_eq!(a11y.active_descendant, Some(labeled(&c, "row")));
    assert_eq!(a11y.controls, [labeled(&c, "list")]);
    assert_eq!(props_of(&c, root).focusable, Some(false));
    // The root's listener hears an action, then the one given it.
    perform(&mut c, root, "pin");
    assert_eq!(heard(), ["own pin", "given pin"]);

    // Given none: the root's own come back.
    set_step(&mut c, 1);
    c.commit().unwrap();
    let root = labeled(&c, "acts");
    let props = props_of(&c, root);
    assert_eq!(props.accessibility.description.as_deref(), Some("own"));
    assert_eq!(props.accessibility.value, None);
    assert_eq!(props.accessibility.actions, [action("activate", None)]);
    assert_eq!(props.accessibility.active_descendant, None);
    assert!(props.accessibility.controls.is_empty());
    assert_eq!(props.focusable, None);
    perform(&mut c, root, "activate");
    assert_eq!(heard(), ["own activate"]);
}

/// [`Acts`] as the root of a view that gives it attributes of its own.
#[component]
fn Wraps() -> impl IntoElement {
    acts()
        .accessibility_description("inner")
        .accessibility_actions(vec![
            action("pin", Some("Pin")),
            action("copy", Some("Copy")),
        ])
        .focusable(true)
}

/// [`Wraps`] given attributes over the ones it gives its root.
#[component]
fn Outer() -> impl IntoElement {
    view().child(
        wraps()
            .accessibility_description("outer")
            .accessibility_actions(vec![action("pin", Some("Pin it"))])
            .focusable(false),
    )
}

#[test]
fn along_a_chain_of_components_the_outer_attributes_win_and_actions_add_up() {
    let mut c = core();
    c.mount_root(&Root::new::<Outer>(|| ()));
    c.commit().unwrap();
    let props = props_of(&c, labeled(&c, "acts"));
    assert_eq!(props.accessibility.description.as_deref(), Some("outer"));
    assert_eq!(props.focusable, Some(false));
    assert_eq!(
        props.accessibility.actions,
        [
            action("activate", None),
            action("pin", Some("Pin it")),
            action("copy", Some("Copy")),
        ]
    );
}

/// [`Acts`] with a tooltip while the step is 0, none after.
#[component]
fn Hints() -> impl IntoElement {
    let step = signal(0u8);
    STEP.with(|s| s.set(Some(step)));
    view()
        .mt(px(100.0))
        .child(dynamic(move || match step.get() {
            0 => acts().tooltip(text("Pins it")).into_element(),
            _ => acts().into_element(),
        }))
}

#[test]
fn a_tooltip_given_a_component_shows_on_its_root() {
    let clock = crate::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        idiom: crate::platform::Idiom::Desktop,
        ..crate::element::Environment::default()
    });
    c.mount_root(&Root::new::<Hints>(|| ()));
    let batch = c.commit().unwrap();
    assert!(texts_of(&batch).is_empty(), "{:?}", texts_of(&batch));
    let root = labeled(&c, "acts");
    // The hint overlay the element is made of is the tooltip itself, in
    // the root's node.
    let made = c.overlay_state.tooltips[&root];
    let key = c.key(made.overlay).unwrap();
    assert_eq!(c.nodes[c.nodes[key as usize].parent as usize].id, root);

    c.component_event(
        root,
        EventKind::MouseEnter,
        &EventPayload::Mouse(crate::MouseEvent::default()),
    );
    clock.advance_to(crate::time::now() + Duration::from_millis(500));
    c.run_component_tasks();
    let batch = c.commit().unwrap();
    assert_eq!(texts_of(&batch), ["Pins it"]);

    // Given none: it goes with its nodes.
    set_step(&mut c, 1);
    c.commit().unwrap();
    let root = labeled(&c, "acts");
    assert!(!c.overlay_state.tooltips.contains_key(&root));
    assert!(
        c.key(made.overlay).is_err(),
        "the tooltip's nodes are released"
    );
}

/// [`Acts`] given what screen readers call it.
#[component]
fn Names() -> impl IntoElement {
    view().child(acts().accessibility_label("Error. Try again later"))
}

#[test]
fn a_label_given_a_component_names_its_root() {
    let mut c = core();
    c.mount_root(&Root::new::<Names>(|| ()));
    c.commit().unwrap();
    // The root's own node (its own description), named as given.
    let root = labeled(&c, "Error. Try again later");
    assert_eq!(
        props_of(&c, root).accessibility.description.as_deref(),
        Some("own")
    );
    assert!(
        !c.nodes
            .iter()
            .any(|(_, n)| n
                .props
                .as_deref()
                .is_some_and(|p| p.accessibility.label.as_deref() == Some("acts"))),
        "the root's own label gives way"
    );
}

thread_local! {
    static ON: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

fn turn_off(c: &mut Core<FakeEngine>) {
    let on = ON.with(Cell::get).unwrap();
    let _entered = c.components.runtime.enter();
    on.set(false);
}

/// [`Acts`] given a description and a focus stop bound to a signal: no view
/// renders again, only the binding changes them.
#[component]
fn Binds() -> impl IntoElement {
    let on = signal(true);
    ON.with(|s| s.set(Some(on)));
    view().child(
        acts()
            .accessibility_description(move || if on.get() { "given a" } else { "given b" })
            .focusable(move || !on.get()),
    )
}

#[test]
fn bound_attributes_given_a_component_follow_their_signal() {
    let mut c = core();
    c.mount_root(&Root::new::<Binds>(|| ()));
    c.commit().unwrap();
    let root = labeled(&c, "acts");
    let props = props_of(&c, root);
    assert_eq!(props.accessibility.description.as_deref(), Some("given a"));
    assert_eq!(props.focusable, Some(false));
    turn_off(&mut c);
    c.commit().unwrap();
    assert_eq!(labeled(&c, "acts"), root, "the same node");
    let props = props_of(&c, root);
    assert_eq!(props.accessibility.description.as_deref(), Some("given b"));
    assert_eq!(props.focusable, Some(true));
}

#[derive(Clone, PartialEq, Props)]
struct PlacesProps {
    trigger: crate::element::Prop<Option<Slot>>,
}

/// Places its trigger and says of it what a disclosure would.
#[component]
fn Places(props: PlacesProps) -> impl IntoElement {
    view().child(props.trigger.place(|t| {
        t.px_2()
            .accessibility_description("slot's own")
            .focusable(true)
    }))
}

/// Fills [`Places`]' trigger with an [`Acts`] given a description and a
/// focus stop bound to a signal.
#[component]
fn Fills() -> impl IntoElement {
    let on = signal(true);
    ON.with(|s| s.set(Some(on)));
    view().child(
        places().trigger(
            acts()
                .accessibility_description(move || if on.get() { "given a" } else { "given b" })
                .focusable(move || !on.get()),
        ),
    )
}

/// What a slot's component sets on the element filling it wins over what
/// the placing view gives it, on the first render and after a given
/// attribute changes alike.
#[test]
fn a_slots_own_attributes_win_over_ones_given_its_fill_after_they_change() {
    let mut c = core();
    c.mount_root(&Root::new::<Fills>(|| ()));
    c.commit().unwrap();
    let root = labeled(&c, "acts");
    let first = props_of(&c, root);
    assert_eq!(
        first.accessibility.description.as_deref(),
        Some("slot's own")
    );
    assert_eq!(first.focusable, Some(true));
    turn_off(&mut c);
    // Nothing the node shows changes.
    c.commit();
    let after = props_of(&c, root);
    assert_eq!(
        after.accessibility.description.as_deref(),
        Some("slot's own")
    );
    assert_eq!(after.focusable, Some(true));
}

/// Makes a host of component `C` the way a TSX app does, with `props` on
/// it.
fn js_host<C: Component>(c: &mut Core<FakeEngine>, props: Vec<crate::Prop>) {
    let mut registry = crate::element::Registry::new();
    registry.register::<C>();
    c.set_components(registry);
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        Op::SetProp {
            id: 2,
            prop: crate::Prop::Component(std::any::type_name::<C>().into()),
        },
    ];
    ops.extend(props.into_iter().map(|prop| Op::SetProp { id: 2, prop }));
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(c, ops);
}

fn js_description(says: Option<&str>) -> crate::Prop {
    crate::Prop::Accessibility(crate::AccessibilityProp::Description(says.map(Into::into)))
}

/// A TSX app's `<Acts accessibilityDescription="tsx" focusable={false}>`:
/// its host is the outermost, over the root's own; cleared, the root's own
/// come back.
#[test]
fn a_tsx_hosts_attributes_win_over_the_roots_own_and_go_back() {
    let mut c = core();
    js_host::<Acts>(
        &mut c,
        vec![
            js_description(Some("tsx")),
            crate::Prop::LargeContentSymbol(Some("folder".into())),
            crate::Prop::Focusable(Some(false)),
        ],
    );
    c.commit().unwrap();
    let root = labeled(&c, "acts");
    let props = props_of(&c, root);
    assert_eq!(props.accessibility.description.as_deref(), Some("tsx"));
    assert_eq!(props.focusable, Some(false));
    assert_eq!(props.large_content_symbol.as_deref(), Some("folder"));

    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: js_description(None),
            },
            Op::SetProp {
                id: 2,
                prop: crate::Prop::LargeContentSymbol(None),
            },
            Op::SetProp {
                id: 2,
                prop: crate::Prop::Focusable(None),
            },
        ],
    );
    c.commit().unwrap();
    let props = props_of(&c, root);
    assert_eq!(props.accessibility.description.as_deref(), Some("own"));
    assert_eq!(props.focusable, None);
    assert_eq!(props.large_content_symbol, None);
}

/// A TSX app's `<Wraps accessibilityDescription="tsx">`, whose view gives
/// its root ([`Acts`]) "inner": the TSX host is the outer.
#[test]
fn a_tsx_hosts_attributes_win_over_what_a_rust_view_gives_its_root() {
    let mut c = core();
    js_host::<Wraps>(&mut c, vec![js_description(Some("tsx"))]);
    c.commit().unwrap();
    let props = props_of(&c, labeled(&c, "acts"));
    assert_eq!(props.accessibility.description.as_deref(), Some("tsx"));
    // What [`Wraps`] gives and JS does not stays.
    assert_eq!(props.focusable, Some(true));
}

/// A root that names its own active descendant and controlled element (a
/// list's cursor row).
#[component]
fn OwnsRow() -> impl IntoElement {
    let row = element_ref();
    view()
        .size_10()
        .label("owner")
        .on_press(|| {})
        .accessibility_active_descendant(Some(row))
        .accessibility_controls(Some(row))
        .child(view().label("own row").element_ref(&row))
}

/// Gives [`OwnsRow`] no active descendant and no controlled element
/// (`None`), as a bound `Option<ElementRef>` is between rows.
#[component]
fn GivesNone() -> impl IntoElement {
    view().child(
        owns_row()
            .accessibility_active_descendant(None::<crate::element::ElementRef>)
            .accessibility_controls(None::<crate::element::ElementRef>),
    )
}

/// `None` is none given, as for `accessibility_value`: the root's own stay.
#[test]
fn no_active_descendant_given_a_component_leaves_the_roots_own() {
    let mut c = core();
    c.mount_root(&Root::new::<GivesNone>(|| ()));
    c.commit().unwrap();
    let a11y = props_of(&c, labeled(&c, "owner")).accessibility;
    let row = labeled(&c, "own row");
    assert_eq!(a11y.active_descendant, Some(row));
    assert_eq!(a11y.controls, [row]);
}

thread_local! {
    static ALIASED_INNER_REF: Cell<Option<crate::element::ElementRef>> = const { Cell::new(None) };
}

#[component]
fn AliasedInnerRow() -> impl IntoElement {
    view().label("aliased row")
}

#[component]
fn AliasedOuterRow() -> impl IntoElement {
    aliased_inner_row().element_ref(&ALIASED_INNER_REF.with(|r| r.get().unwrap()))
}

#[component]
fn ControlTargetsHost() -> impl IntoElement {
    let (outer, inner, second) = (element_ref(), element_ref(), element_ref());
    ALIASED_INNER_REF.with(|r| r.set(Some(inner)));
    view()
        .child(owns_row().accessibility_controls(vec![outer, inner, second]))
        .child(
            view()
                .label("inner-only")
                .accessibility_active_descendant(Some(inner))
                .accessibility_controls(Some(inner)),
        )
        .child(aliased_outer_row().element_ref(&outer))
        .child(view().label("second").element_ref(&second))
}

#[test]
fn control_targets_replace_root_and_dedup_aliased_component_refs() {
    let mut c = core();
    c.mount_root(&Root::new::<ControlTargetsHost>(|| ()));
    let batch = c.commit().unwrap();
    let native_row = labeled(&c, "aliased row");
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Create { id, .. } if *id == native_row))
    );
    let owner = props_of(&c, labeled(&c, "owner")).accessibility;
    assert_eq!(owner.controls, [native_row, labeled(&c, "second")]);
    let inner_only = props_of(&c, labeled(&c, "inner-only")).accessibility;
    assert_eq!(inner_only.active_descendant, Some(native_row));
    assert_eq!(inner_only.controls, [native_row]);
}

#[component]
fn ControlsFormsHost() -> impl IntoElement {
    let (first, second) = (element_ref(), element_ref());
    let single_sig = crate::element::signal(Some(first));
    let list_sig = crate::element::signal(vec![second, first]);
    let arr_sig = crate::element::signal([first, second]);
    let arr_read = arr_sig.read_only();
    let arr_memo = crate::element::computed(move || arr_sig.get());
    let arr_reactive = crate::element::Reactive::Static([second, first]);
    let list_vec = vec![second, first];
    let slice = [first, second];
    let empty_ref: &[crate::element::ElementRef; 0] = &[];
    let array_ref: &[crate::element::ElementRef; 2] = &slice;
    view()
        .child(view().label("first").element_ref(&first))
        .child(view().label("second").element_ref(&second))
        .child(view().label("single").accessibility_controls(first))
        .child(view().label("some").accessibility_controls(Some(second)))
        .child(view().label("none").accessibility_controls(None))
        .child(view().label("empty").accessibility_controls([]))
        .child(view().label("empty-ref").accessibility_controls(empty_ref))
        .child(
            view()
                .label("vec")
                .accessibility_controls(vec![first, second]),
        )
        .child(view().label("vec-ref").accessibility_controls(&list_vec))
        .child(
            view()
                .label("array")
                .accessibility_controls([second, first]),
        )
        .child(view().label("array-ref").accessibility_controls(array_ref))
        .child(view().label("slice").accessibility_controls(&slice[..]))
        .child(
            view()
                .label("opt-closure")
                .accessibility_controls(move || Some(first)),
        )
        .child(
            view()
                .label("vec-closure")
                .accessibility_controls(move || vec![first, second]),
        )
        .child(
            view()
                .label("opt-signal")
                .accessibility_controls(single_sig),
        )
        .child(view().label("vec-signal").accessibility_controls(list_sig))
        .child(view().label("arr-signal").accessibility_controls(arr_sig))
        .child(view().label("arr-read").accessibility_controls(arr_read))
        .child(view().label("arr-memo").accessibility_controls(arr_memo))
        .child(
            view()
                .label("arr-reactive")
                .accessibility_controls(arr_reactive),
        )
}

#[test]
fn accessibility_controls_accepts_single_optional_list_and_reactive_inputs() {
    let mut c = core();
    c.mount_root(&Root::new::<ControlsFormsHost>(|| ()));
    c.commit().unwrap();
    let first = labeled(&c, "first");
    let second = labeled(&c, "second");
    for (name, expected) in [
        ("single", vec![first]),
        ("some", vec![second]),
        ("none", vec![]),
        ("empty", vec![]),
        ("empty-ref", vec![]),
        ("vec", vec![first, second]),
        ("vec-ref", vec![second, first]),
        ("array", vec![second, first]),
        ("array-ref", vec![first, second]),
        ("slice", vec![first, second]),
        ("opt-closure", vec![first]),
        ("vec-closure", vec![first, second]),
        ("opt-signal", vec![first]),
        ("vec-signal", vec![second, first]),
        ("arr-signal", vec![first, second]),
        ("arr-read", vec![first, second]),
        ("arr-memo", vec![first, second]),
        ("arr-reactive", vec![second, first]),
    ] {
        assert_eq!(
            props_of(&c, labeled(&c, name)).accessibility.controls,
            expected,
            "{name}"
        );
    }
}
