use std::{
    cell::RefCell,
    collections::HashMap,
    time::{Duration, Instant},
};

use super::*;
use crate::{
    element::{Root, cleanup, effect},
    prelude::*,
};

/// What a row of [`Listed`] makes.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Shape {
    /// A text.
    Text,
    /// A text and a view.
    Pair,
    /// A region showing its text while the item's value is not a
    /// multiple of three.
    Region,
    /// By its key: nothing, a text, or a text and a view.
    Mixed,
}

/// An item of [`Listed`]: its key and its value.
type Item = (u32, u32);

thread_local! {
    static START: RefCell<Vec<Item>> = const { RefCell::new(Vec::new()) };
    static SHAPE: Cell<Shape> = const { Cell::new(Shape::Text) };
    static LISTED: Cell<Option<Signal<Vec<Item>>>> = const { Cell::new(None) };
    /// Rows made, rows disposed and calls of the key function.
    static MADE: Cell<usize> = const { Cell::new(0) };
    static GONE: Cell<usize> = const { Cell::new(0) };
    static KEYED: Cell<usize> = const { Cell::new(0) };
    /// What the rows' effects saw, in the order they ran.
    static SEEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// The elements a row of `shape` makes for a key (`Mixed` decides by it).
fn parts(shape: Shape, key: u32) -> usize {
    match shape {
        Shape::Text | Shape::Region => 1,
        Shape::Pair => 2,
        Shape::Mixed => (key % 3) as usize,
    }
}

/// The rows of `START`, then of what `LISTED` is set to, between two
/// texts. A row shows the order it was made in, its key, value and
/// index: `2:7:0@1` is the third row made, of key 7, second in the list.
#[component]
fn Listed() -> impl IntoElement {
    let items = signal(START.with(|start| start.borrow().clone()));
    LISTED.with(|listed| listed.set(Some(items)));
    let shape = SHAPE.with(Cell::get);
    let rows = each(
        items,
        |item: &Item| {
            KEYED.with(|keyed| keyed.set(keyed.get() + 1));
            item.0
        },
        move |item, index| {
            let made = MADE.with(|made| made.replace(made.get() + 1));
            cleanup(|| GONE.with(|gone| gone.set(gone.get() + 1)));
            let key = item.get_untracked().0;
            effect(move || {
                let seen = format!("{made} is {}", item.get().1);
                SEEN.with(|all| all.borrow_mut().push(seen));
            });
            effect(move || {
                let seen = format!("{made} at {}", index.get());
                SEEN.with(|all| all.borrow_mut().push(seen));
            });
            let caption = move || {
                let (key, value) = item.get();
                format!("{made}:{key}:{value}@{}", index.get())
            };
            let mark = move || view().child(text(format!("/{made}"))).into_element();
            match (shape, parts(shape, key)) {
                (Shape::Region, _) => vec![dynamic(move || {
                    (item.get().1 % 3 != 0).then(|| text(caption()))
                })],
                (_, 0) => Vec::new(),
                (_, 1) => vec![text(caption).into_element()],
                _ => vec![text(caption).into_element(), mark()],
            }
        },
    );
    view()
        .child(text("before"))
        .child(rows)
        .child(text("after"))
}

/// [`Listed`] mounted with `start`'s rows of `shape`, and the view its
/// rows are in.
fn mounted(shape: Shape, start: &[Item]) -> (Core<FakeEngine>, NodeId) {
    START.with(|s| *s.borrow_mut() = start.to_vec());
    SHAPE.with(|s| s.set(shape));
    for count in [&MADE, &GONE, &KEYED] {
        count.with(|count| count.set(0));
    }
    SEEN.with(|seen| seen.borrow_mut().clear());
    let mut c = core();
    c.set_content_culling(false);
    c.mount_root(&Root::new::<Listed>(|| ()));
    let parent = views::root_host(&c.commit().unwrap());
    (c, parent)
}

/// Sets the items; the commit's mount items.
fn set(c: &mut Core<FakeEngine>, items: &[Item]) -> Vec<MountItem> {
    write(c, items);
    c.commit().map(|batch| batch.items).unwrap_or_default()
}

/// Sets the items, without a commit.
fn write(c: &mut Core<FakeEngine>, items: &[Item]) {
    let _entered = c.components.runtime.enter();
    LISTED.with(Cell::get).unwrap().set(items.to_vec());
}

/// The children of `parent`, in order.
fn children(c: &Core<FakeEngine>, parent: NodeId) -> Vec<NodeId> {
    let key = c.key(parent).unwrap();
    c.nodes[key as usize]
        .children
        .iter()
        .map(|&child| c.nodes[child as usize].id)
        .collect()
}

/// The texts under `parent`, in the tree's order.
fn shown(c: &Core<FakeEngine>, parent: NodeId) -> Vec<String> {
    fn collect(c: &Core<FakeEngine>, key: u32, out: &mut Vec<String>) {
        let node = &c.nodes[key as usize];
        if !node.text.is_empty() {
            out.push(node.text.clone());
        }
        if let Some(run) = c.folded_text(key) {
            out.push(run.to_owned());
        }
        for &child in &node.children {
            collect(c, child, out);
        }
    }
    let mut out = Vec::new();
    collect(c, c.key(parent).unwrap(), &mut out);
    out
}

/// What the rows' effects saw since the last call.
fn seen() -> Vec<String> {
    SEEN.with(|seen| std::mem::take(&mut *seen.borrow_mut()))
}

fn structural(item: &MountItem) -> bool {
    matches!(
        item,
        MountItem::Create { .. }
            | MountItem::Delete { .. }
            | MountItem::Insert { .. }
            | MountItem::Remove { .. }
    )
}

fn texts_of(items: &[MountItem]) -> Vec<&str> {
    items
        .iter()
        .filter_map(|item| match item {
            MountItem::Text { text, .. } => Some(text.text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn equal_items_send_no_mount_items() {
    let (mut c, parent) = mounted(Shape::Pair, &[(1, 0), (2, 0), (3, 0)]);
    let nodes = children(&c, parent);
    seen();
    // An equal list set again: the signal notifies no one.
    assert!(set(&mut c, &[(1, 0), (2, 0), (3, 0)]).is_empty());
    assert_eq!(KEYED.with(Cell::get), 3, "the rows were not looked at");
    // The same list written as a change: every row is looked at, and
    // each is as it was.
    {
        let _entered = c.components.runtime.enter();
        LISTED.with(Cell::get).unwrap().update(|_| {});
    }
    let items = c.commit().map(|batch| batch.items).unwrap_or_default();
    assert!(items.is_empty(), "{items:?}");
    assert_eq!(KEYED.with(Cell::get), 6);
    assert_eq!(children(&c, parent), nodes);
    assert_eq!((MADE.with(Cell::get), GONE.with(Cell::get)), (3, 0));
    assert!(seen().is_empty(), "no row's item or index was written");
}

#[test]
fn a_row_changed_in_the_middle_sends_its_text_alone() {
    let start: Vec<Item> = (0..40).map(|key| (key, 0)).collect();
    let (mut c, parent) = mounted(Shape::Text, &start);
    let nodes = children(&c, parent);
    seen();
    let mut items = start.clone();
    items[17].1 = 5;
    let batch = set(&mut c, &items);
    assert_eq!(texts_of(&batch), ["17:17:5@17"]);
    assert!(!batch.iter().any(structural), "{batch:?}");
    assert_eq!(children(&c, parent), nodes);
    assert_eq!((MADE.with(Cell::get), GONE.with(Cell::get)), (40, 0));
    assert_eq!(seen(), ["17 is 5"]);
    // The first and the last, in one update.
    items[0].1 = 1;
    items[39].1 = 2;
    let batch = set(&mut c, &items);
    assert_eq!(texts_of(&batch), ["0:0:1@0", "39:39:2@39"]);
    assert!(!batch.iter().any(structural), "{batch:?}");
    assert_eq!(seen(), ["0 is 1", "39 is 2"]);
}

#[test]
fn an_appended_row_is_made_after_the_rows_that_stay() {
    let start: Vec<Item> = (0..30).map(|key| (key, 0)).collect();
    let (mut c, parent) = mounted(Shape::Pair, &start);
    let nodes = children(&c, parent);
    seen();
    let mut items = start.clone();
    // The last row changes as one comes after it.
    items[29].1 = 4;
    items.push((30, 0));
    let batch = set(&mut c, &items);
    // (The row made is applied as the region is; the row that stays
    // follows with its binding's patch.)
    assert_eq!(texts_of(&batch), ["30:30:0@30", "/30", "29:29:4@29"]);
    let now = children(&c, parent);
    // "before", 30 rows of two, the new row's two, "after".
    assert_eq!(now.len(), nodes.len() + 2);
    assert_eq!(now[..61], nodes[..61], "the rows before it stay");
    assert_eq!(now[63], nodes[61], "what follows the rows stays");
    let inserted: Vec<NodeId> = batch
        .iter()
        .filter_map(|item| match item {
            MountItem::Insert {
                parent: p, child, ..
            } if *p == parent => Some(*child),
            _ => None,
        })
        .collect();
    assert_eq!(inserted.len(), 2, "only the new row's nodes are placed");
    assert!(inserted.contains(&now[61]) && inserted.contains(&now[62]));
    assert!(
        !batch
            .iter()
            .any(|item| matches!(item, MountItem::Delete { .. } | MountItem::Remove { .. }))
    );
    assert_eq!((MADE.with(Cell::get), GONE.with(Cell::get)), (31, 0));
    assert_eq!(seen(), ["29 is 4", "30 is 0", "30 at 30"]);
    // The next update finds every row, the new one too.
    items[30].1 = 1;
    let batch = set(&mut c, &items);
    assert_eq!(texts_of(&batch), ["30:30:1@30"]);
    assert!(!batch.iter().any(structural), "{batch:?}");
    assert_eq!(children(&c, parent), now);
}

#[test]
fn a_removed_row_goes_and_the_rows_after_it_follow() {
    let start: Vec<Item> = (0..6).map(|key| (key, 0)).collect();
    let (mut c, parent) = mounted(Shape::Text, &start);
    let nodes = children(&c, parent);
    seen();
    let mut items = start.clone();
    items.remove(2);
    let batch = set(&mut c, &items);
    assert_eq!(
        shown(&c, parent),
        [
            "before", "0:0:0@0", "1:1:0@1", "3:3:0@2", "4:4:0@3", "5:5:0@4", "after"
        ]
    );
    assert_eq!(texts_of(&batch), ["3:3:0@2", "4:4:0@3", "5:5:0@4"]);
    let now = children(&c, parent);
    assert_eq!(now[..3], nodes[..3]);
    assert_eq!(now[3..], nodes[4..], "the rows after it keep their nodes");
    assert!(c.key(nodes[3]).is_err(), "its node is released");
    assert!(
        !batch
            .iter()
            .any(|item| matches!(item, MountItem::Create { .. } | MountItem::Insert { .. }))
    );
    assert_eq!((MADE.with(Cell::get), GONE.with(Cell::get)), (6, 1));
    assert_eq!(seen(), ["3 at 2", "4 at 3", "5 at 4"]);
    // The last rows go, then all of them.
    items.truncate(2);
    set(&mut c, &items);
    assert_eq!(shown(&c, parent), ["before", "0:0:0@0", "1:1:0@1", "after"]);
    assert_eq!(GONE.with(Cell::get), 4);
    set(&mut c, &[]);
    assert_eq!(shown(&c, parent), ["before", "after"]);
    assert_eq!((MADE.with(Cell::get), GONE.with(Cell::get)), (6, 6));
}

/// Rows that come, stay for an update and go again before a commit (an
/// editor's rows in view as it grows with text set on every change): the
/// runs that made and kept them apply without them, with no row reported
/// kept that is not there.
#[test]
fn rows_made_and_kept_then_gone_before_a_commit_are_not_looked_for() {
    for start in [vec![(0, 0)], vec![]] {
        let (mut c, parent) = mounted(Shape::Pair, &start);
        let nodes = children(&c, parent);
        let mut items = start.clone();
        // Row 1 is made; the next run keeps it and makes row 2; the last
        // drops them both.
        items.push((1, 0));
        write(&mut c, &items);
        items.push((2, 0));
        write(&mut c, &items);
        write(&mut c, &start);
        let batch = c.commit().map(|batch| batch.items).unwrap_or_default();
        assert_eq!(c.components.kept_rows_gone.get(), 0, "{start:?}");
        assert_eq!(children(&c, parent), nodes, "{start:?}");
        assert!(!batch.iter().any(structural), "{start:?}: {batch:?}");
        assert_eq!(
            (MADE.with(Cell::get), GONE.with(Cell::get)),
            (start.len() + 2, 2),
            "{start:?}"
        );
        // A row the list has again is made anew.
        set(&mut c, &[start.clone(), vec![(1, 1)]].concat());
        let made = start.len() + 2;
        let mut expected = vec!["before".to_owned()];
        expected.extend(start.iter().map(|_| "0:0:0@0".to_owned()));
        expected.extend(start.iter().map(|_| "/0".to_owned()));
        expected.push(format!("{made}:1:1@{}", start.len()));
        expected.push(format!("/{made}"));
        expected.push("after".to_owned());
        assert_eq!(shown(&c, parent), expected, "{start:?}");
        assert_eq!(c.components.kept_rows_gone.get(), 0, "{start:?}");
    }
}

#[test]
fn moved_rows_keep_their_nodes_and_follow_their_places() {
    let start: Vec<Item> = (0..5).map(|key| (key, 0)).collect();
    let (mut c, parent) = mounted(Shape::Text, &start);
    let nodes = children(&c, parent);
    seen();
    // The last row comes first, changed on the way.
    let batch = set(&mut c, &[(4, 9), (0, 0), (1, 0), (2, 0), (3, 0)]);
    assert_eq!(
        shown(&c, parent),
        [
            "before", "4:4:9@0", "0:0:0@1", "1:1:0@2", "2:2:0@3", "3:3:0@4", "after"
        ]
    );
    assert_eq!(
        children(&c, parent),
        [
            nodes[0], nodes[5], nodes[1], nodes[2], nodes[3], nodes[4], nodes[6]
        ]
    );
    assert!(
        !batch
            .iter()
            .any(|item| matches!(item, MountItem::Create { .. } | MountItem::Delete { .. }))
    );
    assert_eq!(
        seen(),
        ["4 is 9", "4 at 0", "0 at 1", "1 at 2", "2 at 3", "3 at 4"]
    );
    // Two rows in the middle change places; the others are not written.
    set(&mut c, &[(4, 9), (1, 0), (0, 0), (2, 0), (3, 0)]);
    assert_eq!(
        children(&c, parent),
        [
            nodes[0], nodes[5], nodes[2], nodes[1], nodes[3], nodes[4], nodes[6]
        ]
    );
    assert_eq!(seen(), ["1 at 1", "0 at 2"]);
    // A row comes in the middle, among rows that stay.
    set(&mut c, &[(4, 9), (1, 0), (7, 0), (0, 0), (2, 0), (3, 0)]);
    assert_eq!(
        shown(&c, parent),
        [
            "before", "4:4:9@0", "1:1:0@1", "5:7:0@2", "0:0:0@3", "2:2:0@4", "3:3:0@5", "after"
        ]
    );
    let now = children(&c, parent);
    assert_eq!(
        [now[1], now[2], now[4], now[5], now[6]],
        [nodes[5], nodes[2], nodes[1], nodes[3], nodes[4]]
    );
    assert_eq!((MADE.with(Cell::get), GONE.with(Cell::get)), (6, 0));
    assert_eq!(seen(), ["5 is 0", "5 at 2", "0 at 3", "2 at 4", "3 at 5"]);
}

#[test]
fn rows_set_twice_before_a_commit_show_the_last_list() {
    let (mut c, parent) = mounted(Shape::Pair, &[(1, 0), (2, 0), (3, 0)]);
    let nodes = children(&c, parent);
    // A row comes and goes before the core places it; another stays.
    write(&mut c, &[(1, 0), (8, 0), (2, 0), (3, 0)]);
    write(&mut c, &[(1, 0), (2, 0), (3, 1), (9, 0)]);
    let batch = c.commit().unwrap().items;
    assert_eq!(
        shown(&c, parent),
        [
            "before", "0:1:0@0", "/0", "1:2:0@1", "/1", "2:3:1@2", "/2", "4:9:0@3", "/4", "after"
        ]
    );
    let now = children(&c, parent);
    assert_eq!(now[..7], nodes[..7]);
    assert_eq!(now[9], nodes[7]);
    assert!(
        !texts_of(&batch).iter().any(|text| text.starts_with("3:8")),
        "the row that went was never shown"
    );
    assert_eq!((MADE.with(Cell::get), GONE.with(Cell::get)), (5, 1));
}

/// The rows an update keeps, as a map of the rows by key decides it:
/// a key that stays keeps its row, the others are made. With a key
/// twice the second is a row of its own, and the map then holds the
/// last row of that key.
#[derive(Default)]
struct Model {
    /// The key and the order it was made in, of each row.
    rows: Vec<(u32, usize)>,
    made: usize,
    /// The calls of the key function: one for each item of an update.
    keyed: usize,
    /// The rows disposed; `None` once a key came twice (the rows the
    /// map dropped are not counted here).
    gone: Option<usize>,
}

impl Model {
    fn update(&mut self, items: &[Item]) {
        let count = self.rows.len();
        self.keyed += items.len();
        let mut old: HashMap<u32, usize> = self.rows.drain(..).collect();
        if old.len() != count {
            self.gone = None;
        }
        for &(key, _) in items {
            let made = old.remove(&key).unwrap_or_else(|| {
                self.made += 1;
                self.made - 1
            });
            self.rows.push((key, made));
        }
        if let Some(gone) = &mut self.gone {
            *gone += old.len();
        }
    }

    /// What [`Listed`] shows for `items`.
    fn shown(&self, shape: Shape, items: &[Item]) -> Vec<String> {
        let mut out = vec!["before".to_owned()];
        for (index, (&(key, made), &(_, value))) in self.rows.iter().zip(items).enumerate() {
            let caption = format!("{made}:{key}:{value}@{index}");
            match (shape, parts(shape, key)) {
                (Shape::Region, _) if value % 3 == 0 => {}
                (_, 0) => {}
                (_, 1) => out.push(caption),
                _ => out.extend([caption, format!("/{made}")]),
            }
        }
        out.push("after".to_owned());
        out
    }
}

/// A small generator (xorshift): the same lists on every run.
struct Random(u64);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below.max(1) as u64) as usize
    }
}

/// The next list after `items`: one of the changes a list goes
/// through. `twice` lets a key come a second time.
fn changed(random: &mut Random, items: &[Item], fresh: &mut u32, twice: bool) -> Vec<Item> {
    let mut items = items.to_vec();
    let len = items.len();
    let new = |fresh: &mut u32| {
        *fresh += 1;
        (*fresh, 1)
    };
    match random.next(if twice { 14 } else { 13 }) {
        // The streamed reply's: the last row changes, or one comes.
        0 | 1 if len > 0 => items[len - 1].1 += 1,
        2 | 3 => items.push(new(fresh)),
        4 if len > 0 => {
            items[len - 1].1 += 1;
            items.push(new(fresh));
        }
        5 if len > 0 => items[random.next(len)].1 += 1,
        6 => {
            let at = random.next(len + 1);
            items.insert(at, new(fresh));
        }
        7 if len > 0 => {
            items.remove(random.next(len));
        }
        8 if len > 1 => {
            let (a, b) = (random.next(len), random.next(len));
            items.swap(a, b);
        }
        9 if len > 1 => {
            let by = random.next(len);
            items.rotate_left(by);
        }
        10 => items.reverse(),
        11 => {
            // Several rows go and several come, wherever.
            for _ in 0..random.next(4) {
                if !items.is_empty() {
                    items.remove(random.next(items.len()));
                }
            }
            for _ in 0..random.next(4) {
                let at = random.next(items.len() + 1);
                items.insert(at, new(fresh));
            }
        }
        12 => match random.next(8) {
            0 => items.clear(),
            _ => items.truncate(len.saturating_sub(random.next(3))),
        },
        13 if len > 0 => {
            let key = items[random.next(len)].0;
            let at = random.next(len + 1);
            items.insert(at, (key, 2));
        }
        _ => items.push(new(fresh)),
    }
    items
}

/// Lists changed at random, checked after every commit against
/// [`Model`]: which rows stay, are made and go, what is shown and in
/// which order. `twice` lets keys come twice. With `NSH_EACH_ITEMS`
/// naming a file, every commit's mount items are added to it, to
/// compare two builds.
fn follows_the_model(twice: bool) {
    let mut record = String::new();
    for (seed, shape) in [Shape::Text, Shape::Pair, Shape::Region, Shape::Mixed]
        .into_iter()
        .cycle()
        .enumerate()
        .take(24)
    {
        let mut random = Random(0x9E37_79B9_7F4A_7C15 ^ (seed as u64 + 1) << 20 | 1);
        let mut fresh = 100;
        let mut items: Vec<Item> = (0..random.next(12) as u32).map(|key| (key, 1)).collect();
        let (mut c, parent) = mounted(shape, &items);
        let mut model = Model {
            gone: Some(0),
            ..Model::default()
        };
        model.update(&items);
        assert_eq!(shown(&c, parent), model.shown(shape, &items));
        for step in 0..160 {
            // Mostly one list a commit; sometimes two or three.
            for _ in 0..[1, 1, 1, 2, 3][random.next(5)] {
                let next = changed(&mut random, &items, &mut fresh, twice);
                if next != items {
                    model.update(&next);
                }
                write(&mut c, &next);
                items = next;
            }
            let batch = c.commit().map(|batch| batch.items).unwrap_or_default();
            record.push_str(&format!("{shape:?} {seed} {step} {items:?}\n{batch:#?}\n"));
            let context = format!("{shape:?}, seed {seed}, step {step}: {items:?}");
            assert_eq!(shown(&c, parent), model.shown(shape, &items), "{context}");
            assert_eq!(MADE.with(Cell::get), model.made, "{context}");
            assert_eq!(KEYED.with(Cell::get), model.keyed, "{context}");
            if let Some(gone) = model.gone {
                assert_eq!(GONE.with(Cell::get), gone, "{context}");
            }
        }
    }
    if let Ok(path) = std::env::var("NSH_EACH_ITEMS") {
        let path = format!("{path}.{}", if twice { "twice" } else { "once" });
        std::fs::write(path, record).unwrap();
    }
}

#[test]
fn random_lists_keep_the_rows_a_map_by_key_keeps() {
    follows_the_model(false);
}

#[test]
fn random_lists_with_a_key_twice_keep_the_rows_a_map_by_key_keeps() {
    follows_the_model(true);
}

/// What a press of [`BenchRows`] does.
#[derive(Clone, Copy, PartialEq)]
enum Change {
    /// The last row's item changes; the keys stay.
    Last,
    /// A row is added after the others.
    Append,
    /// A text beside the rows changes, the items are not set: what a
    /// commit of the same tree costs without the `each`.
    Beside,
    /// A view after the rows changes its height, the items are not
    /// set: what laying the rows' parent out again costs, as a row
    /// added to it does.
    Resize,
}

thread_local! {
    static ROWS: Cell<usize> = const { Cell::new(0) };
    static CHANGE: Cell<Change> = const { Cell::new(Change::Last) };
    /// Keys as `TextView`'s rows have them: a position and a name.
    static NAMED: Cell<bool> = const { Cell::new(false) };
}

fn press(items: Signal<Vec<(usize, u32)>>, beside: Signal<u32>) {
    match CHANGE.with(Cell::get) {
        Change::Last => items.update(|items| {
            if let Some(last) = items.last_mut() {
                last.1 += 1;
            }
        }),
        Change::Append => items.update(|items| items.push((items.len(), 0))),
        Change::Beside | Change::Resize => beside.update(|n| *n += 1),
    }
}

fn row(item: ReadSignal<(usize, u32)>) -> impl IntoElement {
    view().p_1().child(text(move || {
        let (at, n) = item.get();
        format!("row {at} {n}")
    }))
}

/// `ROWS` rows of an `each`, changed by a press as `CHANGE` says.
#[component]
fn BenchRows() -> impl IntoElement {
    let items = signal(
        (0..ROWS.with(Cell::get))
            .map(|i| (i, 0u32))
            .collect::<Vec<_>>(),
    );
    let beside = signal(0u32);
    let rows = if NAMED.with(Cell::get) {
        each(
            items,
            |item| (item.0, "paragraph".to_owned()),
            |item, _| row(item),
        )
    } else {
        each(items, |item| item.0, |item, _| row(item))
    };
    let resized = CHANGE.with(Cell::get) == Change::Resize;
    view()
        .on_press(move |_: &()| press(items, beside))
        .child(text(move || {
            format!("beside {}", if resized { 0 } else { beside.get() })
        }))
        .child(rows)
        .child(view().h(move || {
            px(if resized {
                4.0 + (beside.get() % 2) as f32
            } else {
                4.0
            })
        }))
}

/// `cargo test --release -p nsh-core bench_each_update -- --ignored --nocapture`;
/// the numbers are in `docs/dev/performance.md`.
#[test]
#[ignore]
fn bench_each_update() {
    println!("µs an update: the event (the rows' pass) + the commit | mount items");
    for named in [false, true] {
        for rows in [640, 1_280, 5_000] {
            for (change, label) in [
                (Change::Beside, "no row set"),
                (Change::Resize, "parent laid out"),
                (Change::Last, "last row changed"),
                (Change::Append, "row appended"),
            ] {
                ROWS.with(|r| r.set(rows));
                CHANGE.with(|c| c.set(change));
                NAMED.with(|n| n.set(named));
                let mut c = core();
                c.mount_root(&Root::new::<BenchRows>(|| ()));
                let host = views::root_host(&c.commit().unwrap());
                let n = 200;
                let (mut event, mut commit) = (Duration::ZERO, Duration::ZERO);
                let mut items = 0;
                for _ in 0..n {
                    let start = Instant::now();
                    c.component_event(host, EventKind::Press, &EventPayload::None);
                    let mid = Instant::now();
                    items += c.commit().map_or(0, |b| b.items.len());
                    event += mid - start;
                    commit += mid.elapsed();
                }
                let us = |d: Duration| d.as_secs_f64() * 1e6 / f64::from(n);
                println!(
                    "{} keys, {rows:>5} rows, {label:<16} | {:>8.1} + {:>8.1} = {:>8.1} | {}",
                    if named { "named" } else { "plain" },
                    us(event),
                    us(commit),
                    us(event + commit),
                    items / n as usize
                );
            }
        }
    }
}

#[test]
fn long_lists_reversed_and_shuffled_keep_their_rows() {
    // More rows than are searched without an index (`OldKeys`).
    for shape in [Shape::Text, Shape::Pair, Shape::Region, Shape::Mixed] {
        let start: Vec<Item> = (0..40).map(|k| (k, 1)).collect();
        let (mut c, parent) = mounted(shape, &start);
        let rows = |c: &Core<FakeEngine>| children(c, parent);
        let before = rows(&c);
        let shown_before = shown(&c, parent);
        let reversed: Vec<Item> = start.iter().rev().copied().collect();
        let items = set(&mut c, &reversed);
        assert!(
            !items
                .iter()
                .any(|i| matches!(i, MountItem::Create { .. } | MountItem::Delete { .. })),
            "{shape:?}: a reversed row is moved, not made again"
        );
        assert_eq!(MADE.with(Cell::get), 40, "{shape:?}");
        // Each row's texts (index left out), grouped by key: a row's
        // view (`/made`) follows its text.
        let by_key = |texts: Vec<String>| {
            let mut rows: Vec<(u32, Vec<String>)> = Vec::new();
            for t in texts {
                let t = t.split('@').next().unwrap().to_owned();
                if t == "before" || t == "after" {
                    continue;
                }
                if t.starts_with('/') {
                    rows.last_mut().unwrap().1.push(t);
                } else {
                    let key = t.split(':').nth(1).unwrap().parse().unwrap();
                    rows.push((key, vec![t]));
                }
            }
            rows
        };
        let mut expected = by_key(shown_before);
        expected.reverse();
        let now = by_key(shown(&c, parent));
        assert_eq!(now, expected, "{shape:?}");
        let mut kept = rows(&c);
        kept.sort_unstable();
        let mut was = before.clone();
        was.sort_unstable();
        assert_eq!(kept, was, "{shape:?}: the same nodes");
        // A shuffle with rows added and removed.
        let shuffled: Vec<Item> = (0..40)
            .map(|i| ((i * 17) % 40, 1))
            .filter(|&(k, _)| k % 7 != 3)
            .chain([(100, 1), (101, 1)])
            .collect();
        set(&mut c, &shuffled);
        let keys: Vec<u32> = shown(&c, parent)
            .into_iter()
            .filter(|t| t.contains('@'))
            .map(|t| t.split(':').nth(1).unwrap().parse().unwrap())
            .collect();
        let wanted: Vec<u32> = shuffled
            .iter()
            .map(|&(k, _)| k)
            .filter(|&k| parts(shape, k) > 0)
            .collect();
        assert_eq!(keys, wanted, "{shape:?}");
        assert_eq!(MADE.with(Cell::get), 42, "{shape:?}");
    }
}

/// `cargo test --release -p nsh-core --lib bench_each_reverse -- --ignored --nocapture`;
/// the numbers are in `docs/dev/performance.md`.
#[test]
#[ignore]
fn bench_each_reverse() {
    println!("ms a commit (median of 5) | mount items");
    for rows in [1_000u32, 4_000, 8_000] {
        for (label, shape) in [("text", Shape::Text), ("text + view", Shape::Pair)] {
            let start: Vec<Item> = (0..rows).map(|k| (k, 0)).collect();
            let reversed: Vec<Item> = start.iter().rev().copied().collect();
            let rotated: Vec<Item> = (1..rows).chain([0]).map(|k| (k, 0)).collect();
            for (step, to) in [("reverse", &reversed), ("first to last", &rotated)] {
                let mut times = Vec::new();
                let mut items = 0;
                for _ in 0..5 {
                    let (mut c, _) = mounted(shape, &start);
                    let at = Instant::now();
                    items = set(&mut c, to).len();
                    times.push(at.elapsed().as_secs_f64() * 1e3);
                }
                times.sort_by(f64::total_cmp);
                println!(
                    "{rows:>5} rows of {label:<11} {step:<13} | {:>8.2} | {items}",
                    times[2]
                );
            }
        }
    }
}

thread_local! {
    /// [`MountRows`] in a scroll view, which culls the rows it does
    /// not show.
    static SCROLLED: Cell<bool> = const { Cell::new(false) };
    /// Each row of [`MountRows`] with a hint, as a document's links
    /// have their addresses: an overlay each.
    static HINTED: Cell<bool> = const { Cell::new(false) };
    /// Each row of [`MountRows`] with a [`Tip`], as a toolbar has its
    /// tooltips: a component whose root is an overlay each.
    static TIPPED: Cell<bool> = const { Cell::new(false) };
}

/// A component whose root is a hint overlay, as a tooltip is: its
/// host is made a view, then takes the overlay's kind.
#[derive(Default)]
struct Tip;

#[derive(Clone, PartialEq, Props)]
struct TipProps {}

impl Component for Tip {
    type Props = TipProps;
    type Event = NoEvent;

    fn view(_: TipProps, _: Scope<NoEvent>) -> impl IntoElement {
        overlay()
            .hint(Duration::from_millis(500))
            .child(text("tip"))
    }
}

/// `ROWS` rows of an `each` as `TextView` has a document's blocks: a
/// view each, keyed by position and kind, with a region in it; a text
/// before them and a view after them.
#[component]
fn MountRows() -> impl IntoElement {
    let items = signal(
        (0..ROWS.with(Cell::get))
            .map(|i| (i, 0u32))
            .collect::<Vec<_>>(),
    );
    let hinted = HINTED.with(Cell::get);
    let tipped = TIPPED.with(Cell::get);
    let rows = view()
        .flex_col()
        .child(text("before"))
        .child(each(
            items,
            |item| (item.0, "paragraph".to_owned()),
            move |item, _| {
                view()
                    .child(dynamic(move || {
                        let (at, n) = item.get();
                        text(format!("row {at} {n}"))
                    }))
                    .child(hinted.then(|| {
                        overlay()
                            .hint(Duration::from_millis(500))
                            .child(text("https://example.com"))
                    }))
                    .child(tipped.then(|| Tip::element(TipProps {})))
            },
        ))
        .child(view().h(px(4.0)));
    if SCROLLED.with(Cell::get) {
        scroll().size_full().child(rows).into_element()
    } else {
        rows.into_element()
    }
}

/// [`MountRows`] mounted with `rows` rows and, in a scroll view,
/// scrolled down 20 points a frame for `frames` frames: the core and
/// its scroll view.
fn rows_mounted(rows: usize, frames: u32) -> (Core<FakeEngine>, Option<NodeId>) {
    ROWS.with(|r| r.set(rows));
    let mut c = core();
    c.mount_root(&Root::new::<MountRows>(|| ()));
    let batch = c.commit();
    let scroll = batch
        .iter()
        .flat_map(|b| &b.items)
        .find_map(|item| match item {
            MountItem::Create {
                id,
                kind: ViewKind::Scroll,
            } => Some(*id),
            _ => None,
        });
    if let Some(id) = scroll {
        for n in 1..=frames {
            c.set_scroll_offset(id, point(px(0.0), px(20.0 * n as f32)), u32::MAX);
            c.commit();
        }
    }
    (c, scroll)
}

/// Rows of an `each` mounted at once, and made as they scroll into
/// sight, are placed among their siblings without a search of all of
/// them, or of all the overlays (a hint a row), for each: the siblings
/// and overlays looked at grow with the rows, not with their square.
#[test]
fn rows_mounted_at_once_are_placed_without_a_search_for_each() {
    let mut grew = Vec::new();
    for scrolled in [false, true] {
        for hinted in [false, true] {
            SCROLLED.with(|s| s.set(scrolled));
            HINTED.with(|h| h.set(hinted));
            let work = |rows| {
                let (c, _) = rows_mounted(rows, 20);
                c.components.placing_work.get()
            };
            let (few, many) = (work(400), work(1_600));
            // Four times the rows: about four times the work (it was
            // about sixteen times, with a search for each row).
            if many > 5 * few {
                grew.push(format!(
                    "scrolled {scrolled}, hinted {hinted}: {few} for 400 rows, {many} for 1,600"
                ));
            }
        }
    }
    SCROLLED.with(|s| s.set(false));
    HINTED.with(|h| h.set(false));
    assert!(grew.is_empty(), "{grew:#?}");
}

/// A scroll looks at the rows near its viewport and the hints in them,
/// not at every row of a long column and every hint of the document:
/// a frame's work stays as the rows grow, hinted or not.
#[test]
fn a_scroll_looks_at_the_rows_near_its_viewport_only() {
    SCROLLED.with(|s| s.set(true));
    let mut grew = Vec::new();
    for hinted in [false, true] {
        HINTED.with(|h| h.set(hinted));
        let work = |rows| {
            let (mut c, scroll) = rows_mounted(rows, 20);
            let id = scroll.expect("the scroll view");
            c.components.scroll_work.set(0);
            for n in 21..=40 {
                c.set_scroll_offset(id, point(px(0.0), px(20.0 * n as f32)), u32::MAX);
                c.commit();
            }
            c.components.scroll_work.get()
        };
        let (few, many) = (work(1_000), work(4_000));
        // Four times the rows: about the same work (four times, with
        // every row or hint looked at in each frame).
        if many > few * 3 / 2 {
            grew.push(format!(
                "hinted {hinted}: {few} for 1,000 rows, {many} for 4,000"
            ));
        }
    }
    SCROLLED.with(|s| s.set(false));
    HINTED.with(|h| h.set(false));
    assert!(grew.is_empty(), "{grew:#?}");
}

/// Rows scrolled far away are given up, a hint not shown in them too:
/// it has no view to keep.
#[test]
fn rows_with_a_hint_not_shown_are_given_up_far_away() {
    SCROLLED.with(|s| s.set(true));
    HINTED.with(|h| h.set(true));
    let (c, _) = rows_mounted(2_000, 400);
    SCROLLED.with(|s| s.set(false));
    HINTED.with(|h| h.set(false));
    let made = c
        .overlays
        .iter()
        .filter(|&&k| c.nodes[c.nodes[k as usize].parent as usize].created)
        .count();
    assert!(made < 400, "{made} rows made, scrolled 8,000 points down");
    assert!(
        c.overlay_state.near.len() == made,
        "{} hints in the view, {made} rows made",
        c.overlay_state.near.len()
    );
}

/// The rows end up in order, after the text before them and before the
/// view after them, mounted at once and made as they scroll into
/// sight.
#[test]
fn rows_mounted_at_once_keep_their_order() {
    for scrolled in [false, true] {
        SCROLLED.with(|s| s.set(scrolled));
        let (c, _) = rows_mounted(300, 40);
        // The column: the view of the text, the rows and the view.
        let mut stack = vec![c.root];
        let column = std::iter::from_fn(|| {
            let key = stack.pop()?;
            stack.extend(&c.nodes[key as usize].children);
            Some(key)
        })
        .find(|&key| c.nodes[key as usize].children.len() == 302)
        .expect("the column");
        let children = &c.nodes[column as usize].children;
        let mut expected = vec!["before".to_owned()];
        expected.extend((0..300).map(|i| format!("row {i} 0")));
        let got = shown(&c, c.nodes[column as usize].id);
        // In a scroll view, the rows far from its viewport wait as
        // placeholders (empty views), in their places.
        if scrolled {
            assert!((33..300).contains(&(got.len() - 1)), "{}", got.len());
            expected.truncate(got.len());
        }
        assert_eq!(got, expected, "scrolled {scrolled}");
        assert!(c.nodes[children[301] as usize].text.is_empty());
    }
    SCROLLED.with(|s| s.set(false));
}

/// Rows mounted at once, each with a component whose root is an
/// overlay (a tooltip), give the components' hosts their roots' kind
/// without a pass over the batch's mount items for each: the items
/// looked at grow with the rows, not with their square.
#[test]
fn component_roots_mounted_at_once_take_their_kind_without_a_pass_for_each() {
    TIPPED.with(|t| t.set(true));
    let mut grew = Vec::new();
    for scrolled in [false, true] {
        SCROLLED.with(|s| s.set(scrolled));
        let work = |rows| {
            let (c, _) = rows_mounted(rows, 0);
            c.components.retag_work.get()
        };
        let (few, many) = (work(400), work(1_600));
        eprintln!("scrolled {scrolled}: {few} items for 400 rows, {many} for 1,600");
        // Four times the rows: about four times the work (it was
        // about sixteen times, with a pass for each component).
        if many > 5 * few {
            grew.push(format!(
                "scrolled {scrolled}: {few} for 400 rows, {many} for 1,600"
            ));
        }
    }
    SCROLLED.with(|s| s.set(false));
    TIPPED.with(|t| t.set(false));
    assert!(grew.is_empty(), "{grew:#?}");
}

/// Hosts that take their component root's kind in the batch they are
/// made in are made once, with that kind, before they are inserted.
#[test]
fn component_roots_mounted_at_once_are_made_once() {
    TIPPED.with(|t| t.set(true));
    ROWS.with(|r| r.set(50));
    let mut c = core();
    c.mount_root(&Root::new::<MountRows>(|| ()));
    let batch = c.commit().expect("a batch");
    TIPPED.with(|t| t.set(false));
    let mut made = std::collections::HashSet::new();
    for item in &batch.items {
        match item {
            MountItem::Create { id, .. } => {
                assert!(made.insert(*id), "{id:?} made twice: {:?}", batch.items);
            }
            MountItem::Insert { child, .. } => {
                assert!(made.contains(child), "{child:?} inserted before it is made");
            }
            _ => {}
        }
    }
    let tips = c
        .overlays
        .iter()
        .filter(|&&key| c.nodes[key as usize].kind == Kind::Overlay)
        .count();
    assert_eq!(tips, 50);
}

/// `batch`, a first batch: every view in it is made once, before it is
/// inserted, and is still in the tree (none removed in the batch left
/// its `Create` or `Insert`).
fn made_once_before_inserted(c: &Core<FakeEngine>, batch: &MountBatch) {
    let mut made = std::collections::HashSet::new();
    for item in &batch.items {
        let id = match item {
            MountItem::Create { id, .. } => {
                assert!(made.insert(*id), "{id:?} made twice: {:?}", batch.items);
                *id
            }
            MountItem::Insert { child, .. } => {
                assert!(
                    made.contains(child),
                    "{child:?} inserted before it is made: {:?}",
                    batch.items
                );
                *child
            }
            _ => continue,
        };
        assert!(c.key(id).is_ok(), "{id:?} is gone: {:?}", batch.items);
    }
}

/// The views of `kind` made in `batch`.
fn made_as(batch: &MountBatch, kind: ViewKind) -> Vec<NodeId> {
    batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Create { id, kind: k } if *k == kind => Some(*id),
            _ => None,
        })
        .collect()
}

