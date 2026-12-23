//! Unit tests and micro-benchmark for O(1) in-place Rust `each()` placeholder
//! materialization.

use std::{cell::Cell, time::Instant};

use super::*;
use crate::{element::Root, prelude::*};

thread_local! {
    static ITEM_CLONES: Cell<usize> = const { Cell::new(0) };
    static ITEMS_READS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Debug, PartialEq, Eq)]
struct TrackedItem {
    id: u32,
    title: String,
    subtitle: String,
}

impl TrackedItem {
    fn new(id: u32) -> Self {
        Self {
            id,
            title: format!("Item {id}"),
            subtitle: format!("Subtitle for row {id}"),
        }
    }
}

impl Clone for TrackedItem {
    fn clone(&self) -> Self {
        ITEM_CLONES.with(|n| n.set(n.get() + 1));
        Self {
            id: self.id,
            title: self.title.clone(),
            subtitle: self.subtitle.clone(),
        }
    }
}

#[derive(Clone, Copy)]
struct TrackedControls {
    items: Signal<Vec<TrackedItem>>,
    show: Signal<bool>,
}

thread_local! {
    static TRACKED_COUNT: Cell<u32> = const { Cell::new(0) };
    static TRACKED_WITH_EDGES: Cell<bool> = const { Cell::new(false) };
    static TRACKED_CONTROLS: Cell<Option<TrackedControls>> = const { Cell::new(None) };
    static TRACKED_MADE: Cell<usize> = const { Cell::new(0) };
    static TRACKED_DISPOSED: Cell<usize> = const { Cell::new(0) };
}

#[component]
fn TrackedList() -> impl IntoElement {
    let count = TRACKED_COUNT.with(Cell::get);
    let with_edges = TRACKED_WITH_EDGES.with(Cell::get);
    let items = signal((0..count).map(TrackedItem::new).collect::<Vec<_>>());
    let show = signal(true);
    TRACKED_CONTROLS.with(|c| c.set(Some(TrackedControls { items, show })));

    let list_view = move || {
        let mut col = view().test_id("list-col");
        if with_edges {
            col = col.child(view().test_id("header").h(px(20.0)));
        }
        col = col.child(each(
            move || {
                ITEMS_READS.with(|n| n.set(n.get() + 1));
                items.get()
            },
            |item| item.id,
            move |item, index| {
                let id = item.with_untracked(|it| it.id);
                TRACKED_MADE.with(|n| n.set(n.get() + 1));
                cleanup(|| TRACKED_DISPOSED.with(|n| n.set(n.get() + 1)));
                view()
                    .test_id(&format!("row-{id}"))
                    .h(px(44.0))
                    .child(text(move || {
                        let idx = index.get();
                        item.with(|it| format!("{idx}:{} ({})", it.title, it.subtitle))
                    }))
            },
        ));
        if with_edges {
            col = col.child(view().test_id("footer").h(px(20.0)));
        }
        col
    };

    scroll().size_full().child(when(show, list_view))
}

fn find_scroll(c: &Core<FakeEngine>) -> NodeId {
    c.nodes
        .iter()
        .find_map(|(_, n)| (n.kind == Kind::Scroll).then_some(n.id))
        .expect("scroll view")
}

fn find_by_test_id(c: &Core<FakeEngine>, test_id: &str) -> Option<NodeId> {
    c.nodes.iter().find_map(|(_, n)| {
        n.props
            .as_ref()
            .is_some_and(|p| p.test_id.as_deref() == Some(test_id))
            .then_some(n.id)
    })
}

fn logical_children_ids(c: &Core<FakeEngine>, parent: NodeId) -> Vec<NodeId> {
    let key = c.key(parent).expect("parent key");
    c.nodes[key as usize]
        .children
        .iter()
        .map(|&k| c.nodes[k as usize].id)
        .collect()
}

