//! Components JS made and keeps while what they were placed in goes: their
//! views, which went with it, are made again where JS places them next.

use super::*;
use crate::{
    Prop,
    element::{Children, Component, Props, Registry, Scope},
    prelude::*,
};

#[derive(Clone, Copy, PartialEq)]
struct Accent(u32);

#[derive(Clone, PartialEq, Props)]
struct ProviderProps {
    accent: crate::element::Prop<f64>,
    children: Children,
}

/// Gives its children an accent, which goes with its view.
#[component]
fn Provider(props: ProviderProps) -> impl IntoElement {
    let accent = signal(Accent(props.accent.get_untracked() as u32));
    provide_context(accent);
    view().child(props.children)
}

#[derive(Clone, PartialEq, Props)]
struct PlacerProps {
    children: Children,
}

#[component]
fn Placer(props: PlacerProps) -> impl IntoElement {
    view().child(props.children)
}

/// [`Provider`] whose view's root is another component.
#[component]
fn RootedProvider(props: ProviderProps) -> impl IntoElement {
    let accent = signal(Accent(props.accent.get_untracked() as u32));
    provide_context(accent);
    placer().child(props.children)
}

/// [`Provider`] that wraps each of its children.
#[component]
fn EachProvider(props: ProviderProps) -> impl IntoElement {
    let accent = signal(Accent(props.accent.get_untracked() as u32));
    provide_context(accent);
    view().children_each(props.children, |child, _| view().child(child))
}

#[derive(Clone, PartialEq, Props)]
struct LeafProps {
    label: crate::element::Prop<SharedString>,
    children: Children,
}

#[derive(Event)]
enum LeafEvent {
    Press,
}

/// Reads the accent above it, counts its presses, and is dimmed under
/// accent 1.
#[component]
fn Leaf(props: LeafProps, cx: Scope<LeafEvent>) -> impl IntoElement {
    let accent = use_context::<Signal<Accent>>();
    let accent = move || accent.map_or(0, |a| a.get().0);
    let presses = signal(0);
    let label = props.label;
    let root = view()
        .on_press(move |_: &()| {
            presses.update(|p| *p += 1);
            cx.emit(LeafEvent::Press);
        })
        .child(text(move || {
            format!(
                "{} accent {} presses {}",
                label.get(),
                accent(),
                presses.get()
            )
        }))
        .child(when(true, || text("region")))
        .child(props.children);
    if untracked(accent) == 1 {
        root.opacity(0.5).test_id("one")
    } else {
        root
    }
}

/// [`Leaf`] as the root of another component's view.
#[component]
fn RootedLeaf(props: LeafProps, cx: Scope<LeafEvent>) -> impl IntoElement {
    let label = props.label;
    leaf()
        .label(label)
        .on_press(move || cx.emit(LeafEvent::Press))
        .child(props.children)
}

fn host<C: Component>(id: NodeId) -> Vec<Op> {
    vec![
        Op::Create { id, tag: Tag::View },
        Op::SetProp {
            id,
            prop: Prop::Component(std::any::type_name::<C>().into()),
        },
    ]
}

fn provider_ops<P: Component<Props = ProviderProps>>(id: NodeId, accent: u32) -> Vec<Op> {
    let mut ops = host::<P>(id);
    ops.push(Op::SetProp {
        id,
        prop: rust_prop::<ProviderProps>("accent", Some(serde_json::json!(accent))),
    });
    ops
}

fn label(id: NodeId, label: &str) -> Op {
    Op::SetProp {
        id,
        prop: rust_prop::<LeafProps>("label", Some(serde_json::json!(label))),
    }
}

fn insert(parent: NodeId, child: NodeId) -> Op {
    Op::Insert {
        parent,
        child,
        before: None,
    }
}

fn remove(parent: NodeId, child: NodeId) -> Op {
    Op::Remove { parent, child }
}

/// The text of block `k`.
fn text_in(c: &Core<FakeEngine>, k: Key) -> String {
    let mut out = String::new();
    let mut stack = vec![k];
    while let Some(k) = stack.pop() {
        let node = &c.nodes[k as usize];
        if node.kind == Kind::RawText {
            out.push_str(&node.text);
        }
        if let Some(run) = c.runs.values().find(|r| r.block == k) {
            out.push_str(&run.text);
        }
        stack.extend(node.children.iter().rev());
    }
    out
}