/// A component whose root is a list in its parent's viewport: its host
/// is made a view, takes the list's kind, then the list's `viewport`
/// changes the kind of its `Create`.
#[component]
fn ParentList() -> impl IntoElement {
    list(|| 3usize, |_| view().h(px(20.0)).child(text("row"))).viewport(ListViewport::Parent)
}

/// Tips and lists in their parent's viewport, all components' roots
/// taking their kind in one round of renders.
#[component]
fn ParentLists() -> impl IntoElement {
    scroll().size_full().child(
        view()
            .flex_col()
            .child(Tip::element(TipProps {}))
            .child(ParentList::element(()))
            .child(Tip::element(TipProps {}))
            .child(ParentList::element(()))
            .child(Tip::element(TipProps {})),
    )
}

/// A list that is a component's root and set in its parent's viewport
/// in the round its host takes the list's kind is made once, as a
/// plain view: the viewport changes its one `Create`, not the one its
/// host had as a view.
#[test]
fn a_component_root_list_in_its_parents_viewport_is_made_once() {
    let mut c = core();
    c.mount_root(&Root::new::<ParentLists>(|| ()));
    let batch = c.commit().expect("a batch");
    made_once_before_inserted(&c, &batch);
    let lists: Vec<_> = c
        .nodes
        .iter()
        .filter(|(_, n)| n.kind == Kind::List)
        .map(|(_, n)| n.id)
        .collect();
    assert_eq!(lists.len(), 2);
    let views = made_as(&batch, ViewKind::View);
    for id in &lists {
        assert!(
            views.contains(id),
            "{id:?} not made a view: {:?}",
            batch.items
        );
    }
    assert!(
        made_as(&batch, ViewKind::Scroll).len() == 1,
        "{:?}",
        batch.items
    );
    let tips = (c.overlays.iter())
        .filter(|&&key| c.nodes[key as usize].kind == Kind::Overlay)
        .count();
    assert_eq!(tips, 3);
}