fn layout_children_ids(c: &Core<FakeEngine>, parent: NodeId) -> Vec<NodeId> {
    let key = c.key(parent).expect("parent key");
    let layout = c.nodes[key as usize].layout.expect("parent layout");
    c.layout
        .children(layout)
        .iter()
        .map(|&l| {
            c.nodes
                .iter()
                .find_map(|(_, n)| (n.layout == Some(l)).then_some(n.id))
                .expect("layout node belongs to a Core node")
        })
        .collect()
}

fn child_test_ids(c: &Core<FakeEngine>, parent: NodeId) -> Vec<Option<String>> {
    let key = c.key(parent).expect("parent key");
    c.nodes[key as usize]
        .children
        .iter()
        .map(|&k| {
            c.nodes[k as usize]
                .props
                .as_ref()
                .and_then(|p| p.test_id.as_deref().map(str::to_owned))
        })
        .collect()
}

fn node_text(c: &Core<FakeEngine>, id: NodeId) -> String {
    let key = c.key(id).expect("node key");
    let mut out = String::new();
    let mut stack = vec![key];
    while let Some(k) = stack.pop() {
        let n = &c.nodes[k as usize];
        if let Some(run_id) = c.folded.get(&k)
            && let Some(run) = c.runs.get(run_id)
        {
            out.push_str(&run.text);
        }
        if matches!(n.kind, Kind::Text | Kind::RawText) {
            out.push_str(&n.text);
        }
        for &child in n.children.iter().rev() {
            stack.push(child);
        }
    }
    out
}

fn mount_tracked(count: u32, with_edges: bool) -> (Core<FakeEngine>, NodeId, NodeId) {
    TRACKED_COUNT.with(|c| c.set(count));
    TRACKED_WITH_EDGES.with(|e| e.set(with_edges));
    TRACKED_MADE.with(|n| n.set(0));
    TRACKED_DISPOSED.with(|n| n.set(0));
    ITEMS_READS.with(|n| n.set(0));
    ITEM_CLONES.with(|n| n.set(0));

    let mut c = core();
    c.mount_root(&Root::of::<TrackedList>());
    while c.commit().is_some() {}
    let scroll = find_scroll(&c);
    let col = find_by_test_id(&c, "list-col").expect("list-col");
    (c, scroll, col)
}

/// Scrolling and materializing placeholders in a 1,000-row Rust `each()` must
/// NEVER re-run the `items` getter, must perform ZERO `T::clone()` calls, and
/// must swap nodes in place with zero reorder plans, shifts, or host sweeps.
#[test]
fn placeholder_materialization_does_not_reread_items_or_clone_or_shift() {
    for with_edges in [false, true] {
        let (mut c, scroll, col) = mount_tracked(1_000, with_edges);
        assert_eq!(
            ITEMS_READS.with(Cell::get),
            1,
            "initial mount reads items once (with_edges={with_edges})"
        );
        let initial_made = TRACKED_MADE.with(Cell::get);
        assert_eq!(
            initial_made, 32,
            "only the first EAGER_ROWS rows should be materialized initially"
        );

        // Reset counters after initial mount.
        ITEM_CLONES.with(|n| n.set(0));
        c.components.reorder_batch_plans.set(0);
        c.components.placing_work.set(0);
        c.components.shift_work.set(0);
        c.components.cleanup_work = Default::default();

        // Scroll down in several steps to materialize placeholders in batches.
        for step in 1..=10 {
            let y = step as f32 * 440.0;
            c.set_scroll_offset(scroll, point(px(0.0), px(y)), u32::MAX);
            while c.commit().is_some() {}
        }

        let after_made = TRACKED_MADE.with(Cell::get);
        assert!(
            after_made > initial_made + 50,
            "scrolling should have materialized many placeholders (made={after_made})"
        );
        assert_eq!(
            ITEMS_READS.with(Cell::get),
            1,
            "items getter must NOT re-run on placeholder materialization (with_edges={with_edges})"
        );
        assert_eq!(
            ITEM_CLONES.with(Cell::get),
            0,
            "zero TrackedItem::clone() calls during placeholder materialization (with_edges={with_edges})"
        );
        assert_eq!(
            c.components.reorder_batch_plans.get(),
            0,
            "in-place swap must not run reorder_batch_plans"
        );
        assert_eq!(
            c.components.shift_work.get(),
            0,
            "in-place swap must not shift parent.children"
        );
        assert_eq!(
            c.components.cleanup_work.scans, 0,
            "replacing bare placeholders must not trigger host-wide binding sweeps"
        );

        // Verify logical children and layout children stay in exact 1:1 sync.
        let logical = logical_children_ids(&c, col);
        let layout = layout_children_ids(&c, col);
        assert_eq!(logical, layout);
        let expected_len = 1_000 + if with_edges { 2 } else { 0 };
        assert_eq!(logical.len(), expected_len);
        if with_edges {
            let ids = child_test_ids(&c, col);
            assert_eq!(ids.first().and_then(|s| s.as_deref()), Some("header"));
            assert_eq!(ids.last().and_then(|s| s.as_deref()), Some("footer"));
        }
        // Verify a materialized row in the middle has exact text and index.
        let row_80 = find_by_test_id(&c, "row-80").expect("row 80 materialized");
        assert_eq!(node_text(&c, row_80), "80:Item 80 (Subtitle for row 80)");
    }
}

