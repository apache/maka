//! Regression tests and benchmarks for Rust component host `js_children`,
//! nested region placement, per-host region teardown, and unkeyed component
//! matching.

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use super::*;
use crate::{
    element::{Children, Props, Registry, Root},
    prelude::*,
};

#[derive(Clone, PartialEq, Props)]
struct BoxHostProps {
    children: Children,
}

/// Plain container component placing its JS children in one view
/// (`Placement::At`), as `<Card>`, `<ScrollArea>` or `<Dialog>` do.
#[component]
fn BoxHost(props: BoxHostProps) -> impl IntoElement {
    view().child(props.children)
}

#[derive(Clone, PartialEq, Props)]
struct EachHostProps {
    children: Children,
}

/// Container component wrapping each JS child via `children_each`
/// (`Placement::Each`), as `<Accordion>` or `<Tabs>` do.
#[component]
fn EachHost(props: EachHostProps) -> impl IntoElement {
    view().children_each(props.children, |child, at| {
        view()
            .style_when(move || at.is_last(), |v| v.pb_2())
            .child(child)
    })
}

#[derive(Clone, PartialEq, Props)]
struct UnwrappedEachHostProps {
    children: Children,
}

/// Container component returning each JS child unwrapped (`ElKind::JsChild`).
#[component]
fn UnwrappedEachHost(props: UnwrappedEachHostProps) -> impl IntoElement {
    view().children_each(props.children, |child, _| child)
}

#[derive(Clone, PartialEq, Props)]
struct LeafProps {
    label: crate::element::Prop<SharedString>,
}

/// Small component with one region, used for unmount and unkeyed-match tests.
#[component]
fn RegionLeaf(props: LeafProps) -> impl IntoElement {
    let show = signal(true);
    view().child(when(show, move || text(props.label)))
}

/// Component with no regions of its own.
#[component]
fn PlainLeaf(props: LeafProps) -> impl IntoElement {
    view().child(text(props.label))
}

thread_local! {
    static NESTED_ITEMS: Cell<Option<Signal<Vec<u32>>>> = const { Cell::new(None) };
    static NESTED_COUNT: Cell<usize> = const { Cell::new(0) };
    static NESTED_TRAILING: Cell<bool> = const { Cell::new(false) };
    static NESTED_EACH_HOST: Cell<bool> = const { Cell::new(false) };
    static UNMOUNT_SHOW: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
    static UNMOUNT_COUNT: Cell<usize> = const { Cell::new(0) };
    static BACKGROUND_REGIONS: Cell<usize> = const { Cell::new(0) };
    static DYNAMIC_REV: Cell<Option<Signal<u32>>> = const { Cell::new(None) };
    static DYNAMIC_COUNT: Cell<usize> = const { Cell::new(0) };
    static DYNAMIC_MODE: Cell<u8> = const { Cell::new(0) };
}

/// Renders an `each` directly inside a nested Rust component (`nested == true`),
/// optionally with a trailing sibling anchor and with either `BoxHost` or
/// `EachHost`.
#[component]
fn NestedEachRoot() -> impl IntoElement {
    let n = NESTED_COUNT.with(Cell::get);
    let trailing = NESTED_TRAILING.with(Cell::get);
    let use_each_host = NESTED_EACH_HOST.with(Cell::get);
    let items = signal((0..n as u32).collect::<Vec<_>>());
    NESTED_ITEMS.with(|s| s.set(Some(items)));
    let rows = each(
        items,
        |&id| id,
        |id, _| view().test_id(&format!("row-{}", id.get_untracked())),
    );
    if use_each_host {
        let mut host = each_host().test_id("nested-host").child(rows);
        if trailing {
            host = host.child(view().test_id("trailing"));
        }
        view().child(host)
    } else {
        let mut host = box_host().test_id("nested-host").child(rows);
        if trailing {
            host = host.child(view().test_id("trailing"));
        }
        view().child(host)
    }
}

/// Mounts `UNMOUNT_COUNT` components (each with its own region) alongside
/// `BACKGROUND_REGIONS` regions that remain mounted when the foreground branch
/// unmounts.
#[component]
fn PageSwitchRoot() -> impl IntoElement {
    let fg = UNMOUNT_COUNT.with(Cell::get);
    let bg = BACKGROUND_REGIONS.with(Cell::get);
    let show = signal(true);
    UNMOUNT_SHOW.with(|s| s.set(Some(show)));
    view()
        .child(when(show, move || {
            let mut container = view();
            for i in 0..fg {
                container = container.child(region_leaf().label(format!("fg-{i}")));
            }
            container
        }))
        .child({
            let mut background = view();
            for i in 0..bg {
                background = background.child(when(|| true, move || text(format!("bg-{i}"))));
            }
            background
        })
}