thread_local! {
    /// Whether [`Vanishing`] shows its [`GoneTip`].
    static SHOWN: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}

/// A tip that, as it renders, has the view holding it drop it: its
/// host takes the overlay's kind and goes in the same round.
#[component]
fn GoneTip() -> impl IntoElement {
    if let Some(shown) = SHOWN.with(Cell::get) {
        shown.set(false);
    }
    overlay()
        .hint(Duration::from_millis(500))
        .child(text("gone"))
}

/// Tips around a [`GoneTip`].
#[component]
fn Vanishing() -> impl IntoElement {
    let shown = signal(true);
    SHOWN.with(|s| s.set(Some(shown)));
    view()
        .flex_col()
        .child(Tip::element(TipProps {}))
        .child(dynamic(move || shown.get().then(|| GoneTip::element(()))))
        .child(Tip::element(TipProps {}))
}

/// A host that takes its component root's kind and is removed in the
/// same round leaves neither its `Create` nor its `Insert`; the tips
/// around it are made once.
#[test]
fn a_component_root_that_takes_its_kind_and_goes_in_one_round_leaves_nothing() {
    let mut c = core();
    c.mount_root(&Root::new::<Vanishing>(|| ()));
    let batch = c.commit().expect("a batch");
    SHOWN.with(|s| s.set(None));
    made_once_before_inserted(&c, &batch);
    let tips = (c.overlays.iter())
        .filter(|&&key| c.nodes[key as usize].kind == Kind::Overlay)
        .count();
    assert_eq!(tips, 2);
}

