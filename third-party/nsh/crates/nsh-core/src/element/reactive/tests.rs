//! Signals, memos, effects and owners on a Rust runtime.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use super::*;

/// Makes what `setup` makes in a root of a fresh runtime (its effects run
/// once the root is made, as in Solid), then runs `check` on it.
fn run<T>(setup: impl FnOnce() -> T, check: impl FnOnce(T)) {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, made) = create_root(setup);
    check(made);
    owner.dispose();
}

#[test]
fn signals_drive_memos_and_effects() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    run(
        move || {
            let count = signal(1);
            let doubled = computed(move || count.get() * 2);
            effect(move || log.borrow_mut().push(doubled.get()));
            (count, doubled)
        },
        |(count, doubled)| {
            count.set(2);
            count.set(2);
            count.update(|n| *n += 1);
            assert_eq!(*seen.borrow(), [2, 4, 6]);
            assert_eq!(doubled.get_untracked(), 6);
        },
    );
}

#[test]
fn a_signal_reuses_its_value_unless_a_reader_still_holds_it() {
    run(
        || signal(1_i32),
        |s| {
            let at = s.with(std::ptr::from_ref);
            s.set(2);
            assert_eq!(s.with(std::ptr::from_ref), at);
            s.update(|n| *n += 1);
            assert_eq!(s.with(std::ptr::from_ref), at);
            s.with(|old| {
                assert!(s.try_set(4));
                assert_eq!(*old, 3);
                assert_eq!(s.get(), 4);
            });
        },
    );
}

#[test]
fn a_panicking_update_keeps_the_signal_readable_and_notifies() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    run(
        move || {
            let list = signal(vec![1]);
            effect(move || log.borrow_mut().push(list.get()));
            list
        },
        |list| {
            let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                list.update(|v| {
                    v.push(2);
                    panic!("update failed");
                });
            }));
            assert!(failed.is_err());
            assert_eq!(
                list.get_untracked(),
                [1, 2],
                "the change made before the panic stays"
            );
            assert_eq!(*seen.borrow(), [vec![1], vec![1, 2]], "readers see it");
            list.update(|v| v.push(3));
            assert_eq!(list.get_untracked(), [1, 2, 3]);
        },
    );
}

#[test]
fn equality_disposing_a_signal_cannot_write_its_replacement() {
    #[derive(Clone, Default)]
    struct OnCompare(Option<Rc<dyn Fn() -> bool>>);

    impl PartialEq for OnCompare {
        fn eq(&self, next: &Self) -> bool {
            next.0.as_ref().is_some_and(|f| f())
        }
    }

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    for (update, equal) in [(false, false), (false, true), (true, false)] {
        let (owner, original) = create_root(|| signal(OnCompare::default()));
        let replacement = Rc::new(Cell::new(None));
        let made = replacement.clone();
        let next = OnCompare(Some(Rc::new(move || {
            owner.dispose();
            let (_, other) = create_root(|| signal(42));
            assert_eq!(other.handle.id, original.handle.id);
            made.set(Some(other));
            equal
        })));
        if update {
            original.update(|value| {
                // A write inside the update gives its writeback a value to compare with.
                original.set(OnCompare::default());
                *value = next;
            });
        } else {
            assert!(!original.try_set(next));
        }
        assert_eq!(replacement.get().expect("made in the comparison").get(), 42);
    }
}

#[test]
fn signals_without_equality_notify_every_write() {
    let runs = Rc::new(RefCell::new(0));
    let r = runs.clone();
    run(
        move || {
            let ticks = signal_with(Vec::<u8>::new(), SignalEquals::Never);
            effect(move || {
                ticks.with(|_| ());
                *r.borrow_mut() += 1;
            });
            ticks
        },
        |ticks| {
            ticks.set(Vec::new());
            assert_eq!(*runs.borrow(), 2);
        },
    );
}

#[test]
fn what_an_owner_made_goes_with_it() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let cleaned = Rc::new(RefCell::new(false));
    let c = cleaned.clone();
    let (owner, count) = create_root(move || {
        let count = signal(0);
        cleanup(move || *c.borrow_mut() = true);
        count
    });
    assert_eq!(count.try_get(), Some(0));
    owner.dispose();
    assert!(*cleaned.borrow());
    assert_eq!(count.try_get(), None, "the signal went with its owner");
    assert!(!count.try_set(1));
}

#[test]
fn a_stored_value_of_a_disposed_owner_is_skipped_by_try_with() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, list) = create_root(|| stored(vec![1, 2]));
    assert_eq!(list.try_with(|l| l.len()), Some(2));
    owner.dispose();
    assert_eq!(list.try_with(|l| l.len()), None, "it went with its owner");
}

#[test]
fn a_computation_disposed_while_it_runs_stops_quietly() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let owner_cell: Rc<Cell<Option<Owner>>> = Rc::default();
    let ran = Rc::new(Cell::new(false));
    let (set_owner, still_ran) = (owner_cell.clone(), ran.clone());
    let (owner, trigger) = create_root(move || {
        let trigger = signal(0);
        let gone = computed(move || trigger.get() + 1);
        let (set_owner, still_ran) = (set_owner.clone(), still_ran.clone());
        computed(move || {
            let n = trigger.get();
            if n == 1 {
                // The list letting a row go while one of its memos runs.
                set_owner.get().expect("the owner").dispose();
                // A sibling of the running memo went with it.
                gone.get();
                still_ran.set(true);
            }
            n
        });
        trigger
    });
    owner_cell.set(Some(owner));
    trigger.set(1);
    assert!(!ran.get(), "the run stopped once its owner was disposed");
    assert!(
        runtime.take_failures().is_empty(),
        "a run let go by its own read is no failure"
    );
}

#[test]
fn a_removed_list_row_never_starts_its_queued_computation() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, (data, rows)) = create_root(|| (signal(0), signal(0)));
    let cell: Rc<Cell<Option<Owner>>> = Rc::default();
    let retired = cell.clone();
    let moves = outer.run(move || {
        computed(move || {
            if rows.get() == 1 {
                retired.get().unwrap().dispose();
            }
        })
    });
    let runs = Rc::new(Cell::new(0));
    let observed = runs.clone();
    let (row, ()) = outer.run(|| {
        create_root(move || {
            moves.node().before_children();
            let entry = signal(42);
            computed(move || {
                let _ = data.get();
                observed.set(observed.get() + 1);
                entry.get()
            });
        })
    });
    cell.set(Some(row));
    assert_eq!(runs.get(), 1);
    batch(|| {
        // The row is queued first, before the structural memo. It must
        // still settle that memo before starting, without cancellation.
        data.set(1);
        rows.set(1);
    });
    assert!(!row.is_live());
    assert_eq!(runs.get(), 1, "the removed row never started again");
    assert!(runtime.take_failures().is_empty());
    outer.dispose();
}

