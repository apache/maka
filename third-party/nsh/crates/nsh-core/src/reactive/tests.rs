//! The graph's scheduling on a plain Rust host: numbers as values,
//! closures as computations.

use std::{
    cell::{Cell, RefCell, UnsafeCell},
    rc::Rc,
};

use super::*;

#[derive(Clone, Copy)]
struct Test;

type Func = Rc<dyn Fn(i64) -> Option<i64>>;

thread_local! {
    static GRAPH: UnsafeCell<Graph<Test>> = UnsafeCell::new(Graph::new(TestData::default()));
}

#[derive(Default)]
struct TestData {
    runaway: bool,
}

// SAFETY: one graph per thread; the module's borrows are short.
unsafe impl Host for Test {
    type Value = i64;
    type Func = Func;
    type Equals = fn(i64, i64) -> bool;
    type Cleanup = Box<dyn FnOnce()>;
    type Context = (u32, i64);
    type Data = TestData;

    unsafe fn graph<'a>(self) -> &'a mut Graph<Self> {
        // SAFETY: the thread's graph lives as long as the thread.
        GRAPH.with(|g| unsafe { &mut *g.get() })
    }
    fn empty() -> i64 {
        0
    }
    fn dup(self, v: &i64) -> i64 {
        *v
    }
    fn free(self, _: i64) {}
    fn dup_func(self, f: &Func) -> Func {
        f.clone()
    }
    fn free_func(self, _: Func) {}
    fn dup_equals(self, e: &Self::Equals) -> Self::Equals {
        *e
    }
    fn free_equals(self, _: Self::Equals) {}
    fn call(self, f: &Func, prev: i64) -> Option<i64> {
        f(prev)
    }
    fn same(self, a: &i64, b: &i64) -> bool {
        a == b
    }
    fn truthy(self, v: &i64) -> bool {
        *v != 0
    }
    fn custom_changed(self, e: &Self::Equals, prev: i64, next: &i64) -> bool {
        !e(prev, *next)
    }
    fn run_cleanup(self, f: Box<dyn FnOnce()>) {
        f();
    }
    fn free_cleanup(self, _: Box<dyn FnOnce()>) {}
    fn runaway(self) {
        // SAFETY: a short borrow.
        unsafe { self.graph() }.data.runaway = true;
    }
}

fn graph() -> &'static mut Graph<Test> {
    // SAFETY: tests take short borrows.
    unsafe { Test.graph() }
}

fn signal(v: i64) -> u32 {
    graph().signal(v, Equals::Default)
}

fn get(id: u32) -> i64 {
    read(Test, id)
}

fn set(id: u32, v: i64) {
    write(Test, id, v);
}

fn func(f: impl Fn(i64) -> i64 + 'static) -> Func {
    Rc::new(move |prev| Some(f(prev)))
}

fn computed(f: impl Fn() -> i64 + 'static) -> u32 {
    memo(Test, func(move |_| f()), 0, Equals::Default, false)
}

fn render_effect(f: impl Fn() + 'static) -> u32 {
    effect(
        Test,
        Kind::Effect,
        func(move |_| {
            f();
            0
        }),
        0,
    )
}

/// An effect whose value is what `f` gives, as a host's effect that sets a
/// prop keeps it.
fn binding(f: impl Fn() -> i64 + 'static) -> TextBinding {
    let id = effect(Test, Kind::Effect, func(move |_| f()), 0);
    TextBinding {
        id,
        generation: graph().generation(id),
    }
}

/// An effect that reads `beside` and makes the binding of input 7 again on
/// each of its runs, as a spread does: the binding gives what `f` gives.
fn spread(beside: u32, f: impl Fn() -> i64 + Clone + 'static) -> Rc<Cell<TextBinding>> {
    let last = Rc::new(Cell::new(None));
    let current = Rc::new(Cell::new(TextBinding {
        id: NONE,
        generation: 0,
    }));
    let now = current.clone();
    render_effect(move || {
        get(beside);
        let text = binding(f.clone());
        let given = *graph().value(text.id);
        graph().rebound(7, text, last.replace(Some(given)) == Some(given));
        now.set(text);
    });
    current
}

/// The inputs that go back to their bindings' texts, since the last call.
fn rewritten() -> Vec<u32> {
    let rewritten = graph().take_rewritten();
    rewritten.into_iter().map(|(input, _)| input).collect()
}

fn user_effect(f: impl Fn() + 'static) -> u32 {
    effect(
        Test,
        Kind::UserEffect,
        func(move |_| {
            f();
            0
        }),
        0,
    )
}

#[test]
fn a_diamond_runs_each_memo_once_per_write() {
    let a = signal(1);
    let runs = Rc::new(Cell::new(0));
    let b = computed(move || get(a) + 1);
    let c = computed(move || get(a) * 2);
    let d = {
        let runs = runs.clone();
        computed(move || {
            runs.set(runs.get() + 1);
            get(b) + get(c)
        })
    };
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    render_effect(move || log.borrow_mut().push(get(d)));
    set(a, 2);
    set(a, 3);
    assert_eq!(*seen.borrow(), [4, 7, 10]);
    assert_eq!(runs.get(), 3, "once at first, once per write");
}

#[test]
fn a_batch_runs_effects_once_at_its_end() {
    let a = signal(1);
    let b = signal(1);
    let runs = Rc::new(Cell::new(0));
    let r = runs.clone();
    render_effect(move || {
        get(a);
        get(b);
        r.set(r.get() + 1);
    });
    batch(Test, || {
        set(a, 2);
        set(b, 2);
    });
    assert_eq!(runs.get(), 2);
}

#[test]
fn equal_writes_and_equal_memos_stop_there() {
    let a = signal(1);
    let parity = computed(move || get(a) % 2);
    let runs = Rc::new(Cell::new(0));
    let r = runs.clone();
    render_effect(move || {
        get(parity);
        r.set(r.get() + 1);
    });
    set(a, 1);
    assert_eq!(runs.get(), 1, "an equal write notifies no one");
    set(a, 3);
    assert_eq!(runs.get(), 1, "a memo that stays equal stops the change");
    set(a, 4);
    assert_eq!(runs.get(), 2);
}

#[test]
fn an_equal_write_gives_an_edited_input_back_and_runs_no_one() {
    let a = signal(1);
    let runs = Rc::new(Cell::new(0));
    let r = runs.clone();
    render_effect(move || {
        get(a);
        r.set(r.get() + 1);
    });
    let text = binding(move || get(a));
    set(a, 1);
    assert!(rewritten().is_empty(), "no one typed");
    graph().edited(7, &[text]);
    assert!(
        rewritten().is_empty(),
        "a write made before the edit is not one"
    );
    set(a, 1);
    assert_eq!(rewritten(), [7]);
    assert!(rewritten().is_empty(), "given once");
    assert_eq!(runs.get(), 1, "an equal write notifies no one");
    assert!(!graph().has_edits());
}

#[test]
fn a_write_an_edited_text_does_not_read_leaves_it() {
    let (a, b) = (signal(1), signal(1));
    let text = binding(move || get(a));
    graph().edited(7, &[text]);
    set(b, 1);
    set(b, 2);
    assert!(rewritten().is_empty());
    set(a, 1);
    assert_eq!(rewritten(), [7], "still watched");
}

#[test]
fn a_write_that_a_memo_stops_gives_an_edited_input_back() {
    let a = signal(1);
    let parity = computed(move || get(a) % 2);
    let named = computed(move || get(parity) + 10);
    let text = binding(move || get(named));
    for value in [1, 3] {
        graph().edited(7, &[text]);
        set(a, value);
        assert_eq!(rewritten(), [7], "wrote {value}");
    }
    graph().edited(7, &[text]);
    set(a, 4);
    assert!(
        rewritten().is_empty(),
        "another text goes to the input by itself"
    );
    assert!(!graph().has_edits());
}

#[test]
fn a_run_that_gives_the_same_text_gives_an_edited_input_back() {
    let a = signal(1);
    let text = binding(move || get(a) % 2);
    graph().edited(7, &[text]);
    set(a, 3);
    assert_eq!(rewritten(), [7]);
    // Written away and back before anything runs.
    graph().edited(7, &[text]);
    batch(Test, || {
        set(a, 4);
        set(a, 3);
    });
    assert_eq!(rewritten(), [7]);
    graph().edited(7, &[text]);
    set(a, 4);
    assert!(
        rewritten().is_empty(),
        "another text goes to the input by itself"
    );
    set(a, 4);
    assert!(rewritten().is_empty(), "and it shows that one");
}

/// A Rust view's binding is a memo: what it gives goes on to the input
/// through what reads it.
#[test]
fn a_memo_that_gives_an_edited_text_ends_the_watch_with_another_one() {
    let a = signal(1);
    let id = computed(move || get(a) % 2);
    let text = TextBinding {
        id,
        generation: graph().generation(id),
    };
    graph().edited(7, &[text]);
    set(a, 3);
    assert_eq!(rewritten(), [7]);
    graph().edited(7, &[text]);
    set(a, 4);
    assert!(rewritten().is_empty());
    assert!(
        !graph().has_edits(),
        "an edit the app takes leaves no watch"
    );
}

