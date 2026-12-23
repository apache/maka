use std::collections::{HashMap, HashSet};

use super::*;
use crate::{
    element::{Component, Props, Root, Scope},
    prelude::*,
};

const SHAPE_PLAIN: usize = 0;
const SHAPE_RANKED: usize = 1;
const SHAPE_STICKY: usize = 2;
const SHAPE_POSITIONAL: usize = 3;
const SHAPE_MIXED: usize = 4;
const SHAPE_NESTED_REGION: usize = 5;
const SHAPE_HOSTED: usize = 6;
const SHAPE_OVERLAY: usize = 7;
const SHAPE_MODAL: usize = 8;
const SHAPE_GROUP_RANKED: usize = 9;
const SHAPE_LAST_GROUP_RANKED: usize = 10;
const SHAPE_RTL_CASCADE_RANKED: usize = 11;

const SPACE_NONE: usize = 0;
const SPACE_Y: usize = 1;
const SPACE_X: usize = 2;

#[derive(Clone, PartialEq, Props)]
struct LiveRowsProps {
    rows: usize,
    before: bool,
    anchor: bool,
    after_anchor: bool,
    labelled: bool,
    shape: usize,
    spacing: usize,
    scrolled: bool,
    direct_scroll: bool,
    culling: bool,
    duplicates: bool,
    grouped: bool,
    group_disabled: bool,
    rtl: bool,
}

fn live_rows(rows: usize, shape: usize) -> LiveRowsProps {
    LiveRowsProps {
        rows,
        before: true,
        anchor: false,
        after_anchor: false,
        labelled: true,
        shape,
        spacing: SPACE_NONE,
        scrolled: false,
        direct_scroll: false,
        culling: false,
        duplicates: false,
        grouped: false,
        group_disabled: false,
        rtl: false,
    }
}

thread_local! {
    static LIVE_ITEMS: Cell<Option<Signal<Vec<u32>>>> = const { Cell::new(None) };
}

#[derive(Default)]
struct HostedRow;

#[derive(Clone, PartialEq, Props)]
struct HostedRowProps {}

impl Component for HostedRow {
    type Props = HostedRowProps;
    type Event = NoEvent;

    fn view(_: HostedRowProps, _: Scope<NoEvent>) -> impl IntoElement {
        view()
    }
}

#[derive(Default)]
struct LiveRows;

impl Component for LiveRows {
    type Props = LiveRowsProps;
    type Event = NoEvent;

    fn view(props: LiveRowsProps, _: Scope<NoEvent>) -> impl IntoElement {
        let duplicates = props.duplicates;
        let items = signal(
            (0..props.rows as u32)
                .map(|at| if duplicates && at % 7 == 0 { 0 } else { at })
                .collect::<Vec<_>>(),
        );
        LIVE_ITEMS.with(|saved| saved.set(Some(items)));
        let shape = props.shape;
        let labelled = props.labelled;
        let rows = each(
            items,
            |key| *key,
            move |item, _| {
                let key = item.get_untracked();
                let base = |suffix: &str| {
                    let label = format!("{key}{suffix}");
                    let row = view().w(px(10.0)).h(px(10.0));
                    if labelled { row.test_id(&label) } else { row }
                };
                match shape {
                        SHAPE_PLAIN => vec![base("").into_element()],
                        SHAPE_RANKED => vec![
                            base("")
                                .z_index(if matches!(key, 30 | 32) { 1 } else { 0 })
                                .into_element(),
                        ],
                        SHAPE_STICKY => {
                            let row = base("");
                            let row = if matches!(key, 30 | 32) {
                                row.sticky().top(px(0.0))
                            } else {
                                row
                            };
                            vec![row.into_element()]
                        }
                        SHAPE_POSITIONAL => vec![
                            base("")
                                .app_class(Some(
                                    "bg-red-500 first:bg-green-500 last:bg-blue-500 odd:opacity-100 even:opacity-50".into(),
                                ))
                                .into_element(),
                        ],
                        SHAPE_MIXED => match key % 3 {
                            0 => Vec::new(),
                            1 => vec![base("").into_element()],
                            _ => vec![base("").into_element(), base("b").into_element()],
                        },
                        SHAPE_NESTED_REGION => vec![dynamic(move || {
                            let label = key.to_string();
                            let row = view().w(px(10.0)).h(px(10.0));
                            Some(if labelled { row.test_id(&label) } else { row })
                        })
                        .into_element()],
                        SHAPE_HOSTED => {
                            let label = key.to_string();
                            let row = HostedRow::element(HostedRowProps {})
                                .w(px(10.0))
                                .h(px(10.0));
                            let row = if labelled { row.test_id(&label) } else { row };
                            vec![row.into_element()]
                        }
                        SHAPE_OVERLAY => {
                            let label = key.to_string();
                            let row = crate::element::overlay()
                                .child(view().w(px(10.0)).h(px(10.0)));
                            let row = if labelled { row.test_id(&label) } else { row };
                            vec![row.into_element()]
                        }
                        SHAPE_MODAL => {
                            let label = key.to_string();
                            let row = crate::element::modal()
                                .child(view().w(px(10.0)).h(px(10.0)).focusable(true));
                            let row = if labelled { row.test_id(&label) } else { row };
                            vec![row.into_element()]
                        }
                        SHAPE_GROUP_RANKED => {
                            let row = base("");
                            let row = if key == 33 {
                                row.app_class(Some("group-disabled:-z-10".into()))
                            } else {
                                row
                            };
                            vec![row.into_element()]
                        }
                        SHAPE_LAST_GROUP_RANKED => {
                            let row = base("");
                            let row = if key == 0 {
                                row.app_class(Some("group-disabled:last:-z-10".into()))
                            } else {
                                row
                            };
                            vec![row.into_element()]
                        }
                        SHAPE_RTL_CASCADE_RANKED => {
                            let row = base("");
                            let row = if key == 33 {
                                row.inline_style(crate::element::Style::default().with(
                                    crate::StyleKey::ZIndex,
                                    crate::PropertyValue::Number((-10.0).into()),
                                ))
                                .app_class(Some("ltr:z-0!".into()))
                            } else {
                                row
                            };
                            vec![row.into_element()]
                        }
                        _ => unreachable!(),
                    }
            },
        );
        let mut children = Vec::new();
        if props.before {
            children.push(view().test_id("before").h(px(5.0)).into_element());
        }
        children.push(rows);
        if props.anchor {
            children.push(view().test_id("anchor").h(px(7.0)).into_element());
        }
        if props.after_anchor {
            children.push(view().test_id("after").h(px(9.0)).into_element());
        }
        let host = view();
        let mut class = String::new();
        if props.grouped || props.group_disabled {
            class.push_str("group");
        }
        match props.spacing {
            SPACE_NONE => {}
            SPACE_Y => {
                if !class.is_empty() {
                    class.push(' ');
                }
                class.push_str("space-y-[8px]");
            }
            SPACE_X => {
                if !class.is_empty() {
                    class.push(' ');
                }
                class.push_str("flex-row space-x-[8px]");
            }
            _ => unreachable!(),
        }
        let host = if class.is_empty() {
            host
        } else {
            host.app_class(Some(class.into()))
        };
        let host = if props.group_disabled {
            host.disabled(true)
        } else {
            host
        };
        let host = if props.rtl {
            host.direction(LayoutDirection::Rtl)
        } else {
            host
        };
        if props.scrolled && props.direct_scroll {
            scroll().size_full().children(children).into_element()
        } else {
            let content = host.children(children);
            if props.scrolled {
                scroll().size_full().child(content).into_element()
            } else {
                content.into_element()
            }
        }
    }
}