// A handler and a user effect both run inside an update round. Pulling a
// row memo there must not settle the list in the middle of app code.
#[test]
fn a_row_removing_itself_can_finish_its_handler() {
    row_removing_itself_can_finish(false);
}

#[test]
fn a_row_removing_itself_can_finish_its_user_effect() {
    row_removing_itself_can_finish(true);
}

fn row_removing_itself_can_finish(in_effect: bool) {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, (rows, trigger)) = create_root(|| (signal(vec![0, 1, 2, 3, 4]), signal(false)));
    let cell: Rc<Cell<Option<Owner>>> = Rc::default();
    let retired = cell.clone();
    let moves = outer.run(move || {
        computed(move || {
            if rows.with(Vec::len) < 5 {
                retired.get().unwrap().dispose();
            }
        })
    });
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    let (row, action) = outer.run(|| {
        create_root(move || {
            moves.node().before_children();
            let left = computed(move || rows.with(Vec::len));
            let pressed = signal(0);
            let action = Rc::new(move || {
                rows.update(|rows| {
                    rows.remove(0);
                });
                let count = left.get();
                pressed.set(1);
                log.borrow_mut().push((count, pressed.get()));
            });
            if in_effect {
                let action = action.clone();
                effect(move || {
                    if trigger.get() {
                        action();
                    }
                });
            }
            action
        })
    });
    cell.set(Some(row));
    if in_effect {
        trigger.set(true);
    } else {
        crate::reactive::handler_batch(Rust, || row.scope(|| action()));
    }
    assert_eq!(
        *seen.borrow(),
        [(4, 1)],
        "app code completed with fresh data"
    );
    assert!(
        !row.is_live(),
        "the row was disposed after app code finished"
    );
    assert!(runtime.take_failures().is_empty());
    outer.dispose();
}

#[test]
fn a_failed_list_prerequisite_is_not_retried_for_every_row_binding() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, data) = create_root(|| signal(0));
    let attempts = Rc::new(Cell::new(0));
    let tries = attempts.clone();
    let moves = outer.run(move || {
        computed(move || {
            let value = data.get();
            tries.set(tries.get() + 1);
            assert_ne!(value, 1, "list keys failed");
        })
    });
    let reads = Rc::new(Cell::new(0));
    let (row, ()) = outer.run(|| {
        create_root(|| {
            moves.node().before_children();
            for _ in 0..10 {
                let reads = reads.clone();
                computed(move || {
                    data.get();
                    reads.set(reads.get() + 1);
                });
            }
        })
    });
    assert_eq!(attempts.get(), 1);
    data.set(1);
    assert_eq!(attempts.get(), 2, "one failed attempt for this update");
    assert_eq!(runtime.take_failures().len(), 1);
    assert_eq!(reads.get(), 20, "all ten bindings ran");
    data.set(2);
    assert_eq!(attempts.get(), 3, "a new dependency value retries the list");
    assert_eq!(reads.get(), 30);
    assert!(runtime.take_failures().is_empty());
    row.dispose();
    outer.dispose();
}

#[test]
fn a_pending_row_settles_its_list_before_looking_upstream() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, (data, rows, marker)) = create_root(|| (signal(0), signal(0), signal(false)));
    let cell: Rc<Cell<Option<Owner>>> = Rc::default();
    let retired = cell.clone();
    let (moves, derived) = outer.run(move || {
        (
            computed(move || {
                if rows.get() == 1 {
                    retired.get().unwrap().dispose();
                }
            }),
            computed(move || data.get() % 2),
        )
    });
    let (row, ()) = outer.run(|| {
        create_root(|| {
            moves.node().before_children();
            computed(move || derived.get());
        })
    });
    cell.set(Some(row));
    outer.run(move || {
        computed(move || {
            if marker.get() {
                assert!(!row.is_live(), "the earlier Pending row settled its list");
            }
        });
    });
    batch(|| {
        data.set(2);
        assert_eq!(derived.get(), 0); // Equal output leaves the row Pending.
        marker.set(true);
        rows.set(1);
    });
    assert!(!row.is_live());
    assert!(runtime.take_failures().is_empty());
    outer.dispose();
}

#[test]
fn settling_a_list_does_not_run_a_replacement_in_the_retired_rows_slot() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, (data, rows, replacement_data)) = create_root(|| (signal(0), signal(0), signal(0)));
    let cell: Rc<Cell<Option<Owner>>> = Rc::default();
    let replacements = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::new(RefCell::new(Vec::new()));
    let (retired, made, seen) = (cell.clone(), replacements.clone(), log.clone());
    let moves = outer.run(move || {
        computed(move || {
            if rows.get() == 1 {
                retired.get().unwrap().dispose();
                outer.run(|| {
                    for _ in 0..4 {
                        let seen = seen.clone();
                        made.borrow_mut().push(computed(move || {
                            if replacement_data.get() == 1 {
                                seen.borrow_mut().push("replacement");
                            }
                        }));
                    }
                });
                replacement_data.set(1);
            }
        })
    });
    let (row, old) = outer.run(|| {
        create_root(|| {
            moves.node().before_children();
            computed(move || data.get())
        })
    });
    cell.set(Some(row));
    let seen = log.clone();
    outer.run(move || {
        computed(move || {
            if data.get() == 1 {
                seen.borrow_mut().push("marker");
            }
        });
    });
    batch(|| {
        data.set(1); // Queue the old row before the marker and structure.
        rows.set(1);
    });
    assert!(
        replacements
            .borrow()
            .iter()
            .any(|memo| memo.node().0.id == old.node().0.id)
    );
    assert_eq!(
        *log.borrow(),
        [
            "marker",
            "replacement",
            "replacement",
            "replacement",
            "replacement"
        ]
    );
    assert!(runtime.take_failures().is_empty());
    outer.dispose();
}