/// Mounts a single nested `BoxHost` holding `UNMOUNT_COUNT` children and
/// unmounts the entire nested component on toggle (`release_component` content
/// check).
#[component]
fn NestedContentUnmountRoot() -> impl IntoElement {
    let n = UNMOUNT_COUNT.with(Cell::get);
    let show = signal(true);
    UNMOUNT_SHOW.with(|s| s.set(Some(show)));
    view().child(when(show, move || {
        let mut host = box_host();
        for i in 0..n {
            host = host.child(view().test_id(&format!("c-{i}")));
        }
        host
    }))
}

/// Replaces `DYNAMIC_COUNT` unkeyed child elements on every revision.
/// Mode 0: unkeyed `PlainLeaf` components.
/// Mode 1: alternates unkeyed `text`s and unkeyed `view`s.
#[component]
fn UnkeyedDynamicRoot() -> impl IntoElement {
    let n = DYNAMIC_COUNT.with(Cell::get);
    let mode = DYNAMIC_MODE.with(Cell::get);
    let rev = signal(0u32);
    DYNAMIC_REV.with(|s| s.set(Some(rev)));
    view().child(dynamic(move || {
        let r = rev.get();
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            match mode {
                0 => out.push(plain_leaf().label(format!("{r}:{i}")).into_element()),
                _ if r.is_multiple_of(2) => out.push(text(format!("{r}:{i}")).into_element()),
                _ => out.push(view().into_element()),
            }
        }
        out
    }))
}

fn node_by_test_id(c: &Core<FakeEngine>, id: &str) -> NodeId {
    c.nodes
        .iter()
        .find(|(_, node)| {
            node.props
                .as_deref()
                .is_some_and(|p| p.test_id.as_deref() == Some(id))
        })
        .map(|(_, node)| node.id)
        .unwrap_or_else(|| panic!("no node with test_id {id}"))
}

fn logical_children_ids(c: &Core<FakeEngine>, parent: NodeId) -> Vec<NodeId> {
    let key = c.key(parent).expect("parent");
    c.nodes[key as usize]
        .children
        .iter()
        .map(|&k| c.nodes[k as usize].id)
        .collect()
}

fn test_id_of(c: &Core<FakeEngine>, id: NodeId) -> Option<&str> {
    let key = c.key(id).ok()?;
    c.nodes[key as usize].props.as_deref()?.test_id.as_deref()
}

#[test]
fn js_children_data_structure_handles_threshold_moves_and_wrapped_slices() {
    let mut kids = crate::core::components::JsChildren::default();
    // Insert beyond index threshold (16), alternating front and back to wrap
    // the internal VecDeque ring buffer.
    let mut expected = Vec::new();
    for i in 1..=40u32 {
        if i % 2 == 0 {
            let first = expected.first().copied();
            let (moved, at) = kids.insert_before(i, first);
            assert!(!moved);
            assert_eq!(at, first.map(|_| 0));
            expected.insert(0, i);
        } else {
            let (moved, at) = kids.insert_before(i, None);
            assert!(!moved);
            assert_eq!(at, None);
            expected.push(i);
        }
    }
    assert_eq!(kids.to_vec(), expected);
    assert!(kids.eq_slice(&expected));
    // Subslice comparisons across the VecDeque wrap boundary.
    for start in 0..expected.len() {
        for end in start..=expected.len() {
            assert!(kids.range_eq(start, &expected[start..end]));
        }
    }
    assert!(!kids.range_eq(0, &[999]));

    // Absent lookup and removal reject cleanly.
    assert!(!kids.contains(&999));
    assert_eq!(kids.position(999), None);
    assert!(!kids.remove(999));

    // Move an existing element before another.
    let target = expected[5];
    let anchor = expected[30];
    let (moved, at) = kids.insert_before(target, Some(anchor));
    assert!(moved);
    expected.retain(|&x| x != target);
    let expected_at = expected.iter().position(|&x| x == anchor).unwrap();
    assert_eq!(at, Some(expected_at));
    expected.insert(expected_at, target);
    assert_eq!(kids.to_vec(), expected);

    // Move an existing element before itself: lands at the end.
    let self_move = expected[10];
    let (moved, at) = kids.insert_before(self_move, Some(self_move));
    assert!(moved);
    assert_eq!(at, None);
    expected.retain(|&x| x != self_move);
    expected.push(self_move);
    assert_eq!(kids.to_vec(), expected);

    // Forward drain all the way to empty, then re-populate past threshold.
    for id in expected.drain(..) {
        assert!(kids.remove(id));
        assert!(!kids.contains(&id));
    }
    assert!(kids.is_empty());
    for i in 100..130u32 {
        kids.insert_before(i, None);
    }
    assert_eq!(kids.len(), 30);
    assert!(kids.contains(&129));
}