/// Rows of the same signal placed in a text: inline attachments, whose
/// parent is outside the batch fast path's plain block containers.
#[derive(Default)]
struct InlineRows;

impl Component for InlineRows {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
        let items = signal((0..33u32).collect::<Vec<_>>());
        LIVE_ITEMS.with(|saved| saved.set(Some(items)));
        let rows = each(
            items,
            |key| *key,
            move |item, _| {
                let key = item.get_untracked();
                let label = key.to_string();
                vec![
                    view()
                        .w(px(10.0))
                        .h(px(10.0))
                        .test_id(&label)
                        .into_element(),
                ]
            },
        );
        text("before").child(rows).child("after")
    }
}

#[derive(Default)]
struct NativeReplay {
    created: HashSet<NodeId>,
    children: HashMap<NodeId, Vec<NodeId>>,
}

impl NativeReplay {
    fn apply(&mut self, items: &[MountItem]) {
        for item in items {
            match item {
                MountItem::Create { id, .. } => {
                    assert!(self.created.insert(*id), "{id} created twice");
                }
                MountItem::Insert {
                    parent,
                    child,
                    before,
                } => {
                    assert!(
                        self.created.contains(parent),
                        "insert parent {parent} is not created"
                    );
                    assert!(
                        self.created.contains(child),
                        "insert child {child} is not created"
                    );
                    if let Some(before) = before {
                        assert!(before != child, "{child} is inserted before itself");
                        assert!(
                            self.created.contains(before),
                            "insert anchor {before} is not created"
                        );
                        assert!(
                            self.children
                                .get(parent)
                                .is_some_and(|children| children.contains(before)),
                            "insert anchor {before} is not a native child of {parent}"
                        );
                    }
                    for children in self.children.values_mut() {
                        children.retain(|id| id != child);
                    }
                    let children = self.children.entry(*parent).or_default();
                    let at = before
                        .and_then(|before| children.iter().position(|id| *id == before))
                        .unwrap_or(children.len());
                    children.insert(at, *child);
                }
                MountItem::Remove { id } => {
                    for children in self.children.values_mut() {
                        children.retain(|child| child != id);
                    }
                }
                MountItem::Delete { id } => {
                    for children in self.children.values_mut() {
                        children.retain(|child| child != id);
                    }
                    self.created.remove(id);
                }
                _ => {}
            }
        }
    }

    fn children(&self, parent: NodeId) -> Vec<NodeId> {
        self.children.get(&parent).cloned().unwrap_or_default()
    }
}

fn note_test_ids(names: &mut HashMap<NodeId, String>, items: &[MountItem]) {
    for item in items {
        if let MountItem::ViewProps { id, props } = item
            && let Some(test_id) = props.test_id.as_deref()
        {
            names.insert(*id, test_id.to_owned());
        }
    }
}

fn logical_children(c: &Core<FakeEngine>, parent: NodeId) -> Vec<NodeId> {
    let key = c.key(parent).unwrap();
    c.nodes[key as usize]
        .children
        .iter()
        .map(|&child| c.nodes[child as usize].id)
        .collect()
}

fn layout_children(c: &Core<FakeEngine>, parent: NodeId) -> Vec<NodeId> {
    let key = c.key(parent).unwrap();
    let layout = c.nodes[key as usize].layout.expect("parent layout");
    c.layout
        .children(layout)
        .iter()
        .map(|layout| {
            c.nodes
                .iter()
                .find(|(_, node)| node.layout == Some(*layout))
                .unwrap_or_else(|| panic!("layout child {layout:?} has no node"))
                .1
                .id
        })
        .collect()
}