/// A tip, then a list whose rows (made in a later round, once the
/// layout gives the list its viewport) hold a tip each.
#[component]
fn TippedList() -> impl IntoElement {
    view()
        .size_full()
        .flex_col()
        .child(Tip::element(TipProps {}))
        .child(
            list(
                || 40usize,
                |_| view().h(px(30.0)).child(Tip::element(TipProps {})),
            )
            .flex_1(),
        )
}

/// Hosts taking their component root's kind in several rounds of one
/// batch are each made once, before they are inserted.
#[test]
fn component_roots_taking_their_kind_in_later_rounds_are_made_once() {
    let mut c = core();
    c.mount_root(&Root::new::<TippedList>(|| ()));
    let batch = c.commit().expect("a batch");
    assert!(
        c.components.retag_rounds.get() >= 2,
        "the rows' tips took their kind in the first round"
    );
    made_once_before_inserted(&c, &batch);
    let tips = (c.overlays.iter())
        .filter(|&&key| c.nodes[key as usize].kind == Kind::Overlay)
        .count();
    assert!(tips > 1, "no row's tip: {:?}", batch.items);
}

/// `cargo test --release -p nsh-core --lib bench_component_roots_mount -- --ignored --nocapture`:
/// [`MountRows`] with a [`Tip`] in each row, mounted at once; the
/// numbers are in `docs/dev/performance.md`.
#[test]
#[ignore]
fn bench_component_roots_mount() {
    println!("ms a first mount: the root's pass + the commit | mount items");
    TIPPED.with(|t| t.set(true));
    for scrolled in [false, true] {
        SCROLLED.with(|s| s.set(scrolled));
        for rows in [1_000, 10_000, 20_000] {
            ROWS.with(|r| r.set(rows));
            let mut best = (Duration::from_secs(3600), Duration::ZERO, 0);
            for _ in 0..3 {
                let mut c = core();
                let start = Instant::now();
                c.mount_root(&Root::new::<MountRows>(|| ()));
                let mid = Instant::now();
                let batch = c.commit();
                let first = mid.elapsed();
                if mid - start + first < best.0 + best.1 {
                    best = (mid - start, first, batch.map_or(0, |b| b.items.len()));
                }
            }
            let ms = |d: Duration| d.as_secs_f64() * 1e3;
            println!(
                "{:<9} {rows:>6} rows | {:>8.1} + {:>8.1} = {:>8.1} | {:>6}",
                if scrolled { "scrolled" } else { "plain" },
                ms(best.0),
                ms(best.1),
                ms(best.0 + best.1),
                best.2
            );
        }
    }
    SCROLLED.with(|s| s.set(false));
    TIPPED.with(|t| t.set(false));
}