/// The texts under `id`, in order.
fn shown(c: &Core<FakeEngine>, id: NodeId) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![c.key(id).unwrap()];
    while let Some(k) = stack.pop() {
        let node = &c.nodes[k as usize];
        if node.kind == Kind::Text {
            out.push(text_in(c, k));
        } else {
            stack.extend(node.children.iter().rev());
        }
    }
    out
}

fn test_id(c: &Core<FakeEngine>, id: NodeId) -> Option<String> {
    let node = &c.nodes[c.key(id).unwrap() as usize];
    node.props
        .as_ref()
        .and_then(|p| p.test_id.as_deref().map(str::to_owned))
}

fn press(c: &mut Core<FakeEngine>, id: NodeId) {
    assert!(c.component_event(id, EventKind::Press, &EventPayload::None));
    c.commit().unwrap();
}

/// Provider 2 (accent 1) around view 4 around leaf 6 holding leaf 8.
fn mounted<P: Component<Props = ProviderProps>, L: Component<Props = LeafProps>>()
-> Core<FakeEngine> {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<P>().register::<L>();
    c.set_components(registry);
    let mut ops = provider_ops::<P>(2, 1);
    ops.push(Op::Create {
        id: 4,
        tag: Tag::View,
    });
    ops.extend(host::<L>(6));
    ops.push(label(6, "a"));
    ops.extend(host::<L>(8));
    ops.push(label(8, "b"));
    ops.extend([insert(6, 8), insert(4, 6), insert(2, 4), insert(ROOT_ID, 2)]);
    apply(&mut c, ops);
    c.commit().unwrap();
    press(&mut c, 6);
    assert_eq!(
        shown(&c, 2),
        [
            "a accent 1 presses 1",
            "region",
            "b accent 1 presses 0",
            "region"
        ]
    );
    assert_eq!(test_id(&c, 6).as_deref(), Some("one"));
    c
}

fn replaced<P: Component<Props = ProviderProps>, L: Component<Props = LeafProps>>() {
    // JS puts the content in the new provider before the old one goes, or
    // after.
    for old_first in [false, true] {
        let mut c = mounted::<P, L>();
        let instances = c.components.instances.len();
        let regions = c.components.regions.len();
        let owners = c.components.owners.len();
        for (old, new, accent) in [(2, 10, 2), (10, 2, 1), (2, 10, 3)] {
            let go = vec![remove(ROOT_ID, old), Op::Release { id: old }];
            let mut come = provider_ops::<P>(new, accent);
            come.extend([insert(new, 4), insert(ROOT_ID, new)]);
            let ops = if old_first {
                go.into_iter().chain(come).collect()
            } else {
                come.into_iter().chain(go).collect()
            };
            apply(&mut c, ops);
            c.commit().unwrap();
            assert_eq!(
                shown(&c, new),
                [
                    format!("a accent {accent} presses 0"),
                    "region".into(),
                    format!("b accent {accent} presses 0"),
                    "region".into()
                ],
                "old first: {old_first}"
            );
            // The node shows nothing of the view before.
            assert_eq!(test_id(&c, 6).as_deref(), (accent == 1).then_some("one"));
            press(&mut c, 6);
            press(&mut c, 8);
            press(&mut c, 8);
            apply(&mut c, vec![label(8, "c")]);
            c.commit().unwrap();
            assert_eq!(
                shown(&c, new),
                [
                    format!("a accent {accent} presses 1"),
                    "region".into(),
                    format!("c accent {accent} presses 2"),
                    "region".into()
                ]
            );
            apply(&mut c, vec![label(8, "b")]);
            c.commit().unwrap();
            // Nothing of the views before is left.
            assert_eq!(c.components.instances.len(), instances);
            assert_eq!(c.components.regions.len(), regions);
            assert_eq!(c.components.owners.len(), owners);
        }
        assert!(c.components.ended.is_empty());
        assert!(c.components.waiting.is_empty());
    }
}

/// `{frame(height(), content)}` in TSX, `content` made once: a new
/// component around the same elements each time (#7518).
#[test]
fn content_js_keeps_works_in_the_component_replacing_the_one_around_it() {
    replaced::<Provider, Leaf>();
}

#[test]
fn kept_content_works_when_the_views_roots_are_components() {
    replaced::<RootedProvider, RootedLeaf>();
}

#[test]
fn kept_content_works_in_the_wrappers_of_a_component() {
    replaced::<EachProvider, Leaf>();
}