#[test]
fn a_later_edit_is_not_answered_by_a_write_before_it() {
    let a = signal(1);
    let text = binding(move || get(a));
    graph().edited(7, &[text]);
    set(a, 1);
    graph().edited(7, &[text]);
    assert!(rewritten().is_empty());
    set(a, 1);
    assert_eq!(rewritten(), [7]);
}

#[test]
fn only_the_input_typed_into_goes_back() {
    let a = signal(1);
    let (one, other) = (binding(move || get(a)), binding(move || get(a)));
    graph().edited(7, &[one]);
    set(a, 1);
    assert_eq!(rewritten(), [7]);
    graph().edited(7, &[one]);
    graph().edited(9, &[other]);
    set(a, 1);
    assert_eq!(rewritten(), [7, 9]);
}

#[test]
fn a_binding_disposed_after_the_edit_gives_nothing_back() {
    let a = signal(1);
    let (root, text) = with_root(Test, || binding(move || get(a)));
    graph().edited(7, &[text]);
    set(a, 1);
    dispose_owner(Test, root);
    assert!(rewritten().is_empty());
    graph().edited(7, &[text]);
    assert!(!graph().has_edits(), "one that is gone is not watched");
}

#[test]
fn a_binding_made_again_takes_the_edit_over() {
    let (a, beside) = (signal(1), signal(1));
    let text = spread(beside, move || get(a));
    graph().edited(7, &[text.get()]);
    set(beside, 2);
    set(beside, 2);
    assert!(rewritten().is_empty(), "nothing its text reads was written");
    set(a, 1);
    assert_eq!(rewritten(), [7]);
    // Both are written for one edit, in either order.
    for (first, then) in [((a, 1), (beside, 3)), ((beside, 4), (a, 1))] {
        graph().edited(7, &[text.get()]);
        batch(Test, || {
            set(first.0, first.1);
            set(then.0, then.1);
        });
        assert_eq!(rewritten(), [7], "{first:?}, {then:?}");
    }
    graph().edited(7, &[text.get()]);
    batch(Test, || {
        set(a, 2);
        set(beside, 5);
    });
    assert!(
        rewritten().is_empty(),
        "another text goes to the input by itself"
    );
    assert!(!graph().has_edits());
}

/// An input may have a binding beside the one that is made again.
#[test]
fn a_binding_made_again_leaves_the_edit_over_another() {
    let (a, b, beside) = (signal(1), signal(1), signal(1));
    let text = spread(beside, move || get(a));
    let other = binding(move || get(b));
    graph().edited(7, &[text.get(), other]);
    batch(Test, || {
        set(a, 2);
        set(beside, 2);
    });
    assert!(rewritten().is_empty());
    set(b, 1);
    assert_eq!(rewritten(), [7]);
}

/// No write is for the new binding's text; one for the old one's counts.
#[test]
fn an_edit_goes_with_a_binding_made_again_that_reads_nothing() {
    for write in [false, true] {
        let (a, beside) = (signal(1), signal(1));
        let text = spread(beside, move || {
            if untracked(Test, || get(beside)) == 1 {
                get(a)
            } else {
                1
            }
        });
        graph().edited(7, &[text.get()]);
        if write {
            set(a, 1);
        }
        set(beside, 2);
        assert_eq!(rewritten(), if write { vec![7] } else { vec![] });
        assert!(!graph().has_edits());
    }
}

/// What is read for several props is written for one of the others.
#[test]
fn a_binding_that_goes_beside_shared_reads_leaves_an_edited_input() {
    let (a, beside, ready) = (signal(1), signal(1), signal(0));
    let memo = computed(move || {
        if get(ready) == 0 {
            return 1;
        }
        shared_reads(Test, || {
            get(beside);
            get(a)
        })
    });
    let text = spread(beside, move || get(memo));
    // From here on the memo reads `beside` after what makes the binding
    // again, which therefore runs first.
    set(ready, 1);
    graph().edited(7, &[text.get()]);
    set(beside, 2);
    assert!(rewritten().is_empty());
}

/// The binding is to run for a write, and goes before it does: what made it
/// runs first.
#[test]
fn a_write_counts_for_a_binding_that_goes_before_it_runs() {
    let (a, beside) = (signal(1), signal(1));
    let parity = computed(move || get(a) % 2);
    let direct = spread(beside, move || get(a) % 2);
    graph().edited(7, &[direct.get()]);
    batch(Test, || {
        set(beside, 2);
        set(a, 3);
    });
    assert_eq!(rewritten(), [7]);
    let through = spread(beside, move || get(parity));
    graph().edited(7, &[through.get()]);
    batch(Test, || {
        set(beside, 3);
        set(a, 5);
    });
    assert_eq!(rewritten(), [7]);
}

/// A function that gives several props reads for all of them: which one a
/// write is for cannot be told, and what the user typed stays.
#[test]
fn a_write_of_what_is_read_for_several_props_leaves_an_edited_input() {
    let (a, beside) = (signal(1), signal(1));
    let props = move || {
        shared_reads(Test, move || {
            get(beside);
            get(a)
        })
    };
    let direct = binding(props);
    graph().edited(7, &[direct]);
    assert!(!graph().has_edits(), "there is nothing to watch for");
    // Through a memo, beside a signal of the text's own.
    let (memo, own) = (computed(props), signal(1));
    let text = binding(move || get(memo) + get(own));
    for (id, value) in [(a, 1), (beside, 1), (beside, 2)] {
        graph().edited(7, &[text]);
        set(id, value);
        assert!(rewritten().is_empty(), "wrote {value}");
    }
    set(own, 1);
    assert_eq!(rewritten(), [7]);
    // A function that reads nothing itself tells its props apart.
    let getter = binding(move || {
        shared_reads(Test, || ());
        get(a)
    });
    graph().edited(7, &[getter]);
    set(beside, 1);
    assert!(rewritten().is_empty());
    set(a, 1);
    assert_eq!(rewritten(), [7]);
}

/// A host may hand the edit over while the new binding runs.
#[test]
fn the_first_run_of_a_binding_does_not_answer_an_edit() {
    let a = signal(1);
    let (root, gone) = with_root(Test, || binding(move || get(a)));
    graph().edited(7, &[gone]);
    dispose_owner(Test, root);
    let text = binding(move || {
        let text = get(a);
        let id = graph().owner();
        let generation = graph().generation(id);
        graph().rebound(7, TextBinding { id, generation }, true);
        text - 1
    });
    assert!(rewritten().is_empty());
    set(a, 1);
    assert_eq!(rewritten(), [7]);
    assert!(graph().is_bound(text));
}

/// A component's own signal of a prop its parent bound: what is written is
/// the parent's signal, and the copy stays as it was.
#[test]
fn a_text_read_through_a_copied_signal_follows_what_it_copies() {
    let theirs = signal(1);
    let own = signal(1);
    let copy = render_effect(move || set(own, get(theirs)));
    graph().set_copied_by(own, copy);
    let text = binding(move || get(own));
    graph().edited(7, &[text]);
    set(theirs, 1);
    assert_eq!(rewritten(), [7]);
}

#[test]
fn user_effects_run_after_render_effects() {
    let a = signal(0);
    let order = Rc::new(RefCell::new(Vec::new()));
    let o = order.clone();
    user_effect(move || o.borrow_mut().push(("user", get(a))));
    let o = order.clone();
    render_effect(move || o.borrow_mut().push(("render", get(a))));
    order.borrow_mut().clear();
    set(a, 1);
    assert_eq!(*order.borrow(), [("render", 1), ("user", 1)]);
}

#[test]
fn cleanups_run_before_a_rerun_and_on_dispose() {
    let a = signal(0);
    let log = Rc::new(RefCell::new(Vec::new()));
    let l = log.clone();
    let (root, ()) = with_root(Test, || {
        render_effect(move || {
            let v = get(a);
            let l = l.clone();
            let _ = graph().on_cleanup(Box::new(move || l.borrow_mut().push(v)));
        });
    });
    set(a, 1);
    assert_eq!(*log.borrow(), [0]);
    dispose_owner(Test, root);
    assert_eq!(*log.borrow(), [0, 1]);
    set(a, 2);
    assert_eq!(*log.borrow(), [0, 1], "a disposed effect runs no more");
}