#[test]
fn settling_a_list_does_not_rerun_a_reentered_rows_old_queue_entry() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, (data, rows, marker)) = create_root(|| (signal(0), signal(0), signal(false)));
    let target: Rc<Cell<Option<Memo<i32>>>> = Rc::default();
    let pulled = target.clone();
    let moves = outer.run(move || {
        computed(move || {
            if rows.get() == 1 {
                untracked(|| pulled.get().unwrap().get());
                data.set(2);
            }
        })
    });
    let log = Rc::new(RefCell::new(Vec::new()));
    let seen = log.clone();
    let (row, memo) = outer.run(|| {
        create_root(move || {
            moves.node().before_children();
            computed(move || {
                let value = data.get();
                if value != 0 {
                    seen.borrow_mut().push(value);
                }
                value
            })
        })
    });
    target.set(Some(memo));
    let seen = log.clone();
    outer.run(move || {
        computed(move || {
            if marker.get() {
                seen.borrow_mut().push(-1);
            }
        });
    });
    batch(|| {
        data.set(1);
        marker.set(true);
        rows.set(1);
    });
    assert_eq!(
        *log.borrow(),
        [1, -1, 2],
        "only the newly queued run follows the marker"
    );
    assert!(runtime.take_failures().is_empty());
    row.dispose();
    outer.dispose();
}

#[test]
fn nested_list_row_computations_follow_their_updated_positions() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, (data, rows, index)) = create_root(|| (signal(0), signal(0), signal(0)));
    let moves = outer.run(move || computed(move || index.set(rows.get())));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    let (row, (nested, ())) = outer.run(|| {
        create_root(move || {
            moves.node().before_children();
            // The inner list's rows stay clean while the outer list moves.
            let inner_moves = computed(|| ());
            create_root(move || {
                inner_moves.node().before_children();
                computed(move || log.borrow_mut().push((data.get(), index.get())));
            })
        })
    });
    nested.dispose_with(row);
    batch(|| {
        data.set(1);
        rows.set(7);
    });
    assert_eq!(*seen.borrow(), [(0, 0), (1, 7)]);
    row.dispose();
    data.set(2);
    assert_eq!(seen.borrow().len(), 2, "the nested row was released");
    assert!(runtime.take_failures().is_empty());
    outer.dispose();
}

#[test]
fn a_list_prerequisite_does_not_follow_a_reused_slot() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, (data, rows)) = create_root(|| (signal(0), signal(0)));
    let (old_owner, old) = create_root(|| computed(|| ()));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    let (row, ()) = outer.run(|| {
        create_root(move || {
            old.node().before_children();
            computed(move || {
                data.get();
                log.borrow_mut().push("row");
            });
        })
    });
    old_owner.dispose();
    let log = seen.clone();
    let (replacement_owner, replacement) = create_root(move || {
        computed(move || {
            rows.get();
            log.borrow_mut().push("replacement");
        })
    });
    assert_eq!(
        old.node().0.id,
        replacement.node().0.id,
        "the slot was reused"
    );
    assert_ne!(old.node().0.generation, replacement.node().0.generation);
    seen.borrow_mut().clear();
    batch(|| {
        data.set(1);
        rows.set(1);
    });
    assert_eq!(*seen.borrow(), ["row", "replacement"]);
    row.dispose();
    replacement_owner.dispose();
    outer.dispose();
}

#[test]
fn a_live_run_reading_a_disposed_node_is_still_a_failure() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (gone_owner, gone) = create_root(|| signal(0));
    gone_owner.dispose();
    let (_, ()) = create_root(|| {
        computed(move || gone.get());
    });
    let failures = runtime.take_failures();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(
        failures[0].1.contains("after its owner was disposed"),
        "{}",
        failures[0].1
    );
}

#[test]
fn a_computation_disposed_in_a_nested_read_stops_quietly() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, (a, b)) = create_root(|| (signal(0), signal(0)));
    let row_owner: Rc<Cell<Option<Owner>>> = Rc::default();
    let ran = Rc::new(Cell::new(false));
    let (dispose_row, still_ran) = (row_owner.clone(), ran.clone());
    let killer = outer.run(move || {
        computed(move || {
            let n = b.get();
            if n == 1 {
                dispose_row.get().expect("the row owner").dispose();
            }
            n
        })
    });
    let (owner, ()) = create_root(move || {
        let sibling = signal(0);
        let still_ran = still_ran.clone();
        computed(move || {
            let n = a.get();
            if n == 1 {
                // Nested live memo disposes this row's owner.
                killer.get();
                // Back in the disposed row memo: reading a sibling stops quietly.
                sibling.get();
                still_ran.set(true);
            }
            n
        });
    });
    row_owner.set(Some(owner));
    batch(|| {
        a.set(1);
        b.set(1);
    });
    assert!(!ran.get(), "the outer run stopped once its owner went");
    assert!(
        runtime.take_failures().is_empty(),
        "disposal during a nested read is no failure"
    );
    outer.dispose();
}

#[test]
#[should_panic(expected = "after its owner was disposed")]
fn reading_a_disposed_signal_panics() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, count) = create_root(|| signal(0));
    owner.dispose();
    count.get();
}

#[test]
fn context_reaches_what_is_made_below() {
    #[derive(Clone, PartialEq, Debug)]
    struct Accent(&'static str);
    run(
        || {
            provide_context(Accent("blue"));
            let (_, found) = create_root(use_context::<Accent>);
            (found, use_context::<u32>())
        },
        |(found, missing)| {
            assert_eq!(found, Some(Accent("blue")));
            assert_eq!(missing, None);
        },
    );
}

#[test]
fn a_panicking_effect_is_reported_with_its_owner() {
    let runtime = Runtime::default();
    let (owner, ()) = {
        let _entered = runtime.enter();
        create_root(|| effect(|| panic!("boom")))
    };
    let failures = runtime.take_failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].1, "boom");
    assert_ne!(failures[0].0, owner, "the effect's own node ran it");
}

#[test]
fn batches_and_untracked_reads() {
    let runs = Rc::new(RefCell::new(0));
    let r = runs.clone();
    run(
        move || {
            let a = signal(0);
            let b = signal(0);
            effect(move || {
                a.get();
                untracked(|| b.get());
                *r.borrow_mut() += 1;
            });
            (a, b)
        },
        |(a, b)| {
            batch(|| {
                a.set(1);
                a.set(2);
            });
            b.set(5);
            assert_eq!(*runs.borrow(), 2);
        },
    );
}