#[test]
fn children_each_coalesces_js_children_updates_within_a_commit() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<EachHost>();
    c.set_components(registry);

    // Mount the host first so `inst.js_kids` is live before the burst of inserts.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: crate::Prop::Component(std::any::type_name::<EachHost>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    assert!(c.components.instances[&2].js_kids.is_some());

    // Insert 200 JS children in one turn (with a trailing anchor child).
    c.components.js_kids_flushes.set(0);
    let anchor = 4u32;
    let mut ops = vec![
        Op::Create {
            id: anchor,
            tag: Tag::View,
        },
        Op::Insert {
            parent: 2,
            child: anchor,
            before: None,
        },
    ];
    let mut inserted = Vec::new();
    for i in 0..200u32 {
        let id = 6 + i * 2;
        inserted.push(id);
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(Op::Insert {
            parent: 2,
            child: id,
            before: Some(anchor),
        });
    }
    apply(&mut c, ops);
    c.commit().unwrap();

    assert_eq!(
        c.components.js_kids_flushes.get(),
        1,
        "a turn of 201 inserts publishes js_kids once, not once per insert"
    );
    let mut expected = inserted.clone();
    expected.push(anchor);
    assert_eq!(c.components.instances[&2].js_children.to_vec(), expected);
    // Wrappers are mounted in the exact same order.
    let wrappers = logical_children_ids(&c, 2);
    assert_eq!(wrappers.len(), expected.len());
    for (wrapper, child) in wrappers.iter().zip(&expected) {
        assert_eq!(logical_children_ids(&c, *wrapper), vec![*child]);
    }

    // Remove the first 100 children in forward order in one turn: again one flush.
    c.components.js_kids_flushes.set(0);
    let remove_ops: Vec<Op> = inserted[..100]
        .iter()
        .map(|&child| Op::Remove { parent: 2, child })
        .collect();
    apply(&mut c, remove_ops);
    c.commit().unwrap();
    assert_eq!(c.components.js_kids_flushes.get(), 1);
    let remaining: Vec<NodeId> = inserted[100..].iter().copied().chain([anchor]).collect();
    assert_eq!(c.components.instances[&2].js_children.to_vec(), remaining);
    let wrappers = logical_children_ids(&c, 2);
    assert_eq!(wrappers.len(), remaining.len());
    for (wrapper, child) in wrappers.iter().zip(&remaining) {
        assert_eq!(logical_children_ids(&c, *wrapper), vec![*child]);
    }
}

#[test]
fn unwrapped_children_each_replaces_many_js_children_cleanly() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<UnwrappedEachHost>();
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
                prop: crate::Prop::Component(std::any::type_name::<UnwrappedEachHost>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();

    let first_batch: Vec<NodeId> = (0..64u32).map(|i| 4 + i * 2).collect();
    let mut ops = Vec::new();
    for &id in &first_batch {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(Op::Insert {
            parent: 2,
            child: id,
            before: None,
        });
    }
    apply(&mut c, ops);
    c.commit().unwrap();
    assert_eq!(logical_children_ids(&c, 2), first_batch);

    // Replace all 64 with 64 brand-new JS children in one turn.
    let second_batch: Vec<NodeId> = (0..64u32).map(|i| 200 + i * 2).collect();
    let mut ops = Vec::new();
    for &id in &first_batch {
        ops.push(Op::Remove {
            parent: 2,
            child: id,
        });
    }
    for &id in &second_batch {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(Op::Insert {
            parent: 2,
            child: id,
            before: None,
        });
    }
    apply(&mut c, ops);
    c.commit().unwrap();
    assert_eq!(logical_children_ids(&c, 2), second_batch);
}