/// Kept out of the tree, it waits: its view is made when it is placed, in
/// a plain view too; released there, nothing is made.
#[test]
fn kept_content_waits_out_of_the_tree() {
    let mut c = mounted::<Provider, Leaf>();
    apply(&mut c, vec![remove(ROOT_ID, 2), Op::Release { id: 2 }]);
    c.commit();
    // Its props are still taken meanwhile.
    apply(&mut c, vec![label(6, "z")]);
    c.commit();
    c.commit();
    assert_eq!(c.components.waiting.len(), 2);
    apply(&mut c, vec![insert(ROOT_ID, 4)]);
    c.commit();
    assert_eq!(
        shown(&c, 4),
        [
            "z accent 0 presses 0",
            "region",
            "b accent 0 presses 0",
            "region"
        ]
    );
    press(&mut c, 6);
    assert_eq!(shown(&c, 4)[0], "z accent 0 presses 1");

    let mut c = mounted::<Provider, Leaf>();
    apply(&mut c, vec![remove(ROOT_ID, 2), Op::Release { id: 2 }]);
    c.commit();
    for id in [8, 6, 4] {
        apply(&mut c, vec![Op::Release { id }]);
        c.commit();
    }
    assert!(c.components.instances.is_empty());
    assert!(c.components.ended.is_empty());
    assert!(c.components.waiting.is_empty());
}

/// Wraps each of its children.
#[component]
fn Wrapper(props: PlacerProps) -> impl IntoElement {
    view().children_each(props.children, |child, _| view().child(child))
}

/// Passes its children on to a [`Wrapper`] inside its view.
#[component]
fn PassingWrapper(props: PlacerProps) -> impl IntoElement {
    view().child(wrapper().child(props.children))
}

/// [`Wrapper`] as the root of its view.
#[component]
fn RootedWrapper(props: PlacerProps) -> impl IntoElement {
    wrapper().child(props.children)
}

/// Children 8 and 10 of a kept `W` (6) that waits out of the tree: 8 goes
/// to another view in a commit of its own, and is left there as the old
/// view of `W` is released, when `W` is placed again or when JS lets it go.
fn a_child_that_left_stays_where_it_went<W: Component<Props = PlacerProps>>() {
    for placed_again in [true, false] {
        let mut c = core();
        let mut registry = Registry::new();
        registry.register::<Provider>().register::<W>();
        c.set_components(registry);
        let mut ops = provider_ops::<Provider>(2, 1);
        ops.extend(host::<W>(6));
        for id in [8, 10, 12] {
            ops.push(Op::Create { id, tag: Tag::View });
        }
        ops.extend([
            insert(6, 8),
            insert(6, 10),
            insert(2, 6),
            insert(ROOT_ID, 2),
            insert(ROOT_ID, 12),
        ]);
        apply(&mut c, ops);
        c.commit().unwrap();
        apply(&mut c, vec![remove(ROOT_ID, 2), Op::Release { id: 2 }]);
        c.commit();
        apply(&mut c, vec![remove(6, 8), insert(12, 8)]);
        c.commit();
        let in_12 = |c: &Core<FakeEngine>| c.nodes[c.key(8).unwrap() as usize].parent;
        assert_eq!(in_12(&c), c.key(12).unwrap());

        let next = if placed_again {
            insert(ROOT_ID, 6)
        } else {
            Op::Release { id: 6 }
        };
        apply(&mut c, vec![next]);
        c.commit();
        assert_eq!(
            in_12(&c),
            c.key(12).unwrap(),
            "placed again: {placed_again}"
        );
        if placed_again {
            assert!(c.id_in_tree(10));
            // Back in it, it is placed as any other.
            apply(&mut c, vec![remove(12, 8), insert(6, 8)]);
            c.commit();
            assert!(c.id_in_tree(8));
            assert_ne!(in_12(&c), c.key(12).unwrap());
        }
        assert!(c.components.left_each.is_empty());
    }
}

#[test]
fn a_child_that_left_a_kept_component_stays_where_it_went() {
    a_child_that_left_stays_where_it_went::<Wrapper>();
}

#[test]
fn a_child_that_left_a_component_in_a_kept_ones_view_stays_where_it_went() {
    a_child_that_left_stays_where_it_went::<PassingWrapper>();
}

#[test]
fn a_child_that_left_a_kept_components_root_stays_where_it_went() {
    a_child_that_left_stays_where_it_went::<RootedWrapper>();
}