fn created_tree_order(c: &Core<FakeEngine>) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut pending = vec![c.root];
    while let Some(key) = pending.pop() {
        let node = &c.nodes[key as usize];
        if node.created {
            out.push(node.id);
        }
        pending.extend(node.children.iter().rev());
    }
    out
}

fn labels(ids: &[NodeId], names: &HashMap<NodeId, String>) -> Vec<String> {
    ids.iter()
        .map(|id| names.get(id).cloned().unwrap_or_else(|| format!("?{id}")))
        .collect()
}

fn assert_order(
    c: &Core<FakeEngine>,
    parent: NodeId,
    replay: &NativeReplay,
    names: &HashMap<NodeId, String>,
    logical: &[String],
    native: &[String],
) {
    assert_eq!(
        labels(&logical_children(c, parent), names),
        logical,
        "logical children"
    );
    assert_eq!(
        labels(&layout_children(c, parent), names),
        logical,
        "layout children"
    );
    assert_eq!(
        labels(&replay.children(parent), names),
        native,
        "replayed native children"
    );
}

fn mount(
    props: LiveRowsProps,
) -> (
    Core<FakeEngine>,
    NodeId,
    NativeReplay,
    HashMap<NodeId, String>,
) {
    let mut c = core();
    c.set_content_culling(props.culling);
    let probe = if props.before { "before" } else { "1" };
    let labelled = props.labelled;
    let scrolled = props.scrolled;
    c.mount_root(&Root::new::<LiveRows>(move || props.clone()));
    let batch = c.commit().unwrap();
    let root = views::root_host(&batch);
    let parent = if labelled {
        let probe = batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(probe) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect("a labelled region child mounted");
        let key = c.key(probe).unwrap();
        c.nodes[c.nodes[key as usize].parent as usize].id
    } else if scrolled {
        let key = c.key(root).unwrap();
        c.nodes[c.nodes[key as usize].children[0] as usize].id
    } else {
        root
    };
    let mut replay = NativeReplay::default();
    // The root native view belongs to the platform surface: it is not
    // created by a mount item, but children are inserted into it.
    replay.created.insert(ROOT_ID);
    replay.apply(&batch.items);
    let mut names = HashMap::new();
    note_test_ids(&mut names, &batch.items);
    (c, parent, replay, names)
}

fn write(c: &mut Core<FakeEngine>, keys: &[u32]) {
    let _entered = c.components.runtime.enter();
    LIVE_ITEMS.with(Cell::get).unwrap().set(keys.to_vec());
}

fn update(
    c: &mut Core<FakeEngine>,
    keys: &[u32],
    replay: &mut NativeReplay,
    names: &mut HashMap<NodeId, String>,
) -> MountBatch {
    write(c, keys);
    let batch = c.commit().unwrap_or(MountBatch { items: Vec::new() });
    replay.apply(&batch.items);
    note_test_ids(names, &batch.items);
    batch
}

fn row_labels(keys: &[u32]) -> Vec<String> {
    keys.iter().map(u32::to_string).collect()
}

fn with_edges(mut keys: Vec<String>, anchor: bool, after: bool) -> Vec<String> {
    let mut out = vec!["before".to_owned()];
    out.append(&mut keys);
    if anchor {
        out.push("anchor".to_owned());
    }
    if after {
        out.push("after".to_owned());
    }
    out
}

fn id_of(names: &HashMap<NodeId, String>, label: &str) -> NodeId {
    names
        .iter()
        .find_map(|(id, name)| (name == label).then_some(*id))
        .unwrap_or_else(|| panic!("no view test id {label}"))
}

fn frame_y(c: &Core<FakeEngine>, id: NodeId) -> f32 {
    c.nodes[c.key(id).unwrap() as usize].frame.origin.y.0
}

fn frame_x(c: &Core<FakeEngine>, id: NodeId) -> f32 {
    c.nodes[c.key(id).unwrap() as usize].frame.origin.x.0
}

#[test]
fn long_region_reorders_match_at_the_batch_threshold_and_anchors() {
    for rows in [32, 33] {
        for anchor in [false, true] {
            let mut props = live_rows(rows, SHAPE_PLAIN);
            props.anchor = anchor;
            props.after_anchor = anchor;
            let (mut c, parent, mut replay, mut names) = mount(props);
            let keys: Vec<u32> = (1..rows as u32).chain([0]).collect();
            let batch = update(&mut c, &keys, &mut replay, &mut names);
            let expected = with_edges(row_labels(&keys), anchor, anchor);
            assert_order(&c, parent, &replay, &names, &expected, &expected);
            let inserts = insert_items(&batch)
                .into_iter()
                .filter(|(p, _, _)| *p == parent)
                .count();
            if rows == 33 {
                assert_eq!(c.components.reorder_batch_plans.get(), 1, "anchor {anchor}");
                assert_eq!(inserts, 1, "the LIS keeps every row but the moved one");
            } else {
                assert_eq!(c.components.reorder_batch_plans.get(), 0, "anchor {anchor}");
                assert!(
                    inserts >= 1,
                    "the row-by-row path still emits the needed move"
                );
            }
        }
    }
}

#[test]
fn a_foreign_child_inside_the_region_keeps_the_row_by_row_path() {
    let mut props = live_rows(33, SHAPE_PLAIN);
    props.anchor = true;
    props.after_anchor = true;
    let (mut c, parent, mut replay, mut names) = mount(props);
    let row16 = id_of(&names, "16");
    c.apply(Op::Create {
        id: 20_000,
        tag: Tag::View,
    })
    .unwrap();
    c.insert(parent, 20_000, Some(row16)).unwrap();
    names.insert(20_000, "F".to_owned());
    let batch = c.commit().unwrap();
    replay.apply(&batch.items);

    let keys: Vec<u32> = (1..33).chain([0]).collect();
    update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 0);
    let mut expected = vec!["before".to_owned(), "F".to_owned()];
    expected.extend(row_labels(&keys));
    expected.extend(["anchor".to_owned(), "after".to_owned()]);
    assert_order(&c, parent, &replay, &names, &expected, &expected);
}