#[test]
fn nested_each_mounts_appends_updates_and_reorders_without_quadratic_work() {
    for (trailing, use_each_host) in [(false, false), (true, false), (true, true)] {
        NESTED_COUNT.with(|s| s.set(400));
        NESTED_TRAILING.with(|s| s.set(trailing));
        NESTED_EACH_HOST.with(|s| s.set(use_each_host));
        let mut c = core();
        c.mount_root(&Root::of::<NestedEachRoot>());
        c.components.placing_work.set(0);
        c.components.shift_work.set(0);
        c.components.js_kids_flushes.set(0);
        c.commit().unwrap();

        let host = node_by_test_id(&c, "nested-host");
        let max_mount_placing = if trailing { 6 * 400 } else { 0 };
        assert!(
            c.components.placing_work.get() <= max_mount_placing,
            "initial mount into nested host stays O(1) per row: got {} (trailing={trailing}, each={use_each_host})",
            c.components.placing_work.get()
        );
        // With a trailing anchor, each row shifts only that 1 trailing child
        // (400 shifts total, not 400*399/2 = 79,800).
        let max_mount_shifts = if trailing { 800 } else { 0 };
        assert!(
            c.components.shift_work.get() <= max_mount_shifts,
            "initial mount shifts stayed linear: got {} (trailing={trailing}, each={use_each_host})",
            c.components.shift_work.get()
        );
        if use_each_host {
            assert!(
                c.components.js_kids_flushes.get() <= 1,
                "initial mount coalesced js_kids flushes: got {}",
                c.components.js_kids_flushes.get()
            );
        }

        let ids_in_host = |c: &Core<FakeEngine>| -> Vec<String> {
            c.components.instances[&host]
                .js_children
                .iter()
                .map(|&id| test_id_of(c, id).unwrap().to_owned())
                .collect()
        };
        let expected_names = |rows: &[u32]| -> Vec<String> {
            let mut out: Vec<String> = rows.iter().map(|r| format!("row-{r}")).collect();
            if trailing {
                out.push("trailing".to_owned());
            }
            out
        };
        let mut current: Vec<u32> = (0..400).collect();
        assert_eq!(ids_in_host(&c), expected_names(&current));

        let items = NESTED_ITEMS.with(Cell::get).unwrap();

        // 1. Append 1 row: contiguous retained prefix + small tail append -> O(1) placing!
        c.components.placing_work.set(0);
        c.components.shift_work.set(0);
        c.components.js_kids_flushes.set(0);
        current.push(400);
        {
            let _entered = c.components.runtime.enter();
            items.set(current.clone());
        }
        c.commit().unwrap();
        assert_eq!(ids_in_host(&c), expected_names(&current));
        let max_append1_placing = if trailing { 10 } else { 0 };
        assert!(
            c.components.placing_work.get() <= max_append1_placing,
            "appending 1 row in nested each stays O(1): got {} (trailing={trailing}, each={use_each_host})",
            c.components.placing_work.get()
        );
        assert!(
            c.components.shift_work.get() <= 2,
            "appending 1 row shifts at most the trailing anchor: {}",
            c.components.shift_work.get()
        );
        if use_each_host {
            assert_eq!(c.components.js_kids_flushes.get(), 1);
        }

        // 2. Append 50 rows at once: forward tail append -> O(1) per appended row, 1 flush!
        c.components.placing_work.set(0);
        c.components.shift_work.set(0);
        c.components.js_kids_flushes.set(0);
        current.extend(401..451);
        {
            let _entered = c.components.runtime.enter();
            items.set(current.clone());
        }
        c.commit().unwrap();
        assert_eq!(ids_in_host(&c), expected_names(&current));
        let max_append50_placing = if trailing { 6 * 50 } else { 0 };
        assert!(
            c.components.placing_work.get() <= max_append50_placing,
            "appending 50 rows stays O(1) per appended row: got {} (trailing={trailing}, each={use_each_host})",
            c.components.placing_work.get()
        );
        assert!(
            c.components.shift_work.get() <= if trailing { 100 } else { 0 },
            "appending 50 rows shifts linearly: {}",
            c.components.shift_work.get()
        );
        if use_each_host {
            assert_eq!(c.components.js_kids_flushes.get(), 1);
        }

        // 3. Delete 1 row from the middle: survivors are contiguous -> 0 scans, 0 moves!
        c.components.placing_work.set(0);
        c.components.shift_work.set(0);
        current.remove(200);
        {
            let _entered = c.components.runtime.enter();
            items.set(current.clone());
        }
        c.commit().unwrap();
        assert_eq!(ids_in_host(&c), expected_names(&current));
        assert_eq!(c.components.placing_work.get(), 0);

        // 4. Insert 1 row near the front + reorder a subset: preserves exact order.
        current.insert(0, 999);
        current.swap(1, 10);
        current.swap(50, 300);
        {
            let _entered = c.components.runtime.enter();
            items.set(current.clone());
        }
        c.commit().unwrap();
        assert_eq!(ids_in_host(&c), expected_names(&current));

        // 5. Clear all rows: forward removal leaves only the trailing sibling.
        current.clear();
        {
            let _entered = c.components.runtime.enter();
            items.set(current.clone());
        }
        c.commit().unwrap();
        assert_eq!(ids_in_host(&c), expected_names(&current));
    }
}

#[test]
fn releasing_components_visits_only_their_own_regions_independent_of_global_regions() {
    let measure = |bg_regions: usize| -> usize {
        UNMOUNT_COUNT.with(|s| s.set(200));
        BACKGROUND_REGIONS.with(|s| s.set(bg_regions));
        let mut c = core();
        c.mount_root(&Root::of::<PageSwitchRoot>());
        c.commit().unwrap();
        assert_eq!(c.components.regions.len(), 1 + 200 + bg_regions);

        c.components.region_release_work.set(0);
        let show = UNMOUNT_SHOW.with(Cell::get).unwrap();
        {
            let _entered = c.components.runtime.enter();
            show.set(false);
        }
        c.commit().unwrap();
        assert_eq!(c.components.regions.len(), 1 + bg_regions);
        c.components.region_release_work.get()
    };

    let small_bg = measure(10);
    let large_bg = measure(1_000);
    assert_eq!(
        small_bg, 200,
        "200 unmounted components visit only their own 200 regions"
    );
    assert_eq!(
        large_bg, small_bg,
        "unrelated live regions on the surface add zero work to unmounting"
    );
}