#[test]
fn a_root_disposed_with_another_owner_goes_before_what_that_owner_made() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let on_cleanup = |log: &Rc<RefCell<Vec<&'static str>>>, what: &'static str| {
        let l = log.clone();
        let _ = graph().on_cleanup(Box::new(move || l.borrow_mut().push(what)));
    };
    // The keeper and what it made (a memo the root reads).
    let (keeper, state) = with_root(Test, || {
        on_cleanup(&log, "keeper");
        computed(|| 1)
    });
    let t = signal(0);
    let reads = Rc::new(RefCell::new(Vec::new()));
    let (root, ()) = with_root(Test, || {
        on_cleanup(&log, "root");
        let reads = reads.clone();
        render_effect(move || {
            let disposed = graph().disposed(state);
            reads.borrow_mut().push((get(t), disposed));
        });
    });
    dispose_with(Test, root, keeper);
    // One that went on its own is no longer the keeper's to dispose: its
    // slot, reused, is another node's.
    let (gone, ()) = with_root(Test, || on_cleanup(&log, "gone"));
    dispose_with(Test, gone, keeper);
    dispose_owner(Test, gone);
    let (reused, ()) = with_root(Test, || on_cleanup(&log, "reused"));
    assert_eq!(reused, gone, "the slot is reused");
    log.borrow_mut().clear();

    dispose_owner(Test, keeper);
    assert_eq!(*log.borrow(), ["root", "keeper"], "the root first");
    assert!(graph().disposed(root));
    assert!(!graph().disposed(reused));
    set(t, 1);
    assert_eq!(
        *reads.borrow(),
        [(0, false)],
        "its effect never saw the memo gone"
    );
    dispose_owner(Test, reused);
}

#[test]
fn an_owner_disposes_what_it_made_when_it_runs_again() {
    let show = signal(1);
    let inner = signal(0);
    let inner_runs = Rc::new(Cell::new(0));
    let r = inner_runs.clone();
    render_effect(move || {
        if get(show) != 0 {
            let r = r.clone();
            render_effect(move || {
                get(inner);
                r.set(r.get() + 1);
            });
        }
    });
    set(inner, 1);
    assert_eq!(inner_runs.get(), 2);
    set(show, 0);
    set(inner, 2);
    assert_eq!(inner_runs.get(), 2, "the inner effect went with its run");
}

#[test]
fn stale_owners_run_before_a_child_queued_first() {
    let (outer, middle, inner) = (signal(0), signal(0), signal(0));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let cleaned = Rc::new(Cell::new(0));
    let log = seen.clone();
    let cleanups = cleaned.clone();
    let (root, ()) = with_root(Test, || {
        render_effect(move || {
            log.borrow_mut().push(("outer", get(outer)));
            let log = log.clone();
            let cleanups = cleanups.clone();
            render_effect(move || {
                log.borrow_mut().push(("middle", get(middle)));
                let log = log.clone();
                let cleanups = cleanups.clone();
                render_effect(move || {
                    log.borrow_mut().push(("inner", get(inner)));
                    let cleanups = cleanups.clone();
                    let _ = graph().on_cleanup(Box::new(move || {
                        cleanups.set(cleanups.get() + 1);
                    }));
                });
            });
        });
    });
    seen.borrow_mut().clear();
    // The child is first in the effect queue, but both owners must run
    // before it. Their reruns dispose it and make its replacement once.
    batch(Test, || {
        set(inner, 1);
        set(middle, 1);
        set(outer, 1);
    });
    assert_eq!(*seen.borrow(), [("outer", 1), ("middle", 1), ("inner", 1)]);
    assert_eq!(cleaned.get(), 1);
    check_links();
    dispose_owner(Test, root);
    assert_eq!(cleaned.get(), 2);
    check_links();
}

#[test]
fn untracked_reads_make_no_edge() {
    let a = signal(0);
    let runs = Rc::new(Cell::new(0));
    let r = runs.clone();
    render_effect(move || {
        untracked(Test, || get(a));
        r.set(r.get() + 1);
    });
    set(a, 1);
    assert_eq!(runs.get(), 1);
}

#[test]
fn context_passes_to_what_is_made_under_its_owner() {
    let found = Rc::new(Cell::new(None));
    let f = found.clone();
    with_root(Test, || {
        let _ = graph().provide((7, 42));
        let (_, ()) = with_root(Test, || {
            let mut frame = graph().context();
            while let Some(fr) = frame {
                if fr.data.0 == 7 {
                    f.set(Some(fr.data.1));
                    break;
                }
                frame = fr.parent.clone();
            }
        });
    });
    assert_eq!(found.get(), Some(42));
}

#[test]
fn a_root_keeps_updating_after_its_parent_slot_is_reused() {
    let value = signal(0);
    let (parent, (root, ())) = with_root(Test, || with_root(Test, || ()));
    dispose_owner(Test, parent);

    let seen = Rc::new(Cell::new(0));
    let output = seen.clone();
    let effect = with_owner(Test, root, || render_effect(move || output.set(get(value))));
    assert_eq!(
        effect, parent,
        "the effect must reuse the original parent slot"
    );
    // Looking up the root's parent must stop here, before following a cycle
    // would hang the update below.
    assert_eq!(graph().parent(root), NONE);

    set(value, 42);
    assert_eq!(seen.get(), 42);
    dispose_owner(Test, root);
}

#[test]
fn an_effect_that_keeps_writing_what_it_reads_runs_away() {
    let a = signal(0);
    render_effect(move || {
        let v = get(a);
        set(a, v + 1);
    });
    assert!(graph().data.runaway);
}

#[test]
fn an_effect_left_dirty_by_a_runaway_can_be_scheduled_again() {
    let a = signal(0);
    let runs = Rc::new(Cell::new(0));
    let r = runs.clone();
    let effect = user_effect(move || {
        get(a);
        r.set(r.get() + 1);
    });
    graph().runs = MAX_RUNS;
    set(a, 1);
    assert!(graph().data.runaway);
    assert_ne!(graph().nodes[effect as usize].state, DirtyState::Clean);
    let before = runs.get();
    set(a, 2);
    assert_eq!(
        runs.get(),
        before + 1,
        "a dirty effect left unqueued by the runaway runs when its source changes"
    );
}

#[test]
fn a_memo_left_dirty_by_a_runaway_can_be_scheduled_again() {
    let a = signal(0);
    let doubled = computed(move || get(a) * 2);
    let runs = Rc::new(Cell::new(0));
    let r = runs.clone();
    let effect = user_effect(move || {
        get(doubled);
        r.set(r.get() + 1);
    });
    graph().runs = MAX_RUNS;
    set(a, 1);
    assert!(graph().data.runaway);
    for id in [doubled, effect] {
        assert_ne!(graph().nodes[id as usize].state, DirtyState::Clean);
    }
    let before = runs.get();
    set(a, 2);
    assert_eq!(
        runs.get(),
        before + 1,
        "a dirty memo left unqueued by the runaway tells its readers when its source changes"
    );
}

#[test]
fn a_runaway_keeps_recovered_user_effects_after_render_effects() {
    graph().data.runaway = false;
    graph().runs = 0;
    let x = signal(0);
    let z = signal(0);
    let trigger = signal(0);
    let v = signal(0);
    let w = signal(0);

    let a = computed(move || get(x));
    let a2 = computed(move || get(x));
    let arm_runaway = Rc::new(Cell::new(false));
    let arm = arm_runaway.clone();
    let b = computed(move || {
        let av = get(a);
        let zv = get(z);
        if av != 0 {
            if !arm.get() {
                arm.set(true);
                graph().runs = MAX_RUNS;
            }
            set(z, zv + 1);
        }
        av
    });
    let q = computed(move || get(a2));

    let order = Rc::new(RefCell::new(Vec::new()));
    let nested_runaway = Rc::new(Cell::new(false));
    let hit_runaway = nested_runaway.clone();
    render_effect(move || {
        if get(trigger) == 0 {
            return;
        }
        set(x, 1);
        // `b` arms the runaway count when it runs in its nested memo round;
        // its next write of `z` then trips the protection while this effect
        // is suspended in the read.
        get(b);
        hit_runaway.set(graph().data.runaway);
        get(q);
        set(v, 1);
        set(w, 1);
    });
    let log = order.clone();
    render_effect(move || {
        if get(v) != 0 {
            log.borrow_mut().push("render");
        }
    });
    let log = order.clone();
    user_effect(move || {
        get(trigger);
        if get(w) != 0 {
            log.borrow_mut().push("user");
        }
    });

    set(trigger, 1);
    assert!(graph().data.runaway);
    assert!(
        nested_runaway.get(),
        "the runaway happens inside the effect's nested memo read"
    );
    assert!(
        order.borrow().is_empty(),
        "the aborted round must not resume queued computations: {:?}",
        order.borrow()
    );

    batch(Test, || {
        set(v, 2);
        set(w, 2);
    });
    assert_eq!(*order.borrow(), ["render", "user"]);
}