/// Out-of-order materialization (middle, end, near-start) followed by filter,
/// reverse, insert, delete, clear, and unmount keeps exact DOM/layout order
/// and disposes every materialized row owner without leaks.
#[test]
fn interleaved_materialization_and_mutations_preserve_order_and_dispose_owners() {
    let (mut c, _scroll, col) = mount_tracked(200, true);
    let offset = 1; // "header" is child 0

    // Materialize out-of-order placeholders: last (199), middle (100), early (32), 150.
    for &idx in &[199usize, 100, 32, 150] {
        let col_key = c.key(col).unwrap();
        let placeholder_key = c.nodes[col_key as usize].children[offset + idx];
        assert!(
            c.nodes[placeholder_key as usize].placeholder,
            "row {idx} should start as placeholder"
        );
        c.ask_row(placeholder_key);
        while c.commit().is_some() {}
    }

    assert_eq!(ITEMS_READS.with(Cell::get), 1);
    assert_eq!(TRACKED_MADE.with(Cell::get), 32 + 4);
    assert_eq!(TRACKED_DISPOSED.with(Cell::get), 0);

    // Check materialized rows sit at their exact slots and have exact indices.
    let ids = child_test_ids(&c, col);
    assert_eq!(ids[0].as_deref(), Some("header"));
    assert_eq!(ids[offset + 32].as_deref(), Some("row-32"));
    assert_eq!(ids[offset + 100].as_deref(), Some("row-100"));
    assert_eq!(ids[offset + 150].as_deref(), Some("row-150"));
    assert_eq!(ids[offset + 199].as_deref(), Some("row-199"));
    assert_eq!(ids[offset + 200].as_deref(), Some("footer"));
    assert_eq!(logical_children_ids(&c, col), layout_children_ids(&c, col));

    let row_199 = find_by_test_id(&c, "row-199").unwrap();
    assert_eq!(
        node_text(&c, row_199),
        "199:Item 199 (Subtitle for row 199)"
    );

    // Filter to even ids only (100 rows left) and reverse them.
    let controls = TRACKED_CONTROLS.with(Cell::get).unwrap();
    {
        let _entered = c.components.runtime.enter();
        controls.items.update(|list| {
            list.retain(|it| it.id % 2 == 0);
            list.reverse();
        });
    }
    while c.commit().is_some() {}

    // Odd rows among the 36 materialized rows were disposed:
    // 16 odd rows in 0..32 plus row 199 = 17 disposed.
    assert_eq!(TRACKED_DISPOSED.with(Cell::get), 17);
    assert_eq!(logical_children_ids(&c, col).len(), 102);
    assert_eq!(logical_children_ids(&c, col), layout_children_ids(&c, col));

    // Row 150 (was index 150) is now at index (198 - 150) / 2 = 24 in reversed even list!
    let row_150 = find_by_test_id(&c, "row-150").unwrap();
    assert_eq!(node_text(&c, row_150), "24:Item 150 (Subtitle for row 150)");

    // Materialize a still-pending row after the filter+reverse (e.g. index 50 -> id 98).
    let col_key = c.key(col).unwrap();
    let p_key = c.nodes[col_key as usize].children[offset + 50];
    assert!(c.nodes[p_key as usize].placeholder);
    c.ask_row(p_key);
    while c.commit().is_some() {}
    let row_98 =
        find_by_test_id(&c, "row-98").expect("row 98 materialized at its post-reverse index");
    assert_eq!(node_text(&c, row_98), "50:Item 98 (Subtitle for row 98)");

    // Clear items: every remaining materialized row must be disposed.
    {
        let _entered = c.components.runtime.enter();
        controls.items.set(Vec::new());
    }
    while c.commit().is_some() {}
    assert_eq!(
        TRACKED_DISPOSED.with(Cell::get),
        TRACKED_MADE.with(Cell::get),
        "clearing must dispose every materialized row owner"
    );
    assert_eq!(
        child_test_ids(&c, col),
        vec![Some("header".to_owned()), Some("footer".to_owned())]
    );

    // Repopulate, materialize one placeholder, then unmount the whole `when` branch.
    {
        let _entered = c.components.runtime.enter();
        controls
            .items
            .set((1000..1060).map(TrackedItem::new).collect());
    }
    while c.commit().is_some() {}
    let col_key = c.key(col).unwrap();
    let p_key = c.nodes[col_key as usize].children[offset + 45];
    assert!(c.nodes[p_key as usize].placeholder);
    c.ask_row(p_key);
    while c.commit().is_some() {}
    assert!(find_by_test_id(&c, "row-1045").is_some());

    {
        let _entered = c.components.runtime.enter();
        controls.show.set(false);
    }
    while c.commit().is_some() {}
    assert_eq!(
        TRACKED_DISPOSED.with(Cell::get),
        TRACKED_MADE.with(Cell::get),
        "unmounting must dispose every materialized row owner"
    );
}