#[test]
fn unmounting_nested_component_with_many_children_releases_cleanly() {
    UNMOUNT_COUNT.with(|s| s.set(200));
    let mut c = core();
    c.mount_root(&Root::of::<NestedContentUnmountRoot>());
    c.commit().unwrap();
    let show = UNMOUNT_SHOW.with(Cell::get).unwrap();
    {
        let _entered = c.components.runtime.enter();
        show.set(false);
    }
    c.commit().unwrap();
    // Only the root host and its `when` region remain.
    assert_eq!(c.components.instances.len(), 1);
    assert_eq!(c.components.regions.len(), 1);
}

#[test]
fn live_host_regions_list_does_not_leak_across_repeated_region_churn() {
    NESTED_COUNT.with(|s| s.set(50));
    NESTED_TRAILING.with(|s| s.set(false));
    NESTED_EACH_HOST.with(|s| s.set(false));

    #[component]
    fn ChurnRoot() -> impl IntoElement {
        let rev = signal(0u32);
        DYNAMIC_REV.with(|s| s.set(Some(rev)));
        view().child(dynamic(move || {
            let r = rev.get();
            (0..20)
                .map(|i| when(|| true, move || text(format!("{r}:{i}"))).into_element())
                .collect::<Vec<_>>()
        }))
    }

    let mut c = core();
    c.mount_root(&Root::of::<ChurnRoot>());
    let batch = c.commit().unwrap();
    let host = super::views::root_host(&batch);
    let initial_len = c.components.instances[&host].regions.len();
    assert_eq!(initial_len, 21);

    let rev = DYNAMIC_REV.with(Cell::get).unwrap();
    for r in 1..=10u32 {
        {
            let _entered = c.components.runtime.enter();
            rev.set(r);
        }
        c.commit().unwrap();
        assert_eq!(
            c.components.instances[&host].regions.len(),
            initial_len,
            "host.regions compacts stale ids after each batch (round {r})"
        );
        assert_eq!(c.components.regions.len(), initial_len);
    }
}

#[test]
fn unkeyed_component_and_mismatched_tag_replacement_avoids_quadratic_scans() {
    // 1. Unkeyed Part::Component(_): 0 scans of `old` regardless of N.
    for count in [100, 400] {
        DYNAMIC_COUNT.with(|s| s.set(count));
        DYNAMIC_MODE.with(|s| s.set(0));
        let mut c = core();
        c.mount_root(&Root::of::<UnkeyedDynamicRoot>());
        c.commit().unwrap();

        c.components.match_child_scans.set(0);
        let rev = DYNAMIC_REV.with(Cell::get).unwrap();
        {
            let _entered = c.components.runtime.enter();
            rev.set(1);
        }
        c.commit().unwrap();
        assert_eq!(
            c.components.match_child_scans.get(),
            0,
            "unkeyed components early-exit without scanning old (count={count})"
        );
        assert_eq!(c.components.instances.len(), 1 + count);
    }

    // 2. Unkeyed mismatched tags (`text` -> `view`): scans `old` at most once (N, not N²).
    let mut scans = Vec::new();
    for count in [100, 400] {
        DYNAMIC_COUNT.with(|s| s.set(count));
        DYNAMIC_MODE.with(|s| s.set(1));
        let mut c = core();
        c.mount_root(&Root::of::<UnkeyedDynamicRoot>());
        c.commit().unwrap();

        c.components.match_child_scans.set(0);
        let rev = DYNAMIC_REV.with(Cell::get).unwrap();
        {
            let _entered = c.components.runtime.enter();
            rev.set(1);
        }
        c.commit().unwrap();
        scans.push(c.components.match_child_scans.get());
    }
    assert_eq!(
        scans,
        vec![100, 400],
        "mismatched unkeyed tag scans old once, not once per new child"
    );
}