#[test]
fn a_user_effect_made_after_a_runaway_still_runs() {
    graph().data.runaway = false;
    graph().runs = 0;
    let trigger = signal(0);
    let x = signal(0);
    let a = computed(move || get(x));
    let b = computed(move || get(a));
    let runs = Rc::new(Cell::new(0));
    let r = runs.clone();
    render_effect(move || {
        if get(trigger) == 0 {
            return;
        }
        set(x, 1);
        // Updating `b` for the read queues it again in the nested memo
        // round, whose next run trips the protection.
        graph().runs = MAX_RUNS;
        get(b);
        let r = r.clone();
        user_effect(move || r.set(r.get() + 1));
    });

    set(trigger, 1);
    assert!(graph().data.runaway);
    assert_eq!(
        runs.get(),
        1,
        "a user effect made after the runaway has nothing to be queued again from"
    );
}

#[test]
fn orphaned_recovery_passes_through_a_memo_chain() {
    let a = signal(0);
    let first = computed(move || get(a));
    let second = computed(move || get(first));
    let runs = Rc::new(Cell::new(0));
    let r = runs.clone();
    user_effect(move || {
        get(second);
        r.set(r.get() + 1);
    });

    graph().runs = MAX_RUNS;
    set(a, 1);
    assert!(graph().data.runaway);
    let before = runs.get();
    set(a, 2);
    assert_eq!(
        runs.get(),
        before + 1,
        "recovery propagates through every orphaned memo in the chain"
    );
}

#[test]
fn a_suspended_outer_update_left_dirty_by_a_nested_runaway_can_be_scheduled_again() {
    graph().data.runaway = false;
    graph().runs = 0;
    let trigger = signal(0);
    let x = signal(0);
    let a = computed(move || get(x));
    let b = computed(move || get(a));
    let suspended = computed(move || get(x));
    let runs = Rc::new(Cell::new(0));
    let r = runs.clone();
    user_effect(move || {
        get(suspended);
        r.set(r.get() + 1);
    });
    render_effect(move || {
        if get(trigger) == 0 {
            return;
        }
        set(x, 1);
        // Resolving `b` suspends the outer update queue. When `a` republishes,
        // `b` is queued in the nested round and trips the protection there.
        graph().runs = MAX_RUNS;
        untracked(Test, || {
            get(b);
        });
    });

    set(trigger, 1);
    assert!(graph().data.runaway);
    assert_ne!(graph().nodes[suspended as usize].state, DirtyState::Clean);
    let before = runs.get();
    set(x, 2);
    assert_eq!(
        runs.get(),
        before + 1,
        "an entry suspended in the outer updates queue is still recoverable"
    );
}

#[test]
fn recovery_can_repeat_after_a_second_runaway() {
    let a = signal(0);
    let runs = Rc::new(Cell::new(0));
    let r = runs.clone();
    user_effect(move || {
        get(a);
        r.set(r.get() + 1);
    });

    graph().runs = MAX_RUNS;
    set(a, 1);
    assert!(graph().data.runaway);
    set(a, 2);
    assert_eq!(runs.get(), 2);

    graph().runs = MAX_RUNS;
    set(a, 3);
    set(a, 4);
    assert_eq!(
        runs.get(),
        3,
        "the recovery bit is cleared and can be set again by a later abort"
    );
}

#[test]
fn disposing_an_orphaned_effect_keeps_it_from_running_again() {
    let a = signal(0);
    let runs = Rc::new(Cell::new(0));
    let r = runs.clone();
    let effect = user_effect(move || {
        get(a);
        r.set(r.get() + 1);
    });

    graph().runs = MAX_RUNS;
    set(a, 1);
    assert!(graph().data.runaway);
    dispose(Test, effect);
    let before = runs.get();
    set(a, 2);
    assert_eq!(runs.get(), before);
    check_links();
}

#[test]
fn a_nested_read_updates_a_memo_already_queued_in_the_outer_round() {
    let trigger = signal(0);
    let x = signal(0);
    let a = computed(move || get(x));
    let b = computed(move || get(a) * 2);
    let seen = Rc::new(Cell::new(0));
    let s = seen.clone();
    render_effect(move || {
        if get(trigger) == 0 {
            return;
        }
        set(x, 1);
        s.set(get(b));
    });

    set(trigger, 1);
    assert_eq!(seen.get(), 2);
}

#[test]
fn a_render_effect_updated_as_an_owner_reruns_before_user_effects() {
    let s = signal(0);
    let t = signal(0);
    let order = Rc::new(RefCell::new(Vec::new()));
    let log = order.clone();
    render_effect(move || {
        let tv = get(t);
        // Made before the parent reads `s`, the child is queued ahead of it:
        // running the child updates the parent first, and the new child
        // writes what the parent read while the parent's entry still waits.
        render_effect(move || {
            if get(s) == 1 {
                set(t, 1);
            }
        });
        get(s);
        log.borrow_mut().push(("render", tv));
    });
    let log = order.clone();
    user_effect(move || log.borrow_mut().push(("user", get(s))));
    order.borrow_mut().clear();

    set(s, 1);
    assert_eq!(*order.borrow(), [("render", 0), ("render", 1), ("user", 1)]);
}

#[test]
fn rounds_do_not_add_up_to_a_runaway() {
    let a = signal(0);
    render_effect(move || {
        get(a);
    });
    // Each write is a round of its own: together they run the effect more
    // than `MAX_RUNS` times, none of them runs away.
    for v in 1..=MAX_RUNS as i64 + 10 {
        set(a, v);
    }
    assert!(!graph().data.runaway);
}

#[test]
fn handles_free_signals_and_reuse_slots_with_new_generations() {
    let a = signal(5);
    let generation = graph().generation(a);
    if let Some(held) = graph().drop_handle(a) {
        held.free(Test);
    }
    assert!(!graph().live(a, generation, u32::MAX));
    let b = signal(6);
    assert_eq!(b, a, "the slot is reused");
    assert!(graph().live(b, graph().generation(b), u32::MAX));
    assert_ne!(graph().generation(b), generation);
}

/// A parked memo runs only when it is read, which gives its current value; one
/// that something follows, or that made something of its own, goes on.
#[test]
fn a_parked_memo_runs_when_it_is_read() {
    let a = signal(1);
    let runs = Rc::new(Cell::new(0));
    let ran = runs.clone();
    let m = computed(move || {
        ran.set(ran.get() + 1);
        get(a) * 10
    });
    graph().set_handle(m);
    let (follower, ()) = with_root(Test, || {
        render_effect(move || {
            get(m);
        });
    });
    assert!(!park(Test, m));
    dispose_owner(Test, follower);
    assert!(park(Test, m));
    set(a, 2);
    assert_eq!(runs.get(), 1);
    assert_eq!((get(m), runs.get()), (20, 2));
    // Read, it goes on; parked again, it goes with its handle.
    set(a, 3);
    assert_eq!(runs.get(), 3);
    assert!(!graph().held_by_handle(m));
    batch(Test, || {
        set(a, 4);
        assert!(park(Test, m));
    });
    assert_eq!(runs.get(), 3, "the batch queued it before it was parked");
    graph().drop_handle(m).unwrap().free(Test);

    let owner = computed(move || {
        render_effect(move || {
            get(a);
        });
        get(a)
    });
    assert!(!park(Test, owner));
    // Nothing can read one that no handle names.
    let unnamed = computed(move || get(a));
    assert!(park(Test, unnamed));
    assert!(graph().disposed(unnamed));
    check_links();
}

#[test]
fn a_running_memo_is_not_parked() {
    let a = signal(1);
    let memo = Rc::new(Cell::new(None));
    let parked = Rc::new(Cell::new(false));
    let (this, result) = (memo.clone(), parked.clone());
    let m = computed(move || {
        if let Some(id) = this.get() {
            result.set(park(Test, id));
        }
        get(a) * 10
    });
    graph().set_handle(m);
    memo.set(Some(m));
    set(a, 2);
    assert!(!parked.get());
    assert_eq!(get(m), 20);
    check_links();
    dispose(Test, m);
    graph().drop_handle(m).unwrap().free(Test);
    check_links();
}

/// The graph's links and arena invariants hold: every edge has its back edge,
/// no edge names a freed slot, only computations have sources, `Kind::Free`
/// matches `Lifecycle::Free`, the free list matches freed slots, and
/// `companions` retains no freed or out-of-bounds owner.
fn check_links() {
    check_links_of(graph());
}