/// Asking a placeholder whose row is removed by an `items` update before
/// `make_rust_rows` or in the same batch must not panic or leak owners.
#[test]
fn asking_removed_placeholder_is_ignored_cleanly() {
    let (mut c, _scroll, col) = mount_tracked(80, false);
    let controls = TRACKED_CONTROLS.with(Cell::get).unwrap();

    // Case 1: `ask_row` queued, then `items` removes that row before commit.
    let col_key = c.key(col).unwrap();
    let p50 = c.nodes[col_key as usize].children[50];
    assert!(c.nodes[p50 as usize].placeholder);
    c.ask_row(p50);
    {
        let _entered = c.components.runtime.enter();
        controls.items.update(|list| {
            list.retain(|it| it.id != 50);
        });
    }
    while c.commit().is_some() {}
    assert!(find_by_test_id(&c, "row-50").is_none());
    assert_eq!(logical_children_ids(&c, col).len(), 79);
    assert_eq!(logical_children_ids(&c, col), layout_children_ids(&c, col));

    // Case 2: Both `ask_row` and `items` removal happen inside a single batch.
    let col_key = c.key(col).unwrap();
    let p60 = c.nodes[col_key as usize].children[59]; // id 60 shifted to 59
    assert!(c.nodes[p60 as usize].placeholder);
    let ask_cb = c
        .rust_rows
        .remove(&c.nodes[p60 as usize].id)
        .expect("ask callback");
    {
        let _entered = c.components.runtime.enter();
        crate::element::batch(|| {
            ask_cb();
            controls.items.update(|list| {
                list.retain(|it| it.id != 60);
            });
        });
    }
    while c.commit().is_some() {}
    assert!(find_by_test_id(&c, "row-60").is_none());
    assert_eq!(logical_children_ids(&c, col).len(), 78);
    assert_eq!(logical_children_ids(&c, col), layout_children_ids(&c, col));

    // Unmount and confirm zero leaked owners.
    {
        let _entered = c.components.runtime.enter();
        controls.show.set(false);
    }
    while c.commit().is_some() {}
    assert_eq!(
        TRACKED_DISPOSED.with(Cell::get),
        TRACKED_MADE.with(Cell::get)
    );
}