#[test]
fn unkeyed_matching_still_reuses_later_matching_siblings_after_a_miss() {
    // `[Text, View]` -> `[Input, Text, View]`: Input misses, Text and View
    // must still match and reuse their old nodes.
    #[component]
    fn ShiftTagRoot() -> impl IntoElement {
        let rev = signal(0u32);
        DYNAMIC_REV.with(|s| s.set(Some(rev)));
        view().child(dynamic(move || {
            if rev.get() == 0 {
                vec![
                    text("hello").test_id("t").into_element(),
                    view().test_id("v").into_element(),
                ]
            } else {
                vec![
                    input().test_id("i").into_element(),
                    text("hello").test_id("t").into_element(),
                    view().test_id("v").into_element(),
                ]
            }
        }))
    }

    let mut c = core();
    c.mount_root(&Root::of::<ShiftTagRoot>());
    c.commit().unwrap();
    let old_t = node_by_test_id(&c, "t");
    let old_v = node_by_test_id(&c, "v");

    let rev = DYNAMIC_REV.with(Cell::get).unwrap();
    {
        let _entered = c.components.runtime.enter();
        rev.set(1);
    }
    c.commit().unwrap();
    assert_eq!(node_by_test_id(&c, "t"), old_t, "Text node reused");
    assert_eq!(node_by_test_id(&c, "v"), old_v, "View node reused");
}