#[test]
fn what_is_made_under_an_owner_disposed_while_it_runs_goes_at_once() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let before = runtime.slots_in_use();
    let (owner, ()) = create_root(|| {
        let _ = signal(0);
    });
    let cleaned = Rc::new(RefCell::new(false));
    let runs = Rc::new(RefCell::new(0));
    let (c, r) = (cleaned.clone(), runs.clone());
    let (made, root) = owner.scope(move || {
        // A listener closing the view it belongs to, then going on.
        owner.dispose();
        let made = signal(1);
        effect(move || *r.borrow_mut() += 1);
        cleanup(move || *c.borrow_mut() = true);
        let (root, inner) = create_root(|| signal(2));
        (made, (root, inner))
    });
    assert_eq!(made.try_get(), None, "disposed at once");
    assert_eq!(root.1.try_get(), None, "a root made there too");
    assert!(!root.0.is_live());
    assert_eq!(*runs.borrow(), 0, "the effect never runs");
    assert!(*cleaned.borrow(), "a cleanup runs at once");
    assert_eq!(runtime.slots_in_use(), before, "nothing stays");
}

#[test]
fn an_owner_disposed_in_a_nested_run_is_not_current_again() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let before = runtime.slots_in_use();
    let (outer, ()) = create_root(|| ());
    let (inner, ()) = outer.run(|| create_root(|| ()));
    let made = outer.scope(|| {
        inner.scope(|| outer.dispose());
        // Back under `outer`, gone meanwhile.
        signal(1)
    });
    assert_eq!(made.try_get(), None);
    inner.dispose();
    assert_eq!(runtime.slots_in_use(), before);
}

#[test]
fn a_listener_of_a_disposed_owner_does_not_run() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let runs = Rc::new(RefCell::new(0));
    let r = runs.clone();
    let (owner, listener) = create_root(move || {
        crate::element::Listener::<()>::from(move |_: &()| *r.borrow_mut() += 1)
    });
    listener.call(&());
    assert_eq!(*runs.borrow(), 1);
    owner.dispose();
    listener.call(&());
    assert_eq!(*runs.borrow(), 1, "its view is gone");
}

#[test]
fn a_stored_value_reads_without_subscribing() {
    let runs = Rc::new(RefCell::new(0));
    let r = runs.clone();
    run(
        move || {
            let cache = stored(1);
            effect(move || {
                let _ = cache.get();
                *r.borrow_mut() += 1;
            });
            cache
        },
        |cache| {
            assert_eq!(cache.get(), 1);
            cache.replace(2);
            assert_eq!(cache.get(), 2);
            assert_eq!(*runs.borrow(), 1, "nothing subscribed to it");
        },
    );
}

/// A computation reads a memo that is to run again, and the memo's run
/// lets the owner both are in go (as a list's rows memo lets a cell's
/// content go), then nodes are made elsewhere and take the freed slots:
/// the read gives the memo's last value, never a new node's, and neither
/// run writes its result into a node made in its slot.
#[test]
fn a_memo_disposed_while_a_read_brings_it_up_to_date_gives_its_last_value() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, (a, b)) = create_root(|| (signal(0), signal(0)));
    let cell: Rc<std::cell::Cell<Option<Owner>>> = Rc::default();
    let made: Rc<RefCell<Vec<Signal<i32>>>> = Rc::default();
    let read = Rc::new(RefCell::new(Vec::new()));
    let (c, m, r) = (cell.clone(), made.clone(), read.clone());
    let (owner, ()) = create_root(move || {
        let memo: Rc<std::cell::Cell<Option<Memo<i32>>>> = Rc::default();
        let slot = memo.clone();
        // Runs first when `a` and `b` change together, and reads the memo
        // before it ran.
        let _reader = computed(move || {
            a.get();
            if let Some(memo) = slot.get() {
                r.borrow_mut().push(memo.get());
            }
        });
        memo.set(Some(computed(move || {
            let n = b.get();
            if n == 1 {
                c.get().expect("the cell").dispose();
                m.borrow_mut()
                    .extend(outer.run(|| (0..8).map(|_| signal(-1)).collect::<Vec<_>>()));
            }
            n * 10
        })));
    });
    cell.set(Some(owner));
    batch(|| {
        a.set(1);
        b.set(1);
    });
    assert_eq!(*read.borrow(), [0]);
    let values: Vec<i32> = made.borrow().iter().map(|s| s.get()).collect();
    assert_eq!(values, [-1; 8]);
    outer.dispose();
}

/// As above, with computations taking the freed slots: once the read
/// returns, what the reader reads goes to no one, never to a computation
/// made in its slot, which would then run again for a source it never
/// read.
#[test]
fn a_reader_let_go_by_the_memo_it_reads_tracks_into_no_new_computation() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, (a, b, x)) = create_root(|| (signal(0), signal(0), signal(0)));
    let cell: Rc<std::cell::Cell<Option<Owner>>> = Rc::default();
    let runs: Rc<RefCell<Vec<u32>>> = Rc::default();
    let made: Rc<RefCell<Vec<Memo<()>>>> = Rc::default();
    let (c, r, m) = (cell.clone(), runs.clone(), made.clone());
    let (owner, ()) = create_root(move || {
        let memo: Rc<std::cell::Cell<Option<Memo<i32>>>> = Rc::default();
        let slot = memo.clone();
        // Runs first when `a` and `b` change together, reads the memo
        // before it ran, then `x`.
        let _reader = computed(move || {
            a.get();
            if let Some(memo) = slot.get() {
                memo.get();
                x.get();
            }
        });
        memo.set(Some(computed(move || {
            let n = b.get();
            if n == 1 {
                c.get().expect("the cell").dispose();
                let (r, m) = (r.clone(), m.clone());
                outer.run(move || {
                    for i in 0..8 {
                        r.borrow_mut().push(0);
                        let r = r.clone();
                        m.borrow_mut()
                            .push(computed(move || r.borrow_mut()[i] += 1));
                    }
                });
            }
            n * 10
        })));
    });
    cell.set(Some(owner));
    batch(|| {
        a.set(1);
        b.set(1);
    });
    assert_eq!(*runs.borrow(), [1; 8]);
    x.set(1);
    for memo in made.borrow().iter() {
        memo.get();
    }
    assert_eq!(*runs.borrow(), [1; 8]);
    outer.dispose();
}