#[derive(Clone, Copy)]
struct EdgeControls {
    items: Signal<Vec<u32>>,
    toggle: Signal<bool>,
    nested_extra: Signal<Vec<u32>>,
}

thread_local! {
    static EDGE_CONTROLS: Cell<Option<EdgeControls>> = const { Cell::new(None) };
    static EDGE_MADE: Cell<usize> = const { Cell::new(0) };
    static EDGE_DISPOSED: Cell<usize> = const { Cell::new(0) };
}

/// Exercises rows that produce:
/// - 0 elements (`id % 4 == 0`)
/// - 2 elements (`id % 4 == 1`)
/// - a `when()` dynamic region (`id % 4 == 2`)
/// - a nested `each()` region (`id % 4 == 3`)
#[component]
fn EdgeCaseList() -> impl IntoElement {
    let items = signal((0u32..80).collect::<Vec<_>>());
    let toggle = signal(true);
    let nested_extra = signal(vec![0u32, 1]);
    EDGE_CONTROLS.with(|c| {
        c.set(Some(EdgeControls {
            items,
            toggle,
            nested_extra,
        }))
    });

    scroll()
        .size_full()
        .child(view().test_id("edge-col").child(each(
            items,
            |id| *id,
            move |id, _| {
                let id = id.get_untracked();
                EDGE_MADE.with(|n| n.set(n.get() + 1));
                cleanup(|| EDGE_DISPOSED.with(|n| n.set(n.get() + 1)));
                match id % 4 {
                    0 => Vec::<AnyElement>::new(),
                    1 => vec![
                        view()
                            .test_id(&format!("multi-{id}-a"))
                            .h(px(44.0))
                            .into_element(),
                        view()
                            .test_id(&format!("multi-{id}-b"))
                            .h(px(44.0))
                            .into_element(),
                    ],
                    2 => vec![
                        when(toggle, move || {
                            view().test_id(&format!("when-{id}")).h(px(44.0))
                        })
                        .into_element(),
                    ],
                    _ => vec![each(
                        nested_extra,
                        |sub| *sub,
                        move |sub, _| {
                            let sub = sub.get_untracked();
                            view().test_id(&format!("nested-{id}-{sub}")).h(px(44.0))
                        },
                    )],
                }
            },
        )))
}