/// Benchmarks all four host-children and region paths; run with
/// `cargo test --release -p nsh-core --lib bench_host_children_and_regions -- --ignored --nocapture`.
#[test]
#[ignore]
fn bench_host_children_and_regions() {
    fn median_ms(rounds: usize, mut f: impl FnMut() -> (Duration, usize)) -> (f64, usize) {
        let mut samples: Vec<(f64, usize)> = (0..rounds)
            .map(|_| {
                let (d, items) = f();
                (d.as_secs_f64() * 1e3, items)
            })
            .collect();
        samples.sort_by(|a, b| a.0.total_cmp(&b.0));
        samples[samples.len() / 2]
    }

    // 1. JS Op::Insert and Op::Remove of N children on a plain Rust component host
    //    (`Placement::At`), both appending at end and inserting before a trailing anchor.
    for n in [1_000usize, 4_000] {
        for trailing in [false, true] {
            let (ms, items) = median_ms(3, || {
                let mut c = core();
                let mut registry = Registry::new();
                registry.register::<BoxHost>();
                c.set_components(registry);
                let mut ops = vec![
                    Op::Create {
                        id: 2,
                        tag: Tag::View,
                    },
                    Op::SetProp {
                        id: 2,
                        prop: crate::Prop::Component(std::any::type_name::<BoxHost>().into()),
                    },
                    Op::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                ];
                if trailing {
                    ops.push(Op::Create {
                        id: 4,
                        tag: Tag::View,
                    });
                    ops.push(Op::Insert {
                        parent: 2,
                        child: 4,
                        before: None,
                    });
                }
                apply(&mut c, ops);
                c.commit();

                let before = trailing.then_some(4u32);
                let mut batch_ops = Vec::with_capacity(n * 2);
                for i in 0..n as u32 {
                    let id = 6 + i * 2;
                    batch_ops.push(Op::Create { id, tag: Tag::View });
                    batch_ops.push(Op::Insert {
                        parent: 2,
                        child: id,
                        before,
                    });
                }
                let start = Instant::now();
                apply(&mut c, batch_ops);
                let items = c.commit().map_or(0, |b| b.items.len());
                (start.elapsed(), items)
            });
            println!(
                "js_insert_box_host      n={n:>5} trailing={trailing:<5} | {ms:>9.3} ms | items={items}"
            );
        }

        let (rm_ms, rm_items) = median_ms(3, || {
            let mut c = core();
            let mut registry = Registry::new();
            registry.register::<BoxHost>();
            c.set_components(registry);
            let mut ops = vec![
                Op::Create {
                    id: 2,
                    tag: Tag::View,
                },
                Op::SetProp {
                    id: 2,
                    prop: crate::Prop::Component(std::any::type_name::<BoxHost>().into()),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ];
            for i in 0..n as u32 {
                let id = 4 + i * 2;
                ops.push(Op::Create { id, tag: Tag::View });
                ops.push(Op::Insert {
                    parent: 2,
                    child: id,
                    before: None,
                });
            }
            apply(&mut c, ops);
            c.commit();

            let remove_ops: Vec<Op> = (0..n as u32)
                .map(|i| Op::Remove {
                    parent: 2,
                    child: 4 + i * 2,
                })
                .collect();
            let start = Instant::now();
            apply(&mut c, remove_ops);
            let items = c.commit().map_or(0, |b| b.items.len());
            (start.elapsed(), items)
        });
        println!(
            "js_remove_box_host      n={n:>5}                | {rm_ms:>9.3} ms | items={rm_items}"
        );
    }

    // 2. JS Op::Insert and Op::Remove of N children on a `children_each` host
    //    (`Placement::Each`).
    for n in [500usize, 2_000] {
        let (ms, items) = median_ms(3, || {
            let mut c = core();
            let mut registry = Registry::new();
            registry.register::<EachHost>();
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
                        prop: crate::Prop::Component(std::any::type_name::<EachHost>().into()),
                    },
                    Op::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                ],
            );
            c.commit();

            let mut batch_ops = Vec::with_capacity(n * 2);
            for i in 0..n as u32 {
                let id = 4 + i * 2;
                batch_ops.push(Op::Create { id, tag: Tag::View });
                batch_ops.push(Op::Insert {
                    parent: 2,
                    child: id,
                    before: None,
                });
            }
            let start = Instant::now();
            apply(&mut c, batch_ops);
            let items = c.commit().map_or(0, |b| b.items.len());
            (start.elapsed(), items)
        });
        println!("js_insert_each_host     n={n:>5}                | {ms:>9.3} ms | items={items}");
    }

    // 3. Nested `<Each>` (`nested == true`) inside `BoxHost`: mount, append 1 (×20),
    //    and unmount component with N children.
    for n in [1_000usize, 4_000] {
        let (mount_ms, mount_items) = median_ms(3, || {
            NESTED_COUNT.with(|s| s.set(n));
            NESTED_TRAILING.with(|s| s.set(false));
            NESTED_EACH_HOST.with(|s| s.set(false));
            let mut c = core();
            let start = Instant::now();
            c.mount_root(&Root::of::<NestedEachRoot>());
            let items = c.commit().map_or(0, |b| b.items.len());
            (start.elapsed(), items)
        });
        println!(
            "nested_each_mount       n={n:>5}                | {mount_ms:>9.3} ms | items={mount_items}"
        );

        let (append_ms, append_items) = median_ms(3, || {
            NESTED_COUNT.with(|s| s.set(n));
            NESTED_TRAILING.with(|s| s.set(false));
            NESTED_EACH_HOST.with(|s| s.set(false));
            let mut c = core();
            c.mount_root(&Root::of::<NestedEachRoot>());
            c.commit();
            let items_sig = NESTED_ITEMS.with(Cell::get).unwrap();
            let mut rows: Vec<u32> = (0..n as u32).collect();
            let mut total_items = 0;
            let start = Instant::now();
            for extra in 0..20u32 {
                rows.push(n as u32 + extra);
                {
                    let _entered = c.components.runtime.enter();
                    items_sig.set(rows.clone());
                }
                total_items += c.commit().map_or(0, |b| b.items.len());
            }
            (start.elapsed(), total_items)
        });
        println!(
            "nested_each_append_20x  n={n:>5}                | {append_ms:>9.3} ms | items={append_items}"
        );

        let (unmount_ms, unmount_items) = median_ms(3, || {
            UNMOUNT_COUNT.with(|s| s.set(n));
            let mut c = core();
            c.mount_root(&Root::of::<NestedContentUnmountRoot>());
            c.commit();
            let show = UNMOUNT_SHOW.with(Cell::get).unwrap();
            let start = Instant::now();
            {
                let _entered = c.components.runtime.enter();
                show.set(false);
            }
            let items = c.commit().map_or(0, |b| b.items.len());
            (start.elapsed(), items)
        });
        println!(
            "nested_content_unmount  n={n:>5}                | {unmount_ms:>9.3} ms | items={unmount_items}"
        );
    }

    // 4. Mass component unmount (`release_regions`) with background regions live.
    for n in [1_000usize, 4_000] {
        let (ms, items) = median_ms(3, || {
            UNMOUNT_COUNT.with(|s| s.set(n));
            BACKGROUND_REGIONS.with(|s| s.set(2_000));
            let mut c = core();
            c.mount_root(&Root::of::<PageSwitchRoot>());
            c.commit();
            let show = UNMOUNT_SHOW.with(Cell::get).unwrap();
            let start = Instant::now();
            {
                let _entered = c.components.runtime.enter();
                show.set(false);
            }
            let items = c.commit().map_or(0, |b| b.items.len());
            (start.elapsed(), items)
        });
        println!("release_regions_unmount n={n:>5} bg=2000        | {ms:>9.3} ms | items={items}");
    }

    // 5. Unkeyed `Part::Component(_)` replacement in `dynamic` (`match_child`).
    for n in [1_000usize, 4_000] {
        let (ms, items) = median_ms(3, || {
            DYNAMIC_COUNT.with(|s| s.set(n));
            DYNAMIC_MODE.with(|s| s.set(0));
            let mut c = core();
            c.mount_root(&Root::of::<UnkeyedDynamicRoot>());
            c.commit();
            let rev = DYNAMIC_REV.with(Cell::get).unwrap();
            let start = Instant::now();
            {
                let _entered = c.components.runtime.enter();
                rev.set(1);
            }
            let items = c.commit().map_or(0, |b| b.items.len());
            (start.elapsed(), items)
        });
        println!("unkeyed_component_swap  n={n:>5}                | {ms:>9.3} ms | items={items}");
    }
}