#[test]
fn a_foreign_child_before_the_region_anchor_keeps_the_row_by_row_path() {
    for anchor in [false, true] {
        let mut props = live_rows(33, SHAPE_PLAIN);
        props.anchor = anchor;
        let (mut c, parent, mut replay, mut names) = mount(props);
        c.apply(Op::Create {
            id: 20_000,
            tag: Tag::View,
        })
        .unwrap();
        let before = anchor.then(|| id_of(&names, "anchor"));
        c.insert(parent, 20_000, before).unwrap();
        names.insert(20_000, "F".to_owned());
        let batch = c.commit().unwrap();
        replay.apply(&batch.items);

        let mut keys: Vec<u32> = (0..33).collect();
        keys.swap(30, 32);
        let batch = update(&mut c, &keys, &mut replay, &mut names);
        assert_eq!(c.components.reorder_batch_plans.get(), 0, "anchor {anchor}");
        let mut expected = vec!["before".to_owned(), "F".to_owned()];
        expected.extend(row_labels(&keys));
        if anchor {
            expected.push("anchor".to_owned());
        }
        assert_order(&c, parent, &replay, &names, &expected, &expected);
        let inserts = insert_items(&batch)
            .into_iter()
            .filter(|(p, _, _)| *p == parent)
            .count();
        assert_eq!(
            inserts, 33,
            "the end gap cascades through every retained row"
        );
    }
}

#[test]
fn ranked_or_sticky_rows_fall_back_and_keep_native_stack_order() {
    for shape in [SHAPE_RANKED, SHAPE_STICKY] {
        let (mut c, parent, mut replay, mut names) = mount(live_rows(33, shape));
        let mut keys: Vec<u32> = (0..33).collect();
        keys.swap(30, 32);
        update(&mut c, &keys, &mut replay, &mut names);
        assert_eq!(c.components.reorder_batch_plans.get(), 0);
        let logical = with_edges(row_labels(&keys), false, false);
        assert_eq!(labels(&logical_children(&c, parent), &names), logical);
        assert_eq!(labels(&layout_children(&c, parent), &names), logical);
        let mut native = vec!["before".to_owned()];
        native.extend((0..30).map(|key| key.to_string()));
        native.extend(["31".to_owned(), "32".to_owned(), "30".to_owned()]);
        assert_eq!(labels(&replay.children(parent), &names), native);
    }
}

#[test]
fn a_detached_row_that_gains_a_group_rank_falls_back() {
    let mut props = live_rows(33, SHAPE_GROUP_RANKED);
    props.before = false;
    props.group_disabled = true;
    let (mut c, parent, mut replay, mut names) = mount(props);
    let keys: Vec<u32> = [32].into_iter().chain(0..32).chain([33]).collect();
    update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 0);
    let logical = row_labels(&keys);
    assert_eq!(labels(&logical_children(&c, parent), &names), logical);
    assert_eq!(labels(&layout_children(&c, parent), &names), logical);
    let mut native = vec!["33".to_owned(), "32".to_owned()];
    native.extend((0..32).map(|key| key.to_string()));
    assert_eq!(labels(&replay.children(parent), &names), native);
}

#[test]
fn a_retained_row_that_gains_a_group_rank_falls_back() {
    let mut props = live_rows(33, SHAPE_LAST_GROUP_RANKED);
    props.before = false;
    props.grouped = true;
    let (mut c, parent, mut replay, mut names) = mount(props);
    c.apply(Op::SetProp {
        id: parent,
        prop: crate::ops::Prop::Native(NativeProp::Disabled(true)),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    replay.apply(&batch.items);

    let keys: Vec<u32> = [32].into_iter().chain(1..32).chain([0]).collect();
    update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 0);
    let logical = row_labels(&keys);
    assert_eq!(labels(&logical_children(&c, parent), &names), logical);
    assert_eq!(labels(&layout_children(&c, parent), &names), logical);
    let mut native = vec!["0".to_owned(), "32".to_owned()];
    native.extend((1..32).map(|key| key.to_string()));
    assert_eq!(labels(&replay.children(parent), &names), native);
}

#[test]
fn a_detached_row_whose_ranking_class_stops_matching_falls_back() {
    let mut props = live_rows(33, SHAPE_RTL_CASCADE_RANKED);
    props.before = false;
    props.rtl = true;
    let (mut c, parent, mut replay, mut names) = mount(props);
    let keys: Vec<u32> = [32].into_iter().chain(0..32).chain([33]).collect();
    update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 0);
    let logical = row_labels(&keys);
    assert_eq!(labels(&logical_children(&c, parent), &names), logical);
    assert_eq!(labels(&layout_children(&c, parent), &names), logical);
    let mut native = vec!["33".to_owned(), "32".to_owned()];
    native.extend((0..32).map(|key| key.to_string()));
    assert_eq!(labels(&replay.children(parent), &names), native);
}

