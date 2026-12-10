//! The browser bridge's handle tables (`src/browser/handles.rs`): the class
//! instances the page holds, by id, and the callbacks Rust holds, by the
//! page's identity of each.

use std::{rc::Rc, time::Instant};

use crate::handles::{Callbacks, Instances, SWEEP_CALLBACKS_FROM};

#[test]
fn an_instance_keeps_its_id_while_held() {
    let mut instances = Instances::<str>::default();
    let a: Rc<str> = Rc::from("a");
    // The same text, another instance.
    let b: Rc<str> = Rc::from("a");
    assert_eq!(instances.keep(a.clone()), 1);
    assert_eq!(instances.keep(b.clone()), 2);
    // Given to the page again (`wrap` after `construct`): the same id, so
    // the same JS object.
    assert_eq!(instances.keep(a.clone()), 1);
    assert!(Rc::ptr_eq(instances.get(1).unwrap(), &a));
    assert!(Rc::ptr_eq(instances.get(2).unwrap(), &b));
    assert!(instances.get(0).is_none());
    assert!(instances.get(3).is_none());
}

#[test]
fn a_released_id_is_given_to_the_next_instance() {
    let mut instances = Instances::<str>::default();
    let a: Rc<str> = Rc::from("a");
    let id = instances.keep(a.clone());
    assert_eq!(instances.keep(Rc::from("b")), 2);
    assert!(Rc::ptr_eq(&instances.release(id).unwrap(), &a));
    assert!(instances.get(id).is_none());
    // The next instance takes the released id rather than a new one.
    assert_eq!(instances.keep(Rc::from("c")), id);
    // `a`, still held in Rust and given to the page again, is a new
    // object there: a new id.
    assert_eq!(instances.keep(a.clone()), 3);
    let held: Vec<(u32, String)> = instances
        .iter()
        .map(|(id, instance)| (id, instance.to_string()))
        .collect();
    assert_eq!(
        held,
        [
            (1, "c".to_owned()),
            (2, "b".to_owned()),
            (3, "a".to_owned())
        ]
    );
}

#[test]
fn releasing_an_id_twice_frees_it_once() {
    let mut instances = Instances::<str>::default();
    let id = instances.keep(Rc::from("a"));
    assert!(instances.release(id).is_some());
    // The page's second release of it, and ids never given.
    assert!(instances.release(id).is_none());
    assert!(instances.release(0).is_none());
    assert!(instances.release(9).is_none());
    // Freed once: two new instances get two ids.
    assert_eq!(instances.keep(Rc::from("b")), id);
    assert_eq!(instances.keep(Rc::from("c")), id + 1);
}

#[test]
fn callbacks_let_go_leave_no_entries_behind() {
    let mut callbacks = Callbacks::<u32>::default();
    let held: Vec<Rc<u32>> = (0..10).map(Rc::new).collect();
    for (identity, handle) in (1..).zip(&held) {
        callbacks.insert(identity, handle);
    }
    // A closure made on each render: a new identity each time, let go
    // before the next.
    for identity in 100..10_100 {
        callbacks.insert(identity, &Rc::new(identity));
    }
    for (identity, handle) in (1..).zip(&held) {
        assert!(Rc::ptr_eq(&callbacks.get(identity).unwrap(), handle));
    }
    assert!(callbacks.get(10_099).is_none());
    // The ten held, and fewer let go than the least sweep.
    let entries = callbacks.into_weak().count();
    assert!(
        entries <= SWEEP_CALLBACKS_FROM,
        "{entries} entries for 10 held callbacks"
    );
}

#[test]
fn held_callbacks_survive_every_sweep() {
    let mut callbacks = Callbacks::<u32>::default();
    let held: Vec<Rc<u32>> = (0..1000).map(Rc::new).collect();
    for (identity, handle) in (1..).zip(&held) {
        callbacks.insert(identity, handle);
    }
    for (identity, handle) in (1..).zip(&held) {
        assert!(Rc::ptr_eq(&callbacks.get(identity).unwrap(), handle));
    }
    assert_eq!(callbacks.into_weak().count(), 1000);
}

#[test]
fn a_callback_let_go_is_replaced_for_its_identity() {
    let mut callbacks = Callbacks::<u32>::default();
    let first = Rc::new(1);
    callbacks.insert(7, &first);
    assert_eq!(callbacks.get(7).as_deref(), Some(&1));
    drop(first);
    assert!(callbacks.get(7).is_none());
    let second = Rc::new(2);
    callbacks.insert(7, &second);
    assert_eq!(callbacks.get(7).as_deref(), Some(&2));
}

/// `Bindings::keep_instance` before [`Instances`]: a scan for the instance,
/// and a new slot for every new one, never given again.
fn scan_keep(slots: &mut Vec<Option<Rc<str>>>, instance: Rc<str>) -> u32 {
    if let Some(index) = slots
        .iter()
        .position(|old| old.as_ref().is_some_and(|old| Rc::ptr_eq(old, &instance)))
    {
        return index as u32 + 1;
    }
    slots.push(Some(instance));
    slots.len() as u32
}

/// The scan before against [`Instances`], over a session that mounts and
/// unmounts rows of class instances, each given to the page twice
/// (`construct`, then `wrap`):
/// `cargo test -p nsh-platform-web --release --test text -- --ignored --nocapture instance_table`
#[test]
#[ignore = "a benchmark: prints instance table timings"]
fn bench_instance_table() {
    const ROUNDS: usize = 40;
    const ROWS: usize = 500;
    let rounds: Vec<Vec<Rc<str>>> = (0..ROUNDS)
        .map(|round| {
            (0..ROWS)
                .map(|row| Rc::from(format!("{round}:{row}")))
                .collect()
        })
        .collect();
    let keeps = (2 * ROUNDS * ROWS) as u32;

    let start = Instant::now();
    let mut slots = Vec::new();
    let mut scan_most = 0;
    for rows in &rounds {
        let ids: Vec<u32> = rows
            .iter()
            .map(|row| scan_keep(&mut slots, row.clone()))
            .collect();
        for (row, &id) in rows.iter().zip(&ids) {
            assert_eq!(scan_keep(&mut slots, row.clone()), id);
        }
        for id in ids {
            scan_most = scan_most.max(id);
            drop(slots.get_mut(id as usize - 1).and_then(Option::take));
        }
    }
    let scan = start.elapsed();

    let start = Instant::now();
    let mut instances = Instances::<str>::default();
    let mut table_most = 0;
    for rows in &rounds {
        let ids: Vec<u32> = rows.iter().map(|row| instances.keep(row.clone())).collect();
        for (row, &id) in rows.iter().zip(&ids) {
            assert_eq!(instances.keep(row.clone()), id);
        }
        for id in ids {
            table_most = table_most.max(id);
            drop(instances.release(id));
        }
    }
    let table = start.elapsed();

    eprintln!(
        "{keeps} keeps of {} instances: scan {scan:?} ({:?} each, ids up to {scan_most}), \
         table {table:?} ({:?} each, ids up to {table_most})",
        ROUNDS * ROWS,
        scan / keeps,
        table / keeps,
    );
}