/// A JS child moved into a new view of JS's (`<If>` switching from the
/// bare child to the child in a wrapper) leaves its host, in any order of
/// JS's ops: JS's own move inserts it into the wrapper with no `Remove`
/// from the host, and a row the host releases afterwards leaves it in the
/// wrapper (#5306). Moving it back puts it in the host again.
#[test]
fn a_js_child_moved_into_a_view_of_js_leaves_its_host() {
    fn host_with_leaf<C: Component>() -> Core<FakeEngine> {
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
                    prop: crate::Prop::Component(std::any::type_name::<C>().into()),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                Op::Create {
                    id: 4,
                    tag: Tag::View,
                },
                Op::Insert {
                    parent: 2,
                    child: 4,
                    before: None,
                },
            ],
        );
        c.commit().unwrap();
        c
    }
    let (leaf, wrapper) = (4, 6);
    let orders = || -> [(&str, Vec<Op>); 4] {
        [
            // What `<If>` sends: the wrapper is built, then inserted.
            (
                "moved, then wrapper inserted",
                vec![
                    Op::Create {
                        id: wrapper,
                        tag: Tag::View,
                    },
                    Op::Insert {
                        parent: wrapper,
                        child: leaf,
                        before: None,
                    },
                    Op::Insert {
                        parent: 2,
                        child: wrapper,
                        before: None,
                    },
                ],
            ),
            (
                "wrapper inserted, then moved",
                vec![
                    Op::Create {
                        id: wrapper,
                        tag: Tag::View,
                    },
                    Op::Insert {
                        parent: 2,
                        child: wrapper,
                        before: Some(leaf),
                    },
                    Op::Insert {
                        parent: wrapper,
                        child: leaf,
                        before: None,
                    },
                ],
            ),
            (
                "removed first",
                vec![
                    Op::Remove {
                        parent: 2,
                        child: leaf,
                    },
                    Op::Create {
                        id: wrapper,
                        tag: Tag::View,
                    },
                    Op::Insert {
                        parent: wrapper,
                        child: leaf,
                        before: None,
                    },
                    Op::Insert {
                        parent: 2,
                        child: wrapper,
                        before: None,
                    },
                ],
            ),
            (
                "wrapper inserted, removed, moved",
                vec![
                    Op::Create {
                        id: wrapper,
                        tag: Tag::View,
                    },
                    Op::Insert {
                        parent: 2,
                        child: wrapper,
                        before: Some(leaf),
                    },
                    Op::Remove {
                        parent: 2,
                        child: leaf,
                    },
                    Op::Insert {
                        parent: wrapper,
                        child: leaf,
                        before: None,
                    },
                ],
            ),
        ]
    };
    for wrapped in [false, true] {
        for (name, ops) in orders() {
            let mut c = if wrapped {
                host_with_leaf::<EachHost>()
            } else {
                host_with_leaf::<UnwrappedEachHost>()
            };
            apply(&mut c, ops);
            c.commit().unwrap();
            let what = format!("{name} (wrapped rows: {wrapped})");
            assert_eq!(
                c.components.instances[&2].js_children.to_vec(),
                [wrapper],
                "{what}"
            );
            assert_eq!(
                logical_children_ids(&c, wrapper),
                [leaf],
                "{what}: the leaf is in the wrapper"
            );
            let placed = logical_children_ids(&c, 2);
            let rows: Vec<NodeId> = if wrapped {
                placed
                    .iter()
                    .flat_map(|&row| logical_children_ids(&c, row))
                    .collect()
            } else {
                placed
            };
            assert_eq!(rows, [wrapper], "{what}: the host places the wrapper alone");

            // And back: the leaf bare in the host again.
            apply(
                &mut c,
                vec![
                    Op::Remove {
                        parent: 2,
                        child: wrapper,
                    },
                    Op::Insert {
                        parent: 2,
                        child: leaf,
                        before: None,
                    },
                    Op::Release { id: wrapper },
                ],
            );
            c.commit().unwrap();
            assert_eq!(
                c.components.instances[&2].js_children.to_vec(),
                [leaf],
                "{what}"
            );
            let placed = logical_children_ids(&c, 2);
            let rows: Vec<NodeId> = if wrapped {
                placed
                    .iter()
                    .flat_map(|&row| logical_children_ids(&c, row))
                    .collect()
            } else {
                placed
            };
            assert_eq!(rows, [leaf], "{what}: back in the host");
            assert!(c.components.left_each.is_empty(), "{what}");
        }
    }

    // A child that comes and goes before its host renders leaves no entry
    // that would spare it a detach later.
    let mut c = host_with_leaf::<EachHost>();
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
                child: 8,
            },
        ],
    );
    let _ = c.commit();
    assert!(c.components.left_each.is_empty());
}