#[test]
fn a_small_tail_append_inserts_two_modals_right_to_left() {
    let mut props = live_rows(33, SHAPE_MODAL);
    props.before = false;
    let (mut c, parent, mut replay, mut names) = mount(props);
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    let keys: Vec<u32> = (0..35).collect();
    let batch = update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_probes.get(), 0);
    assert_eq!(c.components.reorder_batch_plans.get(), 0);
    let row33 = id_of(&names, "33");
    let row34 = id_of(&names, "34");
    let direct: Vec<NodeId> = insert_items(&batch)
        .into_iter()
        .filter_map(|(p, child, _)| (p == parent).then_some(child))
        .collect();
    assert_eq!(
        direct,
        vec![row34, row33],
        "modal presentation observes the row-by-row insertion order"
    );
    let control = |row: NodeId| {
        let row = c.key(row).unwrap();
        let control = c.nodes[row as usize].children[0];
        c.nodes[control as usize].id
    };
    let (control33, control34) = (control(row33), control(row34));
    let focuses: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Command {
                id,
                command: Command::Focus,
            } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(
        focuses,
        vec![control34, control33],
        "focus follows the same right-to-left modal order"
    );
    let expected = row_labels(&keys);
    assert_eq!(labels(&logical_children(&c, parent), &names), expected);
    assert_eq!(labels(&replay.children(parent), &names), expected);
}

#[test]
fn consecutive_new_rows_in_a_batched_reorder_have_created_anchors() {
    let (mut c, parent, mut replay, mut names) = mount(live_rows(33, SHAPE_PLAIN));
    // A rotation with two consecutive new rows near its start.
    let keys: Vec<u32> = (1..5).chain([33, 34]).chain(5..33).chain([0]).collect();
    let batch = update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 1);
    assert!(
        insert_items(&batch)
            .iter()
            .all(|(_, _, before)| { before.is_none_or(|before| replay.created.contains(&before)) })
    );
    let expected = with_edges(row_labels(&keys), false, false);
    assert_order(&c, parent, &replay, &names, &expected, &expected);
}

#[test]
fn a_created_detached_row_can_rejoin_through_the_batch() {
    let (mut c, parent, mut replay, mut names) = mount(live_rows(33, SHAPE_PLAIN));
    let row10 = id_of(&names, "10");
    c.apply(Op::Remove {
        parent,
        child: row10,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    replay.apply(&batch.items);
    assert!(replay.created.contains(&row10));
    assert!(!replay.children(parent).contains(&row10));

    let keys: Vec<u32> = (1..33).chain([0]).collect();
    update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 1);
    let expected = with_edges(row_labels(&keys), false, false);
    assert_order(&c, parent, &replay, &names, &expected, &expected);
}

#[test]
fn space_axes_keep_the_old_last_rows_margin_when_rows_are_appended() {
    for spacing in [SPACE_Y, SPACE_X] {
        let mut props = live_rows(33, SHAPE_PLAIN);
        props.before = false;
        props.spacing = spacing;
        let (mut c, parent, mut replay, mut names) = mount(props);
        let keys: Vec<u32> = (0..35).collect();
        update(&mut c, &keys, &mut replay, &mut names);
        assert_eq!(c.components.reorder_batch_probes.get(), 0);
        assert_eq!(c.components.reorder_batch_plans.get(), 0);
        let expected = row_labels(&keys);
        assert_order(&c, parent, &replay, &names, &expected, &expected);
        let row32 = id_of(&names, "32");
        let row33 = id_of(&names, "33");
        let row34 = id_of(&names, "34");
        let (at32, at33, at34) = match spacing {
            SPACE_Y => (frame_y(&c, row32), frame_y(&c, row33), frame_y(&c, row34)),
            SPACE_X => (frame_x(&c, row32), frame_x(&c, row33), frame_x(&c, row34)),
            SPACE_NONE => unreachable!(),
            _ => unreachable!(),
        };
        assert_eq!((at32, at33, at34), (576.0, 594.0, 612.0));
    }
}

#[test]
fn a_space_parent_reorder_falls_back_so_the_old_last_row_is_margined() {
    let mut props = live_rows(33, SHAPE_PLAIN);
    props.before = false;
    props.spacing = SPACE_Y;
    let (mut c, parent, mut replay, mut names) = mount(props);
    let keys: Vec<u32> = (0..31).chain([32, 31]).collect();
    update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 0);
    let row31 = id_of(&names, "31");
    let row32 = id_of(&names, "32");
    assert_eq!(frame_y(&c, row32), 558.0);
    assert_eq!(frame_y(&c, row31), 576.0);
    let expected = row_labels(&keys);
    assert_order(&c, parent, &replay, &names, &expected, &expected);
}

#[test]
fn first_last_odd_and_tree_order_follow_a_batched_reorder() {
    let mut props = live_rows(33, SHAPE_POSITIONAL);
    props.before = false;
    let mut c = core();
    c.set_content_culling(false);
    c.set_tree_order_tracking(true);
    c.mount_root(&Root::new::<LiveRows>(move || props.clone()));
    let batch = c.commit().unwrap();
    let parent = views::root_host(&batch);
    let mut replay = NativeReplay::default();
    replay.created.insert(ROOT_ID);
    replay.apply(&batch.items);
    let mut names = HashMap::new();
    note_test_ids(&mut names, &batch.items);
    let keys: Vec<u32> = (1..33).chain([0]).collect();
    let batch = update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 1);
    let first = id_of(&names, "1");
    let middle = id_of(&names, "32");
    let last = id_of(&names, "0");
    let bg = |id| view_style_of(&batch, id).map(|style| style.background_color);
    assert_eq!(bg(first), Some(Color(0x00c9_50ff)));
    assert_eq!(bg(middle), Some(Color(0xfb2c_36ff)));
    assert_eq!(bg(last), Some(Color(0x2b7f_ffff)));
    let opacity = |id| view_style_of(&batch, id).map(|style| style.opacity);
    assert_eq!(opacity(first), Some(1.0), "odd position");
    assert_eq!(opacity(id_of(&names, "2")), Some(0.5), "even position");
    let order = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::TreeOrder(order) => Some(order),
            _ => None,
        })
        .next_back()
        .expect("the reorder reports one final tree order");
    assert_eq!(order, &created_tree_order(&c));
    let expected = with_edges(row_labels(&keys), false, false);
    // `before` is absent in this fixture, so drop its label.
    let expected = expected[1..].to_vec();
    assert_order(&c, parent, &replay, &names, &expected, &expected);
}