/// Edge cases: 0-element rows, multi-element rows, `when()` rows, and nested
/// `each()` rows materializing as placeholders, plus subsequent updates to the
/// inner regions whose anchors pointed to a later placeholder that materialized.
#[test]
fn edge_cases_empty_multi_dynamic_and_nested_each_placeholders() {
    EDGE_MADE.with(|n| n.set(0));
    EDGE_DISPOSED.with(|n| n.set(0));

    let mut c = core();
    c.mount_root(&Root::of::<EdgeCaseList>());
    while c.commit().is_some() {}
    let col = find_by_test_id(&c, "edge-col").expect("edge-col");
    let controls = EDGE_CONTROLS.with(Cell::get).unwrap();
    let initial_placeholders = {
        let col_key = c.key(col).unwrap();
        c.nodes[col_key as usize]
            .children
            .iter()
            .filter(|&&k| c.nodes[k as usize].placeholder)
            .count()
    };
    assert_eq!(
        initial_placeholders, 48,
        "rows 32..80 should all start as placeholders below the 960pt culling window"
    );

    // Find all remaining placeholders in `edge-col` and materialize rows 40..48
    // (covering 0-element, 2-element, `when`, and nested `each` rows in order,
    // including replacing the placeholder directly AFTER a `when` and nested `each`).
    for target_row in 40u32..48 {
        // Locate the current placeholder corresponding to `target_row` by walking
        // the remaining placeholders (before materializing 40..48, placeholders
        // start right after the eager rows' expanded nodes).
        let col_key = c.key(col).unwrap();
        let placeholders: Vec<Key> = c.nodes[col_key as usize]
            .children
            .iter()
            .copied()
            .filter(|&k| c.nodes[k as usize].placeholder)
            .collect();
        // Since we materialize 40, 41, ..., 47 in order while 32..40 remain
        // placeholders, index `40 - 32 = 8` is always the next target!
        let p_key = placeholders[8];
        let _ = target_row;
        c.ask_row(p_key);
        while c.commit().is_some() {}
    }

    assert_eq!(logical_children_ids(&c, col), layout_children_ids(&c, col));

    // Verify all expected nodes exist in exact order among `edge-col`'s children.
    let present: Vec<String> = child_test_ids(&c, col).into_iter().flatten().collect();
    let expected_slice = [
        "multi-41-a",
        "multi-41-b",
        "when-42",
        "nested-43-0",
        "nested-43-1",
        "multi-45-a",
        "multi-45-b",
        "when-46",
        "nested-47-0",
        "nested-47-1",
    ];
    let start = present
        .iter()
        .position(|s| s == "multi-41-a")
        .expect("multi-41-a present");
    assert_eq!(
        &present[start..start + expected_slice.len()],
        &expected_slice[..],
        "0-element, 2-element, when(), and nested each() rows must land in exact order"
    );

    // Now mutate BOTH the `when()` toggle AND the nested `each()` items!
    // Their anchors previously pointed at placeholder 43/44/47/48 which were
    // replaced; verify they re-insert in the exact same positions!
    {
        let _entered = c.components.runtime.enter();
        controls.toggle.set(false);
        controls.nested_extra.set(vec![0, 1, 2]);
    }
    while c.commit().is_some() {}
    {
        let _entered = c.components.runtime.enter();
        controls.toggle.set(true);
    }
    while c.commit().is_some() {}

    assert_eq!(logical_children_ids(&c, col), layout_children_ids(&c, col));
    let present_after: Vec<String> = child_test_ids(&c, col).into_iter().flatten().collect();
    let expected_after = [
        "multi-41-a",
        "multi-41-b",
        "when-42",
        "nested-43-0",
        "nested-43-1",
        "nested-43-2",
        "multi-45-a",
        "multi-45-b",
        "when-46",
        "nested-47-0",
        "nested-47-1",
        "nested-47-2",
    ];
    let start = present_after
        .iter()
        .position(|s| s == "multi-41-a")
        .expect("multi-41-a present after region updates");
    assert_eq!(
        &present_after[start..start + expected_after.len()],
        &expected_after[..],
        "inner regions whose trailing placeholder materialized must keep valid anchors"
    );

    // Clear all items and verify every materialized row owner is disposed.
    {
        let _entered = c.components.runtime.enter();
        controls.items.set(Vec::new());
    }
    while c.commit().is_some() {}
    assert_eq!(EDGE_DISPOSED.with(Cell::get), EDGE_MADE.with(Cell::get));
    assert!(logical_children_ids(&c, col).is_empty());
}