/// A computation's cleanup lets the computation go, and nodes made after
/// take its slot: cleaning it stops there, and runs no cleanup of theirs.
#[test]
fn a_computation_let_go_by_its_cleanup_leaves_the_nodes_in_its_slot_alone() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, a) = create_root(|| signal(0));
    let cell: Rc<std::cell::Cell<Option<Owner>>> = Rc::default();
    let cleaned: Rc<RefCell<Vec<u32>>> = Rc::default();
    let (c, k) = (cell.clone(), cleaned.clone());
    let (owner, ()) = create_root(move || {
        let _cleaning = computed(move || {
            a.get();
            let (c, k) = (c.clone(), k.clone());
            cleanup(move || {
                c.get().expect("the cell").dispose();
                outer.run(move || {
                    for i in 0..8 {
                        k.borrow_mut().push(0);
                        let k = k.clone();
                        computed(move || {
                            let k = k.clone();
                            cleanup(move || k.borrow_mut()[i] += 1);
                        });
                    }
                });
            });
        });
    });
    cell.set(Some(owner));
    a.set(1);
    assert_eq!(*cleaned.borrow(), [0; 8]);
    outer.dispose();
    assert_eq!(*cleaned.borrow(), [1; 8]);
}

/// Large list memo update benchmark: 10k row memos updated 100 times.
/// `cargo test --release -p nsh-core --lib bench_list_memo_updates -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_list_memo_updates() {
    use std::{hint::black_box, time::Instant};

    const ROWS: usize = 10_000;
    const UPDATES: usize = 100;

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (trigger, memos)) = create_root(|| {
        let trigger = signal(0usize);
        let memos: Vec<Memo<usize>> = (0..ROWS)
            .map(|row| computed(move || black_box(trigger.get().wrapping_add(row))))
            .collect();
        (trigger, memos)
    });

    for i in 1..=5 {
        trigger.set(black_box(i));
    }

    let start = Instant::now();
    for i in 6..6 + UPDATES {
        trigger.set(black_box(i));
    }
    let elapsed = start.elapsed();

    assert_eq!(memos[ROWS - 1].get(), (5 + UPDATES) + (ROWS - 1));
    assert!(runtime.take_failures().is_empty());
    eprintln!(
        "bench_list_memo_updates: {ROWS} rows x {UPDATES} updates = {:.3} ms ({:.1} ns/call)",
        elapsed.as_secs_f64() * 1000.0,
        elapsed.as_nanos() as f64 / (ROWS * UPDATES) as f64,
    );
    owner.dispose();
}

#[test]
fn nested_batches_flush_only_at_outermost_exit() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    run(
        move || {
            let a = signal(0);
            let b = signal(0);
            effect(move || log.borrow_mut().push((a.get(), b.get())));
            (a, b)
        },
        |(a, b)| {
            assert_eq!(*seen.borrow(), [(0, 0)]);
            batch(|| {
                a.set(1);
                batch(|| {
                    b.set(2);
                });
                // Inner batch joined the outer round and must not flush yet.
                assert_eq!(*seen.borrow(), [(0, 0)]);
                a.set(3);
            });
            assert_eq!(*seen.borrow(), [(0, 0), (3, 2)]);
        },
    );
}

#[test]
fn batch_panic_flushes_and_leaves_graph_clean() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    run(
        move || {
            let a = signal(0);
            let b = signal(0);
            effect(move || log.borrow_mut().push((a.get(), b.get())));
            (a, b)
        },
        |(a, b)| {
            // Panic escaping an outer batch flushes writes and closes the round.
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                batch(|| {
                    a.set(1);
                    panic!("outer batch boom");
                });
            }));
            assert!(panicked.is_err());
            assert_eq!(*seen.borrow(), [(0, 0), (1, 0)]);
            assert!(!graph().in_round());

            // Panic in an inner batch caught inside an outer batch does not flush early.
            batch(|| {
                a.set(2);
                let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    batch(|| {
                        b.set(5);
                        panic!("inner batch boom");
                    });
                }));
                assert!(inner.is_err());
                assert_eq!(*seen.borrow(), [(0, 0), (1, 0)]);
                b.set(6);
            });
            assert_eq!(*seen.borrow(), [(0, 0), (1, 0), (2, 6)]);

            // Graph remains usable outside batches afterwards.
            a.set(9);
            assert_eq!(*seen.borrow(), [(0, 0), (1, 0), (2, 6), (9, 6)]);
        },
    );
}

#[test]
fn untracked_panic_restores_listener() {
    let runs = Rc::new(RefCell::new(0));
    let r = runs.clone();
    run(
        move || {
            let a = signal(0);
            let b = signal(0);
            let c = signal(0);
            effect(move || {
                a.get();
                let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    untracked(|| {
                        untracked(|| {
                            b.get();
                        });
                        panic!("untracked boom");
                    });
                }));
                assert!(caught.is_err());
                // Listener must be restored so `c` is still tracked.
                c.get();
                *r.borrow_mut() += 1;
            });
            (a, b, c)
        },
        |(a, b, c)| {
            assert_eq!(*runs.borrow(), 1);
            b.set(1);
            assert_eq!(*runs.borrow(), 1, "`b` was read untracked");
            c.set(1);
            assert_eq!(*runs.borrow(), 2, "`c` subscribed after panic unwind");
            a.set(1);
            assert_eq!(*runs.borrow(), 3);
        },
    );
}

#[test]
fn with_untracked_updates_stale_and_pending_memos_without_subscribing() {
    let effect_runs = Rc::new(RefCell::new(0));
    let r = effect_runs.clone();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s = seen.clone();
    run(
        move || {
            let trigger = signal(0);
            let base = signal(1);
            let doubled = computed(move || base.get() * 2);
            let quadrupled = computed(move || doubled.get() * 2);
            let bound_prop = crate::element::Prop::bind(move || base.get() + 10);
            let read_only = base.read_only();
            effect(move || {
                trigger.get();
                let d = doubled.with_untracked(|v| *v);
                let q = quadrupled.get_untracked();
                let p = bound_prop.with_untracked(|v| *v);
                let ro = read_only.with_untracked(|v| *v);
                s.borrow_mut().push((d, q, p, ro));
                *r.borrow_mut() += 1;
            });
            (trigger, base, doubled, quadrupled, bound_prop, read_only)
        },
        |(trigger, base, doubled, quadrupled, bound_prop, read_only)| {
            assert_eq!(*effect_runs.borrow(), 1);
            assert_eq!(*seen.borrow(), [(2, 4, 11, 1)]);

            // Inside a batch, memos are stale/pending until read or flushed.
            batch(|| {
                base.set(5);
                assert_eq!(doubled.with_untracked(|v| *v), 10);
                assert_eq!(quadrupled.get_untracked(), 20);
                assert_eq!(bound_prop.get_untracked(), 15);
                assert_eq!(read_only.get_untracked(), 5);
            });
            // Effect did not subscribe to `base`, `doubled`, `quadrupled`, `bound_prop`, or `read_only`.
            assert_eq!(*effect_runs.borrow(), 1);

            trigger.set(1);
            assert_eq!(*effect_runs.borrow(), 2);
            assert_eq!(*seen.borrow(), [(2, 4, 11, 1), (10, 20, 15, 5)]);
        },
    );
}