/// [`Placer`] whose view's root is another component.
#[component]
fn RootedPlacer(props: PlacerProps) -> impl IntoElement {
    placer().child(props.children)
}

/// Content 4 of [`mounted`] goes from component `old` to a new one, `ops`
/// making it as `new`.
fn move_content(
    c: &mut Core<FakeEngine>,
    old: NodeId,
    new: NodeId,
    mut ops: Vec<Op>,
    old_first: bool,
) {
    let mut go = vec![remove(ROOT_ID, old), Op::Release { id: old }];
    ops.extend([insert(new, 4), insert(ROOT_ID, new)]);
    if old_first {
        go.append(&mut ops);
        apply(c, go);
    } else {
        ops.append(&mut go);
        apply(c, ops);
    }
    c.commit().unwrap();
}

/// A component that provides nothing does not end the views in it: they go
/// on, with their state, in the next one that provides nothing, and are made
/// again under one that provides something, after any number of moves.
fn kept_until_the_context_changes<P: Component<Props = PlacerProps>>() {
    for old_first in [false, true] {
        let what = format!("{}, old first: {old_first}", std::any::type_name::<P>());
        let mut c = mounted::<Provider, Leaf>();
        let mut registry = Registry::new();
        registry
            .register::<Provider>()
            .register::<P>()
            .register::<Leaf>();
        c.set_components(registry);
        let texts = |accent: u32, a: u32, b: u32| {
            [
                format!("a accent {accent} presses {a}"),
                "region".into(),
                format!("b accent {accent} presses {b}"),
                "region".into(),
            ]
        };

        // Out of the provider: made again, without its accent.
        move_content(&mut c, 2, 10, host::<P>(10), old_first);
        assert_eq!(shown(&c, 10), texts(0, 0, 0), "{what}");
        press(&mut c, 6);
        press(&mut c, 8);
        let instances = c.components.instances.len();
        for (old, new) in [(10, 12), (12, 10), (10, 12)] {
            move_content(&mut c, old, new, host::<P>(new), old_first);
            assert_eq!(shown(&c, new), texts(0, 1, 1), "{what}");
            assert_eq!(c.components.instances.len(), instances, "{what}");
        }

        // Into a provider again: they see its accent.
        move_content(&mut c, 12, 2, provider_ops::<Provider>(2, 3), old_first);
        assert_eq!(shown(&c, 2), texts(3, 0, 0), "{what}");
        press(&mut c, 6);
        press(&mut c, 8);
        assert_eq!(shown(&c, 2), texts(3, 1, 1), "{what}");
        assert!(c.components.displaced.is_empty(), "{what}");
        assert!(c.components.ended.is_empty(), "{what}");
    }
}

#[test]
fn kept_content_keeps_its_state_until_the_context_changes() {
    kept_until_the_context_changes::<Placer>();
    kept_until_the_context_changes::<RootedPlacer>();
}

/// Its view stays while JS keeps it out of the tree, and sees where it is
/// placed next; released there, nothing is left of it.
#[test]
fn content_kept_out_of_the_tree_sees_where_it_is_placed_next() {
    let out = || {
        let mut c = mounted::<Provider, Leaf>();
        let mut registry = Registry::new();
        registry
            .register::<Provider>()
            .register::<Placer>()
            .register::<Leaf>();
        c.set_components(registry);
        move_content(&mut c, 2, 10, host::<Placer>(10), false);
        press(&mut c, 6);
        apply(&mut c, vec![remove(ROOT_ID, 10), Op::Release { id: 10 }]);
        c.commit();
        c.commit();
        c
    };
    let mut c = out();
    apply(&mut c, vec![insert(ROOT_ID, 4)]);
    c.commit();
    assert_eq!(shown(&c, 4)[0], "a accent 0 presses 1");

    let mut c = out();
    let mut ops = provider_ops::<Provider>(2, 3);
    ops.extend([insert(2, 4), insert(ROOT_ID, 2)]);
    apply(&mut c, ops);
    c.commit();
    assert_eq!(shown(&c, 2)[0], "a accent 3 presses 0");

    let mut c = out();
    for id in [8, 6, 4] {
        apply(&mut c, vec![Op::Release { id }]);
        c.commit();
    }
    assert!(c.components.instances.is_empty());
    assert!(c.components.displaced.is_empty());
}