#[test]
fn mixed_zero_one_and_multi_root_rows_keep_their_flattened_order() {
    for shape in [SHAPE_MIXED, SHAPE_NESTED_REGION, SHAPE_HOSTED] {
        let mut props = live_rows(40, shape);
        props.before = false;
        let (mut c, parent, mut replay, mut names) = mount(props);
        let keys: Vec<u32> = (0..40).rev().collect();
        update(&mut c, &keys, &mut replay, &mut names);
        let mut expected = Vec::new();
        for key in keys {
            match (shape, key % 3) {
                (SHAPE_MIXED, 0) => {}
                (SHAPE_MIXED, 1) => expected.push(key.to_string()),
                (SHAPE_MIXED, _) => {
                    expected.push(key.to_string());
                    expected.push(format!("{key}b"));
                }
                _ => expected.push(key.to_string()),
            }
        }
        assert_eq!(labels(&logical_children(&c, parent), &names), expected);
        assert_eq!(labels(&layout_children(&c, parent), &names), expected);
        if shape != SHAPE_HOSTED {
            assert_eq!(labels(&replay.children(parent), &names), expected);
        }
    }
}

#[test]
fn a_row_currently_in_another_parent_keeps_the_fallback_path() {
    let (mut c, parent, mut replay, mut names) = mount(live_rows(33, SHAPE_PLAIN));
    c.apply(Op::Create {
        id: 20_001,
        tag: Tag::View,
    })
    .unwrap();
    c.insert(ROOT_ID, 20_001, None).unwrap();
    let row10 = id_of(&names, "10");
    c.insert(20_001, row10, None).unwrap();
    let batch = c.commit().unwrap();
    replay.apply(&batch.items);
    assert!(!logical_children(&c, parent).contains(&row10));

    let keys: Vec<u32> = (1..33).chain([0]).collect();
    update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 0);
    let expected = with_edges(row_labels(&keys), false, false);
    assert_order(&c, parent, &replay, &names, &expected, &expected);
}

#[test]
fn batched_reorders_match_the_row_by_row_fallback_order() {
    let rotation: Vec<u32> = (1..40).chain([0]).collect();
    let reverse: Vec<u32> = (0..40).rev().collect();
    let inserted: Vec<u32> = (0..20).chain([40, 41]).chain(20..40).collect();
    let split: Vec<u32> = (0..42).step_by(2).chain((1..42).step_by(2)).collect();
    let tail: Vec<u32> = split.iter().copied().chain([42, 43]).collect();
    let tail_front: Vec<u32> = [42, 43].into_iter().chain(split.iter().copied()).collect();
    let updates = [rotation, reverse, inserted, split, tail, tail_front];

    let run = |spacing: usize| {
        let mut props = live_rows(40, SHAPE_PLAIN);
        props.anchor = true;
        props.after_anchor = true;
        props.spacing = spacing;
        let (mut c, parent, mut replay, mut names) = mount(props);
        let mut rounds = Vec::new();
        for keys in &updates {
            update(&mut c, keys, &mut replay, &mut names);
            let expected = with_edges(row_labels(keys), true, true);
            assert_order(&c, parent, &replay, &names, &expected, &expected);
            rounds.push((logical_children(&c, parent), replay.children(parent)));
        }
        (rounds, c.components.reorder_batch_plans.get())
    };
    let (fast, plans) = run(SPACE_NONE);
    let (fallback, fallback_plans) = run(SPACE_Y);
    assert_eq!(fast, fallback);
    assert!(plans >= 4, "the long plain updates use the batch: {plans}");
    assert_eq!(fallback_plans, 0, "the spacing parent always falls back");
}

#[test]
fn duplicate_keys_keep_unique_nodes_in_their_reordered_positions() {
    let mut props = live_rows(40, SHAPE_PLAIN);
    props.duplicates = true;
    let (mut c, parent, mut replay, mut names) = mount(props);
    let initial: Vec<u32> = (0..40).map(|at| if at % 7 == 0 { 0 } else { at }).collect();
    let keys: Vec<u32> = initial.iter().rev().copied().collect();
    update(&mut c, &keys, &mut replay, &mut names);
    let logical = logical_children(&c, parent);
    let unique: HashSet<NodeId> = logical.iter().copied().collect();
    assert_eq!(unique.len(), logical.len(), "every row instance is unique");
    let expected = with_edges(row_labels(&keys), false, false);
    assert_order(&c, parent, &replay, &names, &expected, &expected);
}

#[test]
fn overlay_and_portal_rows_fall_back_without_changing_logical_order() {
    for shape in [SHAPE_OVERLAY, SHAPE_MODAL] {
        let mut props = live_rows(33, shape);
        props.before = false;
        let (mut c, parent, mut replay, mut names) = mount(props);
        let keys: Vec<u32> = (1..33).chain([0]).collect();
        update(&mut c, &keys, &mut replay, &mut names);
        assert_eq!(c.components.reorder_batch_plans.get(), 0, "shape {shape}");
        let expected = row_labels(&keys);
        assert_eq!(labels(&logical_children(&c, parent), &names), expected);
        assert!(
            layout_children(&c, parent).is_empty(),
            "overlay and portal rows are independent layout roots"
        );
        let logical_ids = logical_children(&c, parent);
        let native = replay.children(parent);
        let in_logical_order: Vec<NodeId> = logical_ids
            .iter()
            .copied()
            .filter(|id| native.contains(id))
            .collect();
        if shape == SHAPE_OVERLAY {
            assert!(native.is_empty(), "hidden overlays have no child view here");
        } else {
            assert_eq!(labels(&native, &names), expected);
        }
        assert_eq!(
            native, in_logical_order,
            "where the platform nests overlay rows, their relative order is logical"
        );
    }
}