#[test]
fn owner_run_nested_and_panic_restores_owner_and_listener() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, ()) = create_root(|| ());
    let (other, ()) = create_root(|| ());

    // Top-level panic inside `Owner::run` (opens and closes its own round).
    let top_caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        other.run(|| {
            assert_eq!(Owner::current(), other);
            panic!("top-level owner run boom");
        });
    }));
    assert!(top_caught.is_err());
    assert_eq!(Owner::current(), Owner::detached());
    assert!(!graph().in_round());

    // Nested panic inside an effect restores both owner and listener.
    let runs = Rc::new(RefCell::new(0));
    let r = runs.clone();
    let watched = outer.run(|| {
        let watched = signal(0);
        let r = r.clone();
        effect(move || {
            let before = Owner::current();
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                other.run(|| {
                    assert_eq!(Owner::current(), other);
                    outer.run(|| {
                        assert_eq!(Owner::current(), outer);
                    });
                    assert_eq!(Owner::current(), other);
                    panic!("owner run boom");
                });
            }));
            assert!(caught.is_err());
            assert_eq!(Owner::current(), before);
            // Listener was restored so `watched` still tracks into this effect.
            watched.get();
            *r.borrow_mut() += 1;
        });
        watched
    });
    assert!(!graph().in_round());
    assert_eq!(*runs.borrow(), 1);
    watched.set(1);
    assert_eq!(*runs.borrow(), 2);
    other.dispose();
    outer.dispose();
}

#[test]
fn create_root_panic_disposes_partial_root_and_restores_state() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, ()) = create_root(|| ());

    // Top-level panic inside `create_root` (opens and closes its own round).
    let top_cleaned = Rc::new(Cell::new(false));
    let tc = top_cleaned.clone();
    let before_top_slots = graph().slots().0;
    let top_caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _ = create_root(move || {
            let _s = signal(1);
            cleanup(move || tc.set(true));
            panic!("top-level create_root boom");
        });
    }));
    assert!(top_caught.is_err());
    assert!(top_cleaned.get(), "top-level failed root cleanup ran");
    assert_eq!(graph().slots().0, before_top_slots, "no slots leaked");
    assert_eq!(Owner::current(), Owner::detached());
    assert!(!graph().in_round());

    // Panic inside an effect restores owner and listener and disposes the partial root.
    let cleaned = Rc::new(Cell::new(false));
    let leaked_signal: Rc<Cell<Option<Signal<i32>>>> = Rc::default();
    let runs = Rc::new(RefCell::new(0));
    let (c, ls, r) = (cleaned.clone(), leaked_signal.clone(), runs.clone());
    let watched = outer.run(move || {
        let watched = signal(0);
        let (c, ls, r) = (c.clone(), ls.clone(), r.clone());
        effect(move || {
            let before_owner = Owner::current();
            let before_slots = graph().slots().0;
            let c2 = c.clone();
            let ls2 = ls.clone();
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _ = create_root(move || {
                    let s = signal(7);
                    ls2.set(Some(s));
                    cleanup(move || c2.set(true));
                    panic!("create_root boom");
                });
            }));
            assert!(caught.is_err());
            assert_eq!(Owner::current(), before_owner);
            assert_eq!(graph().slots().0, before_slots, "failed root left no slots");
            // Listener was restored.
            watched.get();
            *r.borrow_mut() += 1;
        });
        watched
    });
    assert!(!graph().in_round());
    assert!(cleaned.get(), "cleanup of failed root ran");
    assert_eq!(
        leaked_signal.get().expect("signal made").try_get(),
        None,
        "signal in failed root was disposed"
    );
    assert_eq!(*runs.borrow(), 1);
    watched.set(1);
    assert_eq!(*runs.borrow(), 2);
    outer.dispose();
}

#[test]
fn disposed_run_unwinds_cleanly_through_all_guards() {
    #[derive(Clone, Copy)]
    enum Kind {
        Batch,
        Untracked,
        OwnerRun,
        CreateRoot,
    }

    for kind in [
        Kind::Batch,
        Kind::Untracked,
        Kind::OwnerRun,
        Kind::CreateRoot,
    ] {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (outer, (trigger, other_owner)) = create_root(|| {
            let trigger = signal(0);
            let (other, ()) = create_root(|| ());
            (trigger, other)
        });
        let owner_cell: Rc<Cell<Option<Owner>>> = Rc::default();
        let root_cleaned = Rc::new(Cell::new(false));
        let still_ran = Rc::new(Cell::new(false));
        let (oc, rc, sr) = (owner_cell.clone(), root_cleaned.clone(), still_ran.clone());
        let (owner, ()) = create_root(move || {
            let sibling = signal(1);
            let (oc, rc, sr) = (oc.clone(), rc.clone(), sr.clone());
            computed(move || {
                let n = trigger.get();
                if n == 1 {
                    let dispose_and_read = || {
                        oc.get().expect("owner").dispose();
                        sibling.get();
                        sr.set(true);
                    };
                    match kind {
                        Kind::Batch => batch(dispose_and_read),
                        Kind::Untracked => untracked(dispose_and_read),
                        Kind::OwnerRun => other_owner.run(dispose_and_read),
                        Kind::CreateRoot => {
                            let rc = rc.clone();
                            let _ = create_root(move || {
                                cleanup(move || rc.set(true));
                                dispose_and_read();
                            });
                        }
                    }
                    sr.set(true);
                }
                n
            });
        });
        owner_cell.set(Some(owner));
        trigger.set(1);
        assert!(!still_ran.get(), "run stopped quietly");
        assert!(
            runtime.take_failures().is_empty(),
            "DisposedRun through guard must not record a failure"
        );
        assert!(!graph().in_round(), "round closed cleanly");
        assert_eq!(graph().listener(), NONE, "listener restored cleanly");
        if matches!(kind, Kind::CreateRoot) {
            assert!(root_cleaned.get(), "partial root disposed on DisposedRun");
        }
        other_owner.dispose();
        outer.dispose();
    }
}