fn check_links_of<H: Host>(g: &Graph<H>) {
    let mut expected_free = Vec::new();
    for (id, n) in g.nodes.iter().enumerate() {
        assert_eq!(
            n.kind == Kind::Free,
            n.is_free(),
            "slot {id}: kind {:?} disagrees with lifecycle {:?}",
            n.kind,
            n.lifecycle
        );
        assert_ne!(
            n.lifecycle,
            Lifecycle::Disposing,
            "slot {id} stayed in Disposing"
        );
        if n.is_disposed() {
            assert!(n.sources.is_empty() && n.observers.is_empty() && n.cleanups.is_empty());
            assert!(n.func.is_none() && n.context.is_none());
            assert_eq!(n.state, DirtyState::Clean);
            assert!(!n.orphaned);
            if n.is_free() {
                expected_free.push(id as u32);
                assert!(!n.handle, "free slot {id} kept handle=true");
                continue;
            }
            assert!(n.handle && n.owned.is_empty(), "disposed slot {id}");
        }
        let id = id as u32;
        assert!(
            n.is_computation() || n.sources.is_empty(),
            "{:?} {id} has sources",
            n.kind
        );
        for (i, &(s, slot)) in n.sources.iter().enumerate() {
            assert!(!g.nodes[s as usize].is_free(), "{id} reads freed {s}");
            let back = g.nodes[s as usize].observers.get(slot as usize);
            assert_eq!(back, Some(&(id, i as u32)), "{id} reads {s}");
        }
        for (i, &(o, slot)) in n.observers.iter().enumerate() {
            assert_ne!(
                g.nodes[o as usize].kind,
                Kind::Free,
                "{id} is read by freed {o}"
            );
            let back = g.nodes[o as usize].sources.get(slot as usize);
            assert_eq!(back, Some(&(id, i as u32)), "{id} is read by {o}");
        }
    }
    let mut free = g.free.clone();
    free.sort_unstable();
    free.dedup();
    assert_eq!(free.len(), g.free.len(), "a slot freed twice: {:?}", g.free);
    assert_eq!(free, expected_free, "free list disagrees with Free slots");
    for &owner in g.companions.keys() {
        assert!(
            g.slot(owner).is_some_and(|n| !n.is_free()),
            "companions retains freed/oob owner {owner}"
        );
    }
}

#[test]
fn a_computation_disposed_while_it_runs_is_left_with_no_edges() {
    let show = signal(1);
    let (a, b, c) = (signal(0), signal(0), signal(0));
    // Another reader of `c`, before the effect below in its list.
    render_effect(move || {
        get(c);
    });
    with_root(Test, || {
        computed(move || {
            if get(show) != 0 {
                render_effect(move || {
                    let _ = graph().on_cleanup(Box::new(move || {
                        get(a);
                        get(b);
                        get(c);
                    }));
                    // Closes the branch it runs in: it is disposed, its
                    // cleanup reads while it is still the listener.
                    set(show, 0);
                });
            }
            0
        });
    });
    // Its slot is reused, and the first effect leaves `c`'s readers.
    signal(0);
    set(c, 1);
    check_links();
}

#[test]
fn a_memo_read_while_it_is_disposed_does_not_run_again() {
    let s = signal(0);
    let other = signal(0);
    let runs = Rc::new(Cell::new(0));
    let r = runs.clone();
    with_root(Test, || {
        computed(move || {
            get(s);
            let me = Rc::new(Cell::new(NONE));
            let m = me.clone();
            let r = r.clone();
            let inner = memo(
                Test,
                func(move |_| {
                    r.set(r.get() + 1);
                    get(s);
                    get(other);
                    let m = m.clone();
                    render_effect(move || {
                        let m = m.clone();
                        // Reads the memo that owns it when it goes.
                        let _ = graph().on_cleanup(Box::new(move || {
                            get(m.get());
                        }));
                    });
                    0
                }),
                0,
                Equals::Default,
                false,
            );
            me.set(inner);
            0
        });
    });
    // The outer memo runs first and disposes the stale inner one.
    set(s, 1);
    assert_eq!(runs.get(), 2, "once at first, once made again");
    check_links();
}

#[test]
fn an_owner_disposed_again_by_its_cleanups_is_freed_once() {
    let close = signal(0);
    let root = Rc::new(Cell::new(NONE));
    let r = root.clone();
    render_effect(move || {
        if get(close) != 0 {
            dispose_owner(Test, r.get());
        }
    });
    let (id, ()) = with_root(Test, || {
        render_effect(move || {
            let _ = graph().on_cleanup(Box::new(move || set(close, 1)));
        });
    });
    root.set(id);
    // Outside a round: the cleanup's write runs the effect above at once.
    dispose_owner(Test, id);
    check_links();
}