#[test]
fn inline_attachment_rows_fall_back_without_changing_logical_order() {
    let mut c = core();
    c.set_content_culling(false);
    c.mount_root(&Root::new::<InlineRows>(|| ()));
    let batch = c.commit().unwrap();
    let parent = views::root_host(&batch);
    let mut replay = NativeReplay::default();
    replay.created.insert(ROOT_ID);
    replay.apply(&batch.items);
    let mut names = HashMap::new();
    note_test_ids(&mut names, &batch.items);

    let keys: Vec<u32> = (1..33).chain([0]).collect();
    update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 0);
    let rows: Vec<String> = logical_children(&c, parent)
        .iter()
        .filter_map(|id| names.get(id).cloned())
        .collect();
    assert_eq!(rows, row_labels(&keys));
    assert!(
        layout_children(&c, parent).is_empty(),
        "inline attachments are measured by their text, not block children"
    );
    // Inline attachments are placed by the text layout. Their native
    // order is the order their views were made in; moving them in the
    // span does not move native siblings.
    assert_eq!(
        labels(&replay.children(parent), &names),
        row_labels(&(0..33).collect::<Vec<_>>()),
        "the attachment views keep their native creation order"
    );
}

#[test]
fn a_scroll_view_parent_uses_the_batch_without_a_builtin_bar() {
    let mut props = live_rows(33, SHAPE_PLAIN);
    props.before = false;
    props.scrolled = true;
    props.direct_scroll = true;
    let (mut c, parent, mut replay, mut names) = mount(props);
    let keys: Vec<u32> = (1..33).chain([0]).collect();
    update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 1);
    let expected = row_labels(&keys);
    assert_order(&c, parent, &replay, &names, &expected, &expected);
}

#[test]
fn a_small_tail_append_respects_an_explicit_anchor() {
    let mut props = live_rows(40, SHAPE_PLAIN);
    props.anchor = true;
    props.after_anchor = true;
    let (mut c, parent, mut replay, mut names) = mount(props);
    let keys: Vec<u32> = (0..42).collect();
    let batch = update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_probes.get(), 0);
    assert_eq!(c.components.reorder_batch_plans.get(), 0);
    assert_eq!(
        insert_items(&batch)
            .into_iter()
            .filter(|(p, _, _)| *p == parent)
            .count(),
        2
    );
    let expected = with_edges(row_labels(&keys), true, true);
    assert_order(&c, parent, &replay, &names, &expected, &expected);
}

#[test]
fn focus_within_survives_a_batched_reorder() {
    let (mut c, parent, mut replay, mut names) = mount(live_rows(33, SHAPE_PLAIN));
    let row10 = id_of(&names, "10");
    c.set_states(row10, crate::tailwind::state::FOCUSED);
    if let Some(batch) = c.commit() {
        replay.apply(&batch.items);
    }
    let parent_key = c.key(parent).unwrap();
    assert!(
        c.nodes[parent_key as usize].states & crate::tailwind::state::FOCUS_WITHIN != 0,
        "the row's focus reaches the parent before the reorder"
    );

    let keys: Vec<u32> = (1..33).chain([0]).collect();
    update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 1);
    assert!(c.nodes[c.key(row10).unwrap() as usize].states & crate::tailwind::state::FOCUSED != 0);
    assert!(
        c.nodes[parent_key as usize].states & crate::tailwind::state::FOCUS_WITHIN != 0,
        "moving the focused row in a batch keeps focus-within"
    );
    let expected = with_edges(row_labels(&keys), false, false);
    assert_order(&c, parent, &replay, &names, &expected, &expected);
}

#[test]
fn focus_on_the_moved_row_survives_a_batched_reorder() {
    let (mut c, parent, mut replay, mut names) = mount(live_rows(33, SHAPE_PLAIN));
    let row0 = id_of(&names, "0");
    c.set_states(row0, crate::tailwind::state::FOCUSED);
    if let Some(batch) = c.commit() {
        replay.apply(&batch.items);
    }
    let parent_key = c.key(parent).unwrap();
    assert!(c.nodes[parent_key as usize].states & crate::tailwind::state::FOCUS_WITHIN != 0);

    let keys: Vec<u32> = (1..33).chain([0]).collect();
    update(&mut c, &keys, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 1);
    assert!(
        c.nodes[c.key(row0).unwrap() as usize].states & crate::tailwind::state::FOCUSED != 0,
        "row 0 is the row the rotation moves"
    );
    assert!(
        c.nodes[parent_key as usize].states & crate::tailwind::state::FOCUS_WITHIN != 0,
        "the moved row still contributes focus-within"
    );
    let expected = with_edges(row_labels(&keys), false, false);
    assert_order(&c, parent, &replay, &names, &expected, &expected);
}