#[test]
fn dropping_replaced_signal_value_that_disposes_owner_skips_notification() {
    struct DisposeOnDrop(Option<Owner>);
    impl Drop for DisposeOnDrop {
        fn drop(&mut self) {
            if let Some(owner) = self.0.take() {
                owner.dispose();
            }
        }
    }

    for held_during_write in [false, true] {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let runs = Rc::new(Cell::new(0));
        let r = runs.clone();
        let (owner, sig) = create_root(move || {
            let sig = signal_with(DisposeOnDrop(None), SignalEquals::Never);
            let r = r.clone();
            effect(move || {
                sig.with(|_| ());
                r.set(r.get() + 1);
            });
            sig
        });
        assert_eq!(runs.get(), 1);
        sig.set(DisposeOnDrop(Some(owner)));
        assert_eq!(runs.get(), 2);

        if held_during_write {
            // Forces the boxed-replacement path: `with` keeps the old Rc alive
            // until it returns, so the write notifies first and dropping the
            // reader's handle disposes the owner afterwards.
            sig.with(|_| {
                sig.set(DisposeOnDrop(None));
            });
            assert!(!owner.is_live(), "reader dropping old value disposed owner");
            assert_eq!(runs.get(), 3);
            assert!(!sig.try_set(DisposeOnDrop(None)));
        } else {
            // In-place Rc::get_mut replacement drops the old value before
            // notifying, so the disposed signal must not notify again.
            sig.set(DisposeOnDrop(None));
            assert!(!owner.is_live(), "old value's Drop disposed the owner");
            assert_eq!(runs.get(), 2, "disposed signal must not notify again");
        }
    }
}

/// A handler's batch runs its effects once at its end; `flush` (what a
/// component API read does) runs what it queued so far, and the batch goes
/// on for the writes after it. Outside a handler's batch, or in an effect,
/// `flush` does nothing.
#[test]
fn a_flush_in_a_handler_batch_runs_its_effects_so_far() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    run(
        move || {
            let n = signal(0);
            effect(move || log.borrow_mut().push(n.get()));
            n
        },
        |n| {
            crate::reactive::handler_batch(Rust, || {
                n.set(1);
                n.set(2);
                assert_eq!(*seen.borrow(), [0]);
                crate::reactive::flush(Rust);
                assert_eq!(*seen.borrow(), [0, 2]);
                // Nothing queued: nothing runs.
                crate::reactive::flush(Rust);
                n.set(3);
                assert_eq!(*seen.borrow(), [0, 2]);
            });
            assert_eq!(*seen.borrow(), [0, 2, 3]);
            // A plain batch is not brought forward.
            batch(|| {
                n.set(4);
                crate::reactive::flush(Rust);
                assert_eq!(*seen.borrow(), [0, 2, 3]);
            });
            assert_eq!(*seen.borrow(), [0, 2, 3, 4]);
        },
    );
}

#[test]
fn owner_parent_after_compact_returns_none_without_panicking() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (placeholder, ()) = create_root(|| ());
    let (parent, ()) = create_root(|| ());
    placeholder.dispose();
    let (child, ()) = parent.run(|| create_root(|| ()));
    let parent_id = parent.0.expect("parent handle").id;
    let child_id = child.0.expect("child handle").id;
    assert!(child_id < parent_id, "child reused lower slot");

    parent.dispose();
    graph().compact();
    assert!(
        graph().slots().1 <= parent_id as usize,
        "parent slot was popped by compact()"
    );

    assert!(
        child.parent().is_none(),
        "compacted parent returns None without panicking"
    );
    assert!(boundary_of(child).is_none());

    // Growing the arena back past `parent_id` must not resurrect a stale parent link.
    let (recreated, ()) = create_root(|| ());
    assert_eq!(recreated.0.expect("recreated handle").id, parent_id);
    assert!(
        child.parent().is_none(),
        "reused parent slot with a newer generation still returns None"
    );

    recreated.dispose();
    child.dispose();
}

/// A shared element's resize mode is passed as a value, as other options
/// are (`View::shared_resize(SharedResize::Scale)`).
#[test]
fn a_shared_resize_value_is_static() {
    let r: Reactive<crate::SharedResize> = crate::SharedResize::Scale.into_reactive();
    assert!(matches!(r, Reactive::Static(crate::SharedResize::Scale)));
    let _ = crate::element::view().shared_resize(crate::SharedResize::Clip);
}

/// Debug builds report a signal written inside an effect or a component
/// body, whichever way the Rust code writes it: `set` as much as `update`.
#[cfg(debug_assertions)]
mod write_warnings {
    use std::sync::Once;

    use super::*;

    thread_local! {
        static WARNINGS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    struct Capture;

    impl log::Log for Capture {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.target() == "nsh_core::reactive" && metadata.level() == log::Level::Warn
        }

        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata()) {
                WARNINGS.with_borrow_mut(|lines| lines.push(record.args().to_string()));
            }
        }

        fn flush(&self) {}
    }

    static CAPTURE: Capture = Capture;

    fn capture() {
        static INSTALL: Once = Once::new();
        INSTALL.call_once(|| {
            if log::set_logger(&CAPTURE).is_ok() {
                log::set_max_level(log::LevelFilter::Warn);
            }
        });
        WARNINGS.with_borrow_mut(Vec::clear);
    }

    fn take() -> Vec<String> {
        WARNINGS.with_borrow_mut(std::mem::take)
    }

    #[test]
    fn sets_in_effects_are_reported_like_updates() {
        capture();
        run(
            || {
                let source = signal(0);
                let by_set = signal(0);
                let by_try_set = signal(0);
                let by_update = signal(0);
                let made = line!() + 1;
                effect(move || {
                    let value = source.get();
                    by_set.set(value);
                    by_try_set.try_set(value);
                    by_update.update(|n| *n = value);
                });
                (source, by_set, by_try_set, by_update, made)
            },
            |(source, _, _, _, made)| {
                let warnings = take();
                assert_eq!(warnings.len(), 3, "{warnings:?}");
                assert!(
                    warnings.iter().all(|w| w.contains("written in an effect")),
                    "{warnings:?}"
                );
                // Each names the line that wrote and where the effect was made.
                let file = file!();
                for (warning, line) in warnings.iter().zip([made + 2, made + 3, made + 4]) {
                    assert!(
                        warning.contains(&format!(" at {file}:{line}:")),
                        "{warning}"
                    );
                    assert!(
                        warning.contains(&format!("(effect made at {file}:{made}:")),
                        "{warning}"
                    );
                }
                // Once per signal and generation, as `update` already was.
                source.set(1);
                assert!(take().is_empty());
            },
        );
    }

    #[test]
    fn sets_in_component_bodies_are_reported_like_updates() {
        capture();
        run(
            || {
                let outer = signal(0);
                let other = signal(0);
                let owner = create_root(|| {
                    r::component_body(Rust, || {
                        outer.set(1);
                        other.update(|n| *n += 1);
                        // The body's own signal is not reported.
                        let own = signal(0);
                        own.set(1);
                    });
                })
                .0;
                (outer, other, owner)
            },
            |(_, _, owner)| {
                let warnings = take();
                assert_eq!(warnings.len(), 2, "{warnings:?}");
                assert!(
                    warnings
                        .iter()
                        .all(|w| w.contains("written in a component body")),
                    "{warnings:?}"
                );
                owner.dispose();
            },
        );
    }

    #[test]
    fn untracked_sets_are_not_reported() {
        capture();
        run(
            || {
                let target = signal(0);
                effect(move || untracked(|| target.set(1)));
                target
            },
            |target| {
                target.set(2);
                assert!(take().is_empty());
            },
        );
    }
}