#[test]
fn a_memo_whose_handle_goes_while_it_is_disposed_is_freed_once() {
    let a = signal(0);
    let me = Rc::new(Cell::new(NONE));
    let m = me.clone();
    let (root, ()) = with_root(Test, || {
        let id = memo(
            Test,
            func(move |_| {
                get(a);
                let m = m.clone();
                // A JS memo's object is finalized when a cleanup frees the
                // last reference to it.
                let _ = graph().on_cleanup(Box::new(move || {
                    if let Some(held) = graph().drop_handle(m.get()) {
                        held.free(Test);
                    }
                }));
                0
            }),
            0,
            Equals::Default,
            true,
        );
        me.set(id);
    });
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn a_computation_disposed_in_a_nested_run_tracks_nothing_after() {
    let items = signal(1);
    let other = signal(0);
    let row = Rc::new(Cell::new(NONE));
    with_root(Test, || {
        // A list's memo: a row (a root) for its item, the last row goes.
        computed(move || {
            let n = get(items);
            dispose_owner(Test, row.get());
            // The row's item and index signals.
            signal(n);
            signal(0);
            let row = row.clone();
            with_root(Test, || {
                row.set(graph().owner());
                if n == 1 {
                    render_effect(move || {
                        // The list runs again in this write and disposes
                        // the row; the effect is the listener again after,
                        // and its slot holds the new row's index signal.
                        set(items, 2);
                        get(other);
                    });
                }
            });
            0
        });
    });
    check_links();
}

#[test]
fn compacting_gives_back_the_slots_of_a_tree_that_is_gone() {
    let kept = signal(1);
    let many: Vec<u32> = (0..5000).map(signal).collect();
    let last = *many.last().unwrap();
    let last_generation = graph().generation(last);
    // One in the middle stays: the slots after it go, those before stay free.
    let middle = many[100];
    for &id in &many {
        if id != middle
            && let Some(held) = graph().drop_handle(id)
        {
            held.free(Test);
        }
    }
    graph().compact();
    assert_eq!(graph().slots(), (2, middle as usize + 1));
    assert_eq!(get(kept), 1);
    assert_eq!(get(middle), 100);
    // A handle of a dropped slot never names the node made in its place.
    assert!(!graph().live(last, last_generation, u32::MAX));
    // Freed slots are reused lowest first.
    let next = signal(7);
    assert!(next < middle);
    if let Some(held) = graph().drop_handle(middle) {
        held.free(Test);
    }
    graph().compact();
    let mut made: Vec<u32> = (0..(last as i64 + 1)).map(signal).collect();
    made.sort_unstable();
    let again = made.iter().copied().find(|&id| id == last).unwrap();
    assert_ne!(graph().generation(again), last_generation);
    assert!(!graph().live(last, last_generation, u32::MAX));
    check_links();
}

/// A root made under an owner that is disposed before it keeps naming the
/// owner's slot; once the slot is reused by a node made under the root, the
/// root's `owner` link closes a loop. A write then must not hang `runTop`.
#[test]
fn a_root_whose_owner_went_does_not_loop_through_its_reused_slot() {
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = done.clone();
    std::thread::spawn(move || {
        let tick = signal(0);
        let mut root = NONE;
        // The owner: a computation the root is made under (not owned by it).
        let owner = render_effect(|| {});
        with_owner(Test, owner, || {
            root = with_root(Test, || ()).0;
        });
        // The owner goes; the root does not.
        dispose(Test, owner);
        // A computation made under the root takes the owner's freed slot.
        let effect = with_owner(Test, root, || {
            render_effect(move || {
                get(tick);
            })
        });
        assert_eq!(effect, owner, "the freed slot is reused");
        assert_eq!(
            graph().parent(effect),
            root,
            "the slot's new node is under the root"
        );
        set(tick, 1);
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    for _ in 0..50 {
        if done.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("runTop looped through the root's stale owner");
}

/// A root whose owner sat in the last slot: `compact` pops the slot, and a
/// write that reruns a computation under the root must not index past the
/// end while walking owners (#6012).
#[test]
fn a_root_whose_owner_was_compacted_away_still_runs() {
    let tick = signal(0);
    // Two low free slots, for the root and the computation under it.
    let low = [signal(0), signal(0)];
    // The owner takes the last slot.
    let owner = render_effect(|| {});
    for id in low {
        if let Some(held) = graph().drop_handle(id) {
            held.free(Test);
        }
    }
    let mut root = NONE;
    with_owner(Test, owner, || {
        root = with_root(Test, || ()).0;
    });
    let runs = Rc::new(std::cell::Cell::new(0));
    let counted = runs.clone();
    with_owner(Test, root, || {
        render_effect(move || {
            get(tick);
            counted.set(counted.get() + 1);
        })
    });
    assert!(root < owner);
    dispose(Test, owner);
    graph().compact();
    assert!(
        graph().slots().1 <= owner as usize,
        "the owner's slot is gone"
    );
    set(tick, 1);
    assert_eq!(runs.get(), 2);
    assert_eq!(graph().parent(root), NONE);
    // Reusing the compacted owner's slot with a newer generation must not
    // resurrect the parent link during `run_top`.
    let (reused, ()) = with_root(Test, || ());
    assert_eq!(reused, owner);
    assert_eq!(graph().parent(root), NONE);
    set(tick, 2);
    assert_eq!(runs.get(), 3);
    dispose_owner(Test, reused);
    dispose_owner(Test, root);
    if let Some(held) = graph().drop_handle(tick) {
        held.free(Test);
    }
    check_links();
}

/// A memo whose function fails, as an effect's: what reads it hears of the
/// next change of what it read, and keeps the last value meanwhile.
#[test]
fn a_memo_that_failed_once_still_tells_its_readers_of_changes() {
    let a = signal(0);
    let m = memo(
        Test,
        Rc::new(move |_| {
            let v = get(a);
            (v != 1).then_some(v * 10)
        }),
        0,
        Equals::Default,
        false,
    );
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    render_effect(move || log.borrow_mut().push(get(m)));
    set(a, 1);
    assert_eq!(get(m), 0, "a failed run keeps the last value");
    set(a, 2);
    set(a, 3);
    assert_eq!(*seen.borrow(), vec![0, 20, 30]);
}

/// The same through a memo that reads the failed one.
#[test]
fn a_memo_that_failed_once_still_updates_the_memos_that_read_it() {
    let a = signal(0);
    let m = memo(
        Test,
        Rc::new(move |_| {
            let v = get(a);
            (v != 1).then_some(v)
        }),
        0,
        Equals::Default,
        false,
    );
    let n = computed(move || get(m) + 100);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    user_effect(move || log.borrow_mut().push(get(n)));
    set(a, 1);
    set(a, 2);
    assert_eq!(*seen.borrow(), vec![100, 102]);
}

/// Signal updates with one or many bindings, with setup and disposal
/// outside the samples. Run both revisions with the same test:
/// `cargo test --release -p nsh-core --lib bench_reactive_updates -- --ignored --nocapture`.
#[test]
#[ignore]
fn bench_reactive_updates() {
    use std::{hint::black_box, time::Instant};

    for observers in [1, 32, 1024] {
        let calls = Rc::new(Cell::new(0usize));
        let last = Rc::new(Cell::new(0));
        let (root, source) = with_root(Test, || {
            let source = graph().owned_signal(0, Equals::Default);
            for _ in 0..observers {
                let calls = calls.clone();
                let last = last.clone();
                render_effect(move || {
                    last.set(black_box(get(source)));
                    calls.set(calls.get() + 1);
                });
            }
            source
        });
        let mut value = 0i64;
        for _ in 0..256 {
            value += 1;
            set(source, value);
        }
        let writes = (500_000 / observers).max(1000);
        let mut samples = [0u128; 7];
        for sample in &mut samples {
            let start = Instant::now();
            for _ in 0..writes {
                value += 1;
                set(source, black_box(value));
            }
            *sample = start.elapsed().as_nanos() / writes as u128;
        }
        assert_eq!(last.get(), value);
        assert_eq!(calls.get(), observers * (value as usize + 1));
        assert!(!graph().data.runaway);
        samples.sort_unstable();
        eprintln!(
            "reactive {observers} observers: min / median {} / {} ns per write ({} ns per observer)",
            samples[0],
            samples[3],
            samples[3] / observers as u128,
        );
        dispose_owner(Test, root);
        check_links();
    }
}

fn reset_test_graph() {
    graph().free_all(Test);
    *graph() = Graph::new(TestData::default());
}

#[test]
fn compacted_and_sentinel_ids_are_bounds_safe() {
    reset_test_graph();
    let anchor = signal(7);
    let (parent, tail) = with_root(Test, || with_root(Test, || ()).0);
    dispose_owner(Test, tail);
    // Freed slots report no parent both before and after `compact()`.
    assert_eq!(graph().parent(tail), NONE);
    graph().compact();
    assert!((tail as usize) >= graph().nodes.len());

    let len = graph().nodes.len() as u32;
    for id in [tail, len, len + 100, DISPOSED, UNOWNED, NONE] {
        assert!(!graph().is_live_owner(id));
        assert!(!graph().live(id, 1, u32::MAX));
        assert_eq!(graph().generation(id), 0);
        assert_eq!(graph().parent(id), NONE);
        assert_eq!(graph().kind(id), Kind::Free);
        assert!(graph().disposed(id));
        assert!(!graph().outdated(id));
        assert!(!graph().needs_update(id));
        assert_eq!(graph().observed_generation(id), None);
        assert!(graph().context_of(id).is_none());
        assert!(graph().custom_equals(id).is_none());
        assert!(!graph().held_by_handle(id));
        graph().set_handle(id);
        assert!(matches!(
            graph().set_equals(id, Equals::Never),
            Equals::Never
        ));
        assert!(graph().drop_handle(id).is_none());
        assert!(graph().remove_cleanup(id, |_| true).is_none());
        assert_eq!(graph().replace_value(id, 123), 123);
        update_computation(Test, id);
        assert_eq!(read(Test, id), 0);
        write(Test, id, 456);
        dispose(Test, id);
    }
    assert_eq!(get(anchor), 7);
    dispose_owner(Test, parent);
    if let Some(held) = graph().drop_handle(anchor) {
        held.free(Test);
    }
    check_links();
}

#[test]
fn double_dispose_and_companion_cleanup_after_compact() {
    reset_test_graph();

    // `add_companion` growth retain and `clean_node` disposal across compacted companions.
    let (keeper, ()) = with_root(Test, || ());
    for _ in 0..16 {
        let (c, ()) = with_root(Test, || ());
        dispose_with(Test, c, keeper);
        dispose_owner(Test, c);
        graph().compact();
    }
    dispose_owner(Test, keeper);

    // Double dispose after `compact()`.
    let (d, ()) = with_root(Test, || ());
    dispose_owner(Test, d);
    graph().compact();
    dispose_owner(Test, d);
    dispose(Test, d);

    // `kept()` in `leave_listener` and `leave_owner` after `compact()`.
    let (saved_owner, ()) = with_root(Test, || ());
    let outer_o = graph().enter_owner(saved_owner);
    let inner_o = graph().enter_owner(NONE);
    let saved_l = graph().enter_listener(saved_owner);
    untracked(Test, || {
        dispose_owner(Test, saved_owner);
        graph().compact();
        assert!((saved_owner as usize) >= graph().nodes.len());
    });
    assert_eq!(graph().listener(), NONE);
    graph().leave_listener(saved_l);
    graph().leave_owner(inner_o);
    assert_eq!(graph().owner(), DISPOSED);
    graph().leave_owner(outer_o);
    assert_eq!(graph().listener(), NONE);
    assert_eq!(graph().owner(), NONE);
    check_links();
}

#[test]
fn signal_disposed_while_cleanup_drops_handle_is_freed_once() {
    reset_test_graph();
    let s = signal(10);
    let observed_held = Rc::new(Cell::new(true));
    let oh = observed_held.clone();
    with_owner(Test, s, || {
        assert!(
            graph()
                .on_cleanup(Box::new(move || {
                    oh.set(graph().held_by_handle(s));
                    if let Some(held) = graph().drop_handle(s) {
                        held.free(Test);
                    }
                }))
                .is_ok()
        );
    });
    let (companion, ()) = with_root(Test, || ());
    dispose_with(Test, companion, s);
    assert_eq!(graph().slots().0, 2);

    dispose_owner(Test, s);
    assert!(!observed_held.get());
    assert!(graph().disposed(companion));
    assert_eq!(graph().slots().0, 0);
    check_links();
}

#[test]
fn release_clears_stale_companions_key_before_slot_reuse() {
    reset_test_graph();
    let sig = signal(1);
    let (root, ()) = with_root(Test, || ());
    dispose_with(Test, root, sig);
    graph().drop_handle(sig).expect("signal freed").free(Test);
    assert!(!graph().disposed(root));

    let (reused, ()) = with_root(Test, || ());
    assert_eq!(reused, sig);
    dispose_owner(Test, reused);
    assert!(!graph().disposed(root));
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn disposing_owner_skips_reused_slot_of_independently_disposed_child() {
    reset_test_graph();

    // 1. `clean_node` disposal: child disposes itself, slot is compacted and
    // reused by an unrelated root; disposing the original parent must not touch it.
    let (parent, child) = with_root(Test, || {
        let child_id = Rc::new(Cell::new(NONE));
        let cid = child_id.clone();
        let e = effect(
            Test,
            Kind::UserEffect,
            func(move |_| {
                dispose_owner(Test, cid.get());
                0
            }),
            0,
        );
        child_id.set(e);
        e
    });
    assert!(graph().disposed(child));
    graph().compact();
    let (unrelated, ()) = with_root(Test, || ());
    assert_eq!(unrelated, child);
    dispose_owner(Test, parent);
    assert!(!graph().disposed(unrelated));
    dispose_owner(Test, unrelated);

    // 2. Failed-memo rollback: a child made before the memo fails is disposed
    // and its slot reused before the memo returns `None`; rollback must skip it.
    let unrelated = Rc::new(Cell::new(NONE));
    let u = unrelated.clone();
    let (owner, _m) = with_root(Test, || {
        memo(
            Test,
            Rc::new(move |_| {
                let s = graph().owned_signal(1, Equals::Default);
                dispose_owner(Test, s);
                let (other, ()) = with_root(Test, || ());
                assert_eq!(other, s);
                u.set(other);
                None
            }),
            0,
            Equals::Default,
            false,
        )
    });
    assert!(!graph().disposed(unrelated.get()));
    dispose_owner(Test, owner);
    assert!(!graph().disposed(unrelated.get()));
    dispose_owner(Test, unrelated.get());
    check_links();
}

#[test]
fn dead_owner_before_alloc_never_self_owns_or_leaks() {
    reset_test_graph();

    let assert_dead_owner = |dead: u32, expect_reuse: bool| {
        let was_oob = (dead as usize) >= graph().nodes.len();

        // Even when a caller bypasses `enter_owner` via `set_owner`, each
        // constructor snapshots live owner metadata before `alloc()`.
        let prev = graph().set_owner(dead);
        let s = graph().owned_signal(1, Equals::Default);
        if expect_reuse {
            assert_eq!(s, dead);
        }
        assert_eq!(graph().parent(s), NONE);
        assert!(graph().nodes[s as usize].owned.is_empty());
        dispose_owner(Test, s);

        let m = computed(|| 2);
        if expect_reuse {
            assert_eq!(m, dead);
        }
        assert_eq!(graph().parent(m), NONE);
        assert!(graph().nodes[m as usize].owned.is_empty());
        dispose_owner(Test, m);

        let r = graph().root();
        if expect_reuse {
            assert_eq!(r, dead);
        }
        assert_eq!(graph().parent(r), NONE);
        dispose_owner(Test, r);

        assert!(graph().provide((1, 10)).is_err());
        assert!(graph().on_cleanup(Box::new(|| {})).is_err());
        graph().set_owner(prev);

        if was_oob {
            graph().compact();
            assert!((dead as usize) >= graph().nodes.len());
        }

        // `with_owner` normalizes a dead node id to `NONE` on entry, so even
        // if an allocation inside the scope reuses `dead`, subsequent
        // allocations are not adopted by that unrelated node.
        with_owner(Test, dead, || {
            let independent = graph().root();
            if expect_reuse {
                assert_eq!(independent, dead);
            }
            let child = computed(|| 42);
            assert_eq!(graph().parent(independent), NONE);
            assert_eq!(graph().parent(child), NONE);
            dispose_owner(Test, independent);
            assert_eq!(get(child), 42);
            dispose_owner(Test, child);
        });
    };

    // 1. Free-list top ABA (alloc pops `dead`, must never self-own).
    let (dead_free, ()) = with_root(Test, || ());
    dispose_owner(Test, dead_free);
    assert_dead_owner(dead_free, true);

    // 2. `Lifecycle::Disposed` handle-bearing memo (must not accumulate children).
    let (memo_owner, disposed_memo) =
        with_root(Test, || memo(Test, func(|_| 7), 0, Equals::Default, true));
    dispose_owner(Test, memo_owner);
    assert_dead_owner(disposed_memo, false);
    assert!(graph().nodes[disposed_memo as usize].owned.is_empty());
    graph().drop_handle(disposed_memo).unwrap().free(Test);

    // 3. Compacted tail owner (OOB before alloc).
    graph().compact();
    let anchor = signal(0);
    let (tail, ()) = with_root(Test, || ());
    dispose_owner(Test, tail);
    graph().compact();
    assert!((tail as usize) >= graph().nodes.len());
    assert_dead_owner(tail, false);

    // 4. `root()` sentinel mapping.
    let prev = graph().set_owner(UNOWNED);
    for (owner, expected) in [(UNOWNED, UNOWNED), (NONE, NONE), (DISPOSED, NONE)] {
        graph().set_owner(owner);
        let r = graph().root();
        assert_eq!(graph().parent(r), expected);
        dispose_owner(Test, r);
    }
    graph().set_owner(prev);
    graph().drop_handle(anchor).unwrap().free(Test);
    check_links();
}

/// Resource-tracking host with re-entrant `free`, `free_func`, `Context::drop`,
/// and `custom_changed` hooks.
mod reentrant_host {
    use std::{
        cell::{RefCell, UnsafeCell},
        rc::Rc,
    };

    use rustc_hash::FxHashMap;

    use super::super::*;

    #[derive(Clone, Copy)]
    pub(super) struct RHost;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum ResKind {
        Value,
        Func,
        Equals,
        Context,
    }

    #[derive(Default)]
    struct RState {
        next_id: u64,
        live: FxHashMap<u64, ResKind>,
        double_frees: usize,
        tearing_down: bool,
        on_free_value: FxHashMap<u64, Box<dyn FnOnce()>>,
        on_free_func: FxHashMap<u64, Box<dyn FnOnce()>>,
    }

    pub(super) struct TrackedContext {
        id: u64,
        on_drop: Option<Box<dyn FnOnce()>>,
    }

    impl Drop for TrackedContext {
        fn drop(&mut self) {
            let fire = RSTATE
                .try_with(|s| {
                    let mut s = s.borrow_mut();
                    if s.live.remove(&self.id) != Some(ResKind::Context) {
                        s.double_frees += 1;
                    }
                    !s.tearing_down
                })
                .unwrap_or(false);
            if fire && let Some(f) = self.on_drop.take() {
                f();
            }
        }
    }

    pub(super) struct RFunc {
        id: u64,
        tag: u64,
        f: Rc<dyn Fn(i64) -> Option<i64>>,
    }

    pub(super) struct REquals {
        id: u64,
        f: Rc<dyn Fn(i64, i64) -> bool>,
    }

    thread_local! {
        static RGRAPH: UnsafeCell<Graph<RHost>> = UnsafeCell::new(Graph::new(()));
        static RSTATE: RefCell<RState> = RefCell::new(RState::default());
    }

    fn alloc_res(kind: ResKind) -> u64 {
        RSTATE.with(|s| {
            let mut s = s.borrow_mut();
            s.next_id += 1;
            let id = s.next_id;
            s.live.insert(id, kind);
            id
        })
    }

    fn free_res(id: u64, expected: ResKind) {
        RSTATE.with(|s| {
            let mut s = s.borrow_mut();
            if s.live.remove(&id) != Some(expected) {
                s.double_frees += 1;
            }
        });
    }

    pub(super) fn rgraph() -> &'static mut Graph<RHost> {
        // SAFETY: tests hold only short, non-overlapping borrows.
        unsafe { RHost.graph() }
    }

    pub(super) fn reset() {
        RSTATE.with(|s| s.borrow_mut().tearing_down = true);
        rgraph().free_all(RHost);
        *rgraph() = Graph::new(());
        drop(RSTATE.with(|s| std::mem::take(&mut *s.borrow_mut())));
    }

    pub(super) fn next_alloc_id() -> u64 {
        RSTATE.with(|s| s.borrow().next_id + 1)
    }

    pub(super) fn on_free_value(id: u64, f: impl FnOnce() + 'static) {
        drop(RSTATE.with(|s| s.borrow_mut().on_free_value.insert(id, Box::new(f))));
    }

    pub(super) fn on_free_func(tag: u64, f: impl FnOnce() + 'static) {
        drop(RSTATE.with(|s| s.borrow_mut().on_free_func.insert(tag, Box::new(f))));
    }

    pub(super) fn alloc_val(v: i64) -> (u64, i64) {
        (alloc_res(ResKind::Value), v)
    }

    pub(super) fn alloc_func(tag: u64, f: impl Fn(i64) -> Option<i64> + 'static) -> RFunc {
        RFunc {
            id: alloc_res(ResKind::Func),
            tag,
            f: Rc::new(f),
        }
    }

    pub(super) fn alloc_equals(f: impl Fn(i64, i64) -> bool + 'static) -> REquals {
        REquals {
            id: alloc_res(ResKind::Equals),
            f: Rc::new(f),
        }
    }

    pub(super) fn alloc_context(on_drop: Box<dyn FnOnce()>) -> TrackedContext {
        TrackedContext {
            id: alloc_res(ResKind::Context),
            on_drop: Some(on_drop),
        }
    }

    pub(super) fn assert_clean_teardown() {
        RSTATE.with(|s| s.borrow_mut().tearing_down = true);
        rgraph().free_all(RHost);
        RSTATE.with(|s| {
            let s = s.borrow();
            assert_eq!(s.double_frees, 0, "double free detected");
            assert!(s.live.is_empty(), "leaked resources: {:?}", s.live);
        });
    }

    // SAFETY: one graph per thread; borrows end before callbacks.
    unsafe impl Host for RHost {
        type Value = (u64, i64);
        type Func = RFunc;
        type Equals = REquals;
        type Cleanup = ();
        type Context = TrackedContext;
        type Data = ();

        unsafe fn graph<'a>(self) -> &'a mut Graph<Self> {
            // SAFETY: the thread's graph lives as long as the thread.
            RGRAPH.with(|g| unsafe { &mut *g.get() })
        }
        fn empty() -> Self::Value {
            (0, 0)
        }
        fn dup(self, v: &Self::Value) -> Self::Value {
            if v.0 == 0 { (0, v.1) } else { alloc_val(v.1) }
        }
        fn free(self, v: Self::Value) {
            if v.0 == 0 {
                return;
            }
            let hook = RSTATE.with(|s| {
                let mut s = s.borrow_mut();
                if s.live.remove(&v.0) != Some(ResKind::Value) {
                    s.double_frees += 1;
                }
                (!s.tearing_down)
                    .then(|| s.on_free_value.remove(&v.0))
                    .flatten()
            });
            if let Some(hook) = hook {
                hook();
            }
        }
        fn dup_func(self, f: &Self::Func) -> Self::Func {
            RFunc {
                id: alloc_res(ResKind::Func),
                tag: f.tag,
                f: f.f.clone(),
            }
        }
        fn free_func(self, f: Self::Func) {
            let hook = RSTATE.with(|s| {
                let mut s = s.borrow_mut();
                if s.live.remove(&f.id) != Some(ResKind::Func) {
                    s.double_frees += 1;
                }
                (!s.tearing_down)
                    .then(|| s.on_free_func.remove(&f.tag))
                    .flatten()
            });
            if let Some(hook) = hook {
                hook();
            }
        }
        fn dup_equals(self, e: &Self::Equals) -> Self::Equals {
            REquals {
                id: alloc_res(ResKind::Equals),
                f: e.f.clone(),
            }
        }
        fn free_equals(self, e: Self::Equals) {
            free_res(e.id, ResKind::Equals);
        }
        fn call(self, f: &Self::Func, prev: Self::Value) -> Option<Self::Value> {
            let prev_v = prev.1;
            self.free(prev);
            (f.f)(prev_v).map(alloc_val)
        }
        fn same(self, a: &Self::Value, b: &Self::Value) -> bool {
            a.1 == b.1
        }
        fn truthy(self, v: &Self::Value) -> bool {
            v.1 != 0
        }
        fn custom_changed(self, e: &Self::Equals, prev: Self::Value, next: &Self::Value) -> bool {
            let prev_v = prev.1;
            self.free(prev);
            (e.f)(prev_v, next.1)
        }
        fn run_cleanup(self, (): Self::Cleanup) {}
        fn free_cleanup(self, (): Self::Cleanup) {}
        fn runaway(self) {}
    }
}

#[test]
fn read_tracks_and_dups_before_reentrant_host_free_compacts_or_reallocates() {
    use reentrant_host::*;

    let setup = || {
        reset();
        let s = rgraph().signal(alloc_val(1), Equals::Default);
        let (owner, m) = with_root(RHost, || {
            let f = alloc_func(0, move |_| {
                let v = read(RHost, s);
                let out = v.1 * 100;
                RHost.free(v);
                Some(out)
            });
            memo(RHost, f, alloc_val(0), Equals::Default, false)
        });
        (s, owner, m)
    };

    // 1. Inside a batch: `Host::free(last)` disposes `owner` and reallocates `m`'s slot.
    let (s, owner, m) = setup();
    let fired = Rc::new(Cell::new(false));
    let replacement = Rc::new(Cell::new(NONE));
    batch(RHost, || {
        write(RHost, s, alloc_val(2));
        let (f, rep) = (fired.clone(), replacement.clone());
        on_free_value(next_alloc_id(), move || {
            f.set(true);
            dispose_owner(RHost, owner);
            let _ = rgraph().signal(alloc_val(888), Equals::Default);
            let new_sig = rgraph().signal(alloc_val(999), Equals::Default);
            assert_eq!(new_sig, m);
            rep.set(new_sig);
        });
        let got = read(RHost, m);
        assert_eq!(got.1, 200);
        RHost.free(got);
    });
    assert!(fired.get());
    let v = read(RHost, replacement.get());
    assert_eq!(v.1, 999);
    RHost.free(v);
    assert_clean_teardown();

    // 2. Outside any round: `Host::free(last)` disposes `owner` and `compact()` pops `m`.
    let (_s, owner, m) = setup();
    rgraph().nodes[m as usize].state = DirtyState::Stale;
    let fired = Rc::new(Cell::new(false));
    let f = fired.clone();
    on_free_value(next_alloc_id(), move || {
        f.set(true);
        dispose_owner(RHost, owner);
        rgraph().compact();
        assert!((m as usize) >= rgraph().nodes.len());
    });
    let got = read(RHost, m);
    assert!(fired.get());
    assert_eq!(got.1, 100);
    RHost.free(got);
    assert_clean_teardown();
}

#[test]
fn dispose_transitions_to_disposed_before_free_func_and_context_drop_call_drop_handle() {
    use reentrant_host::*;

    for trigger_in_func in [true, false] {
        reset();
        let dropped = Rc::new(Cell::new(false));
        let memo_id = Rc::new(Cell::new(NONE));
        let (owner, m) = with_root(RHost, || {
            let m = memo(
                RHost,
                alloc_func(77, |_| Some(42)),
                alloc_val(0),
                Equals::Default,
                true,
            );
            memo_id.set(m);
            let (flag, m_ctx) = (dropped.clone(), memo_id.clone());
            with_owner(RHost, m, || {
                let ctx = alloc_context(Box::new(move || {
                    if !trigger_in_func {
                        let id = m_ctx.get();
                        assert!(rgraph().held_by_handle(id));
                        if let Some(held) = rgraph().drop_handle(id) {
                            held.free(RHost);
                            flag.set(true);
                        }
                    }
                }));
                drop(rgraph().provide(ctx).ok().expect("live memo owner"));
            });
            m
        });
        if trigger_in_func {
            let flag = dropped.clone();
            on_free_func(77, move || {
                assert!(rgraph().held_by_handle(m));
                if let Some(held) = rgraph().drop_handle(m) {
                    held.free(RHost);
                    flag.set(true);
                }
            });
        }
        dispose_owner(RHost, owner);
        assert!(dropped.get());
        assert_eq!(rgraph().kind(m), Kind::Free);
        assert_clean_teardown();
    }
}

#[test]
fn custom_equals_disposing_and_compacting_or_reallocating_never_writes_or_leaks() {
    use reentrant_host::*;

    for (reallocate, return_changed) in [(false, true), (false, false), (true, true), (true, false)]
    {
        reset();
        let target = Rc::new(Cell::new(NONE));
        let replacement = Rc::new(Cell::new(NONE));
        let (t, rep) = (target.clone(), replacement.clone());
        let eq = alloc_equals(move |_, _| {
            let id = t.get();
            if let Some(held) = rgraph().drop_handle(id) {
                held.free(RHost);
            }
            if reallocate {
                let fresh = rgraph().signal(alloc_val(777), Equals::Default);
                assert_eq!(fresh, id);
                rep.set(fresh);
            } else {
                rgraph().compact();
                assert!((id as usize) >= rgraph().nodes.len());
            }
            return_changed
        });
        let sig = rgraph().signal(alloc_val(1), Equals::Custom(eq));
        target.set(sig);
        write(RHost, sig, alloc_val(2));
        if reallocate {
            let v = read(RHost, replacement.get());
            assert_eq!(v.1, 777);
            RHost.free(v);
        }
        assert_clean_teardown();
    }
}

#[test]
fn generation_wraparound_never_yields_zero() {
    reset_test_graph();

    // `alloc` reuse wraparound skips 0.
    let s = signal(1);
    graph().nodes[s as usize].generation = u32::MAX;
    graph().drop_handle(s).unwrap().free(Test);
    let reused = signal(2);
    assert_eq!(reused, s);
    assert_eq!(graph().generation(reused), 1);

    // `compact` tail-pop wraparound skips 0 (both when floor == 1 and floor == u32::MAX).
    for floor in [1, u32::MAX] {
        graph().floor = floor;
        let tail = signal(3);
        graph().nodes[tail as usize].generation = u32::MAX;
        graph().drop_handle(tail).unwrap().free(Test);
        graph().compact();
        assert_ne!(graph().floor, 0);
        let fresh = signal(4);
        assert_ne!(graph().generation(fresh), 0);
        graph().drop_handle(fresh).unwrap().free(Test);
    }
    graph().drop_handle(reused).unwrap().free(Test);
    check_links();
}