/// `cargo test --release -p nsh-core --lib bench_each_mount -- --ignored --nocapture`:
/// an `each` of N rows mounted at once, as `TextView` mounts a long
/// document's blocks, then, in a scroll view, scrolled down 20 points
/// a frame for 200 frames; the numbers are in `docs/dev/performance.md`.
#[test]
#[ignore]
fn bench_each_mount() {
    println!("ms a first mount: the root's pass + the commit | mount items | µs a scrolled frame");
    for (scrolled, hinted) in [(false, false), (true, false), (true, true)] {
        SCROLLED.with(|s| s.set(scrolled));
        HINTED.with(|h| h.set(hinted));
        for rows in [1_000, 10_000, 50_000] {
            ROWS.with(|r| r.set(rows));
            let mut c = core();
            let start = Instant::now();
            c.mount_root(&Root::new::<MountRows>(|| ()));
            let mid = Instant::now();
            let batch = c.commit();
            let (first, items) = (mid.elapsed(), batch.as_ref().map_or(0, |b| b.items.len()));
            let scroll = batch
                .iter()
                .flat_map(|b| &b.items)
                .find_map(|item| match item {
                    MountItem::Create {
                        id,
                        kind: ViewKind::Scroll,
                    } => Some(*id),
                    _ => None,
                });
            let frame = scroll.map(|id| {
                let frames = 200;
                let start = Instant::now();
                for n in 1..=frames {
                    c.set_scroll_offset(id, point(px(0.0), px(20.0 * n as f32)), u32::MAX);
                    c.commit();
                }
                start.elapsed().as_secs_f64() * 1e6 / f64::from(frames)
            });
            let ms = |d: Duration| d.as_secs_f64() * 1e3;
            println!(
                "{:<15} {rows:>6} rows | {:>8.1} + {:>8.1} = {:>8.1} | {items:>6} | {}",
                match (scrolled, hinted) {
                    (false, _) => "plain",
                    (true, false) => "scrolled",
                    (true, true) => "scrolled, hints",
                },
                ms(mid - start),
                ms(first),
                ms(mid - start + first),
                frame.map_or("-".to_owned(), |us| format!("{us:.1}"))
            );
        }
    }
    SCROLLED.with(|s| s.set(false));
    HINTED.with(|h| h.set(false));
}