/// A cleanup reads what its owner made: before the owner runs again, when
/// it is disposed, and when an owner around it is.
#[test]
fn a_cleanup_reads_and_writes_what_its_owner_made() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let log = Rc::new(RefCell::new(Vec::new()));
    let again = signal(0);
    // Outlives the owner and reads its signal: a cleanup's write does not
    // wake it, as the signal goes right after.
    let shown: Rc<Cell<Option<Signal<i32>>>> = Rc::default();
    let (outer, handles) = create_root(|| {
        let (seen, shown) = (log.clone(), shown.clone());
        let handles = Rc::new(RefCell::new(Vec::new()));
        let made = handles.clone();
        effect(move || {
            let run = again.get();
            let count = signal(run);
            let twice = computed(move || count.get() * 2);
            let kept = stored(vec![run]);
            // What the owner made goes before its own cleanups, the last
            // made first.
            for child in ["first", "last"] {
                let seen = seen.clone();
                effect(move || {
                    let (seen, read) = (seen.clone(), count.get());
                    cleanup(move || seen.borrow_mut().push(format!("{child} {read}")));
                });
            }
            made.borrow_mut().push((count, twice, kept));
            shown.set(Some(count));
            let seen = seen.clone();
            cleanup(move || {
                let read = (count.get(), twice.get(), kept.with(|k| k.clone()));
                seen.borrow_mut().push(format!("own {read:?}"));
                count.set(-1);
                kept.with(|k| k.push(7));
                let read = (count.get_untracked(), kept.with(|k| k.len()));
                seen.borrow_mut().push(format!("written {read:?}"));
            });
        });
        handles
    });
    let taken = || std::mem::take(&mut *log.borrow_mut());
    again.set(5);
    assert_eq!(
        taken(),
        ["last 0", "first 0", "own (0, 0, [0])", "written (-1, 2)"]
    );
    let watched = Rc::new(RefCell::new(Vec::new()));
    let (watcher, ()) = create_root(|| {
        let (count, watched) = (shown.get().unwrap(), watched.clone());
        effect(move || watched.borrow_mut().push(count.get()));
    });
    outer.dispose();
    assert_eq!(
        taken(),
        ["last 5", "first 5", "own (5, 10, [5])", "written (-1, 2)"]
    );
    assert_eq!(*watched.borrow(), [5]);
    // Once the cleanups ran they are gone, their slots with them.
    for (count, twice, kept) in handles.borrow().iter() {
        assert_eq!((count.try_get(), twice.try_get()), (None, None));
        assert_eq!(kept.try_with(|_| ()), None);
    }
    watcher.dispose();
    let (used, _) = graph().slots();
    assert_eq!(used, 1, "only `again` is left");
}

#[test]
fn a_cleanup_that_disposes_its_owner_leaves_no_value_behind() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let again = signal(0);
    let root: Rc<Cell<Option<Owner>>> = Rc::default();
    let read = Rc::new(Cell::new(None));
    let (outer, ()) = create_root(|| {
        let (root, read) = (root.clone(), read.clone());
        effect(move || {
            let count = signal(again.get());
            let twice = computed(move || count.get() + 1);
            let (root, read) = (root.clone(), read.clone());
            cleanup(move || {
                if let Some(root) = root.take() {
                    root.dispose();
                    read.set(twice.try_get());
                }
            });
        });
    });
    root.set(Some(outer));
    again.set(5);
    assert_eq!(read.get(), Some(1));
    let (used, _) = graph().slots();
    assert_eq!(used, 1, "only `again` is left");
}

/// In a round, as every event handler is, what a write wakes runs once the
/// owner's values are gone: a cleanup's write to one wakes nothing outside,
/// which would read it then and panic.
#[test]
fn a_cleanup_writing_its_owners_signal_wakes_no_reader_outside() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let made: Rc<Cell<Option<Signal<i32>>>> = Rc::default();
    let set = made.clone();
    let (owner, ()) = create_root(|| {
        let count = signal(1);
        set.set(Some(count));
        cleanup(move || assert!(count.try_set(-1)));
    });
    let seen = Rc::new(RefCell::new(Vec::new()));
    let (count, log) = (made.get().unwrap(), seen.clone());
    let (reader, ()) = create_root(|| effect(move || log.borrow_mut().push(count.get())));
    batch(|| owner.dispose());
    assert_eq!(*seen.borrow(), [1]);
    assert!(graph().data.failures.is_empty(), "the reader panicked");
    reader.dispose();
}

/// A memo that never had a value reads as gone in a cleanup, not as a
/// panic that ends the cleanup.
#[test]
fn a_cleanup_finds_a_failed_memo_gone() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let read = Rc::new(Cell::new(None));
    let set = read.clone();
    let (owner, ()) = create_root(|| {
        let failed: Memo<i32> = computed(|| panic!("no value"));
        cleanup(move || set.set(Some(failed.try_get())));
    });
    owner.dispose();
    assert_eq!(read.get(), Some(None));
}