#[test]
fn culled_keepers_do_not_block_a_batch_and_mount_in_order() {
    let mut props = live_rows(160, SHAPE_PLAIN);
    props.before = false;
    props.scrolled = true;
    props.culling = true;
    let (mut c, parent, mut replay, mut names) = mount(props);
    while let Some(batch) = c.commit() {
        replay.apply(&batch.items);
        note_test_ids(&mut names, &batch.items);
    }
    let initial = logical_children(&c, parent);
    assert_eq!(initial.len(), 160);
    let row159 = initial[159];
    assert!(
        !replay.created.contains(&row159),
        "the last row starts culled below the scroll viewport"
    );

    let keys: Vec<u32> = (1..160).chain([0]).collect();
    c.components.reorder_batch_plans.set(0);
    update(&mut c, &keys, &mut replay, &mut names);
    let shifted: Vec<NodeId> = initial[1..].iter().copied().chain([initial[0]]).collect();
    // Shifting the rows up brings the culled placeholder after the
    // near range into it: the next round materializes its row in place
    // without a reorder batch plan. Every other row, culled or not,
    // keeps its node.
    let expected = logical_children(&c, parent);
    let mut made = 0;
    for (&now, &before) in expected.iter().zip(&shifted) {
        if now != before {
            assert!(
                !initial.contains(&now) && c.key(before).is_err(),
                "only a placeholder is replaced, by its row"
            );
            made += 1;
        }
    }
    assert!(made <= 1, "one placeholder comes into the near range");
    assert_eq!(
        c.components.reorder_batch_plans.get(),
        1,
        "the culled keepers do not split the reorder into more batches, and placeholder materialization swaps in place"
    );
    assert_eq!(layout_children(&c, parent), expected);
    let created_order = |c: &Core<FakeEngine>, replay: &NativeReplay| {
        logical_children(c, parent)
            .into_iter()
            .filter(|id| replay.created.contains(id))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        replay.children(parent),
        created_order(&c, &replay),
        "the native order of the created rows follows the logical order"
    );

    let scroll = c
        .nodes
        .iter()
        .find_map(|(_, node)| (node.kind == Kind::Scroll).then_some(node.id))
        .expect("scroll view");
    c.set_scroll_offset(scroll, point(px(0.0), px(1_200.0)), u32::MAX);
    while let Some(batch) = c.commit() {
        replay.apply(&batch.items);
        note_test_ids(&mut names, &batch.items);
    }
    // Row 159 moved up one slot; its placeholder gives way to the row.
    let row159_now = logical_children(&c, parent)[158];
    assert!(
        replay.created.contains(&row159_now),
        "scrolling down creates the culled keeper"
    );
    assert_ne!(row159_now, row159, "the placeholder was replaced");
    assert_eq!(
        replay.children(parent),
        created_order(&c, &replay),
        "a keeper created later joins at its logical place"
    );
}

#[test]
fn deleting_one_row_from_a_long_region_skips_reorder_work() {
    let rows = 3_000usize;
    let mut props = live_rows(rows, SHAPE_PLAIN);
    props.before = false;
    props.labelled = false;
    let (mut c, parent, mut replay, mut names) = mount(props);
    let initial = logical_children(&c, parent);
    let deleted_key = rows as u32 / 2;
    let deleted = initial[deleted_key as usize];

    let remaining: Vec<u32> = (0..rows as u32).filter(|&key| key != deleted_key).collect();
    c.components.reorder_batch_probes.set(0);
    c.components.reorder_batch_plans.set(0);
    c.components.placing_work.set(0);
    c.components.shift_work.set(0);
    let batch = update(&mut c, &remaining, &mut replay, &mut names);

    // The survivors are already contiguous before the anchor: even
    // probing the batch would build its position table and copy the
    // parent's long child vectors.
    assert_eq!(c.components.reorder_batch_probes.get(), 0);
    assert_eq!(c.components.reorder_batch_plans.get(), 0);
    assert_eq!(c.components.placing_work.get(), 0);
    assert_eq!(c.components.shift_work.get(), 0);
    assert_eq!(
        insert_items(&batch)
            .into_iter()
            .filter(|(p, _, _)| *p == parent)
            .count(),
        0
    );
    let expected: Vec<NodeId> = initial
        .iter()
        .copied()
        .filter(|&id| id != deleted)
        .collect();
    assert_eq!(logical_children(&c, parent), expected);
    assert_eq!(layout_children(&c, parent), expected);
    assert_eq!(replay.children(parent), expected);
}

#[test]
fn long_region_cost_guards_cover_mount_append_and_reorder() {
    let rows = 3_000usize;
    let mut props = live_rows(rows, SHAPE_PLAIN);
    props.before = false;
    props.labelled = false;
    let (mut c, parent, mut replay, mut names) = mount(props);
    assert_eq!(c.components.reorder_batch_probes.get(), 0);
    assert_eq!(c.components.reorder_batch_plans.get(), 0);

    let appended: Vec<u32> = (0..rows as u32 + 2).collect();
    c.components.shift_work.set(0);
    let batch = update(&mut c, &appended, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_probes.get(), 0);
    assert_eq!(c.components.reorder_batch_plans.get(), 0);
    assert_eq!(
        c.components.shift_work.get(),
        1,
        "right-to-left insertion of two rows moves only the first new tail row"
    );
    assert_eq!(
        insert_items(&batch)
            .into_iter()
            .filter(|(p, _, _)| *p == parent)
            .count(),
        2
    );

    // A full rotation is a large reorder, yet only row 0 leaves the
    // increasing retained sequence. One native move, no per-child
    // vector shifting.
    let rotated: Vec<u32> = (1..rows as u32 + 2).chain([0]).collect();
    c.components.shift_work.set(0);
    let batch = update(&mut c, &rotated, &mut replay, &mut names);
    assert_eq!(c.components.reorder_batch_plans.get(), 1);
    assert_eq!(c.components.shift_work.get(), 0);
    assert_eq!(
        insert_items(&batch)
            .into_iter()
            .filter(|(p, _, _)| *p == parent)
            .count(),
        1
    );
}