/// Micro-benchmark for Rust `each()` placeholder materialization in a scroll
/// view: 3,000 and 10,000 rows, materializing 25 batches of 20 placeholders
/// each.
///
/// Run with:
/// `cargo test --release -p nsh-core --lib bench_rust_each_placeholder_materialize -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_rust_each_placeholder_materialize() {
    println!(
        "rust each placeholder materialization (25 batches x 20 rows): total ms | us/batch | us/row | items_reads | clones | plans | shifts"
    );
    for rows in [3_000u32, 10_000u32] {
        let (mut c, _scroll, col) = mount_tracked(rows, false);
        assert_eq!(ITEMS_READS.with(Cell::get), 1);

        ITEM_CLONES.with(|n| n.set(0));
        c.components.reorder_batch_plans.set(0);
        c.components.shift_work.set(0);
        c.components.cleanup_work = Default::default();

        let batches = 25usize;
        let batch_size = 20usize;
        let start_row = 100usize;
        let start = Instant::now();
        let mut materialized = 0usize;

        for b in 0..batches {
            let base = start_row + b * batch_size;
            let col_key = c.key(col).unwrap();
            let keys: Vec<Key> = (base..base + batch_size)
                .map(|i| c.nodes[col_key as usize].children[i])
                .collect();
            for k in keys {
                if c.nodes[k as usize].placeholder {
                    c.ask_row(k);
                    materialized += 1;
                }
            }
            while c.commit().is_some() {}
        }

        let elapsed = start.elapsed();
        let total_ms = elapsed.as_secs_f64() * 1e3;
        let us_per_batch = elapsed.as_secs_f64() * 1e6 / batches as f64;
        let us_per_row = elapsed.as_secs_f64() * 1e6 / materialized.max(1) as f64;
        println!(
            "{rows:>6} rows ({materialized:>3} rows) | {total_ms:>8.2} ms | {us_per_batch:>8.1} us/batch | {us_per_row:>6.2} us/row | reads={} | clones={} | plans={} | shifts={}",
            ITEMS_READS.with(Cell::get),
            ITEM_CLONES.with(Cell::get),
            c.components.reorder_batch_plans.get(),
            c.components.shift_work.get(),
        );
        assert_eq!(materialized, batches * batch_size);
        assert_eq!(ITEMS_READS.with(Cell::get), 1);
        assert_eq!(ITEM_CLONES.with(Cell::get), 0);
        assert_eq!(c.components.reorder_batch_plans.get(), 0);
        assert_eq!(c.components.shift_work.get(), 0);
    }
}

thread_local! {
    static WINDOW: Cell<Option<Signal<std::ops::Range<usize>>>> = const { Cell::new(None) };
}

/// The rows of a window over a long list, each placed where it is in the
/// list (`position: absolute`), as a virtualized view places its rows.
#[component]
fn AbsoluteRows() -> impl IntoElement {
    let window = signal(0..60usize);
    WINDOW.with(|w| w.set(Some(window)));
    scroll().size_full().child(
        view()
            .test_id("rows")
            .relative()
            .h(px(1_000.0 * 20.0))
            .child(each(
                move || window.get().collect::<Vec<_>>(),
                |row: &usize| *row,
                |row, _| {
                    let row = row.get_untracked();
                    view()
                        .test_id(&format!("row-{row}"))
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(row as f32 * 20.0))
                        .h(px(20.0))
                },
            )),
    )
}

/// A placeholder stands in the flow of its column for a row not made yet:
/// rows placed absolutely leave the column no flow to estimate them in, so
/// their placeholders would wait at its top, far from where their rows go,
/// and a window scrolled down the column would show none of those rows.
#[test]
fn placeholders_of_absolutely_placed_rows_ask_for_their_rows() {
    let mut c = core();
    c.mount_root(&Root::of::<AbsoluteRows>());
    while c.commit().is_some() {}
    let scroll = find_scroll(&c);
    let rows = find_by_test_id(&c, "rows").expect("rows");
    let window = WINDOW.with(Cell::get).expect("window");
    let placeholders = |c: &Core<FakeEngine>| {
        let key = c.key(rows).unwrap();
        c.nodes[key as usize]
            .children
            .iter()
            .filter(|&&k| c.nodes[k as usize].placeholder)
            .count()
    };
    assert_eq!(placeholders(&c), 0);
    // The window moves down the list with the scroll view.
    c.set_scroll_offset(scroll, point(px(0.0), px(500.0 * 20.0)), u32::MAX);
    {
        let _entered = c.components.runtime.enter();
        window.set(490..550);
    }
    while c.commit().is_some() {}
    assert_eq!(placeholders(&c), 0);
    for row in 490..550 {
        let id = find_by_test_id(&c, &format!("row-{row}"))
            .unwrap_or_else(|| panic!("row {row} is made"));
        assert_eq!(c.measure(id).unwrap().frame.origin.y, px(row as f32 * 20.0));
    }
}
