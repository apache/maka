//! Signals for Rust components: the reactive graph of
//! [`crate::reactive`] with Rust values and closures, as TSX has it
//! (`signal`, `computed`, `effect`, `batch`, `untracked`, `cleanup`, context).
//!
//! Handles ([`Signal`], [`Memo`], [`ReadSignal`]) are `Copy` indices into
//! the graph, so closures and async blocks capture them as they are. What is
//! made under an owner (a component, an effect, a branch of `when`, a row of
//! `each`) is disposed with it; a handle of a disposed node reads as gone
//! ([`Signal::try_get`]) and panics when read as live. The UI's other
//! handles (animated values, element refs) are kept the same way
//! (`Kept`), but find their value gone rather than panic.
//!
//! The graph is the engine's: the core enters it ([`Runtime::enter`]) while
//! Rust code of the components runs on the engine thread, and the functions
//! here act on the graph entered.

use std::{
    any::{Any, TypeId},
    cell::{Cell, RefCell, UnsafeCell},
    fmt,
    marker::PhantomData,
    mem::ManuallyDrop,
    panic::AssertUnwindSafe,
    rc::Rc,
};

use crate::reactive::{self as r, DISPOSED, Equals, Kind, NONE, UNOWNED};

/// A value in the graph (`None`: none yet, an effect's).
type Value = Option<Rc<dyn Any>>;
type Func = Rc<dyn Compute>;
type Compare = fn(&dyn Any, &dyn Any) -> bool;

/// A computation of the graph. One method rather than `dyn Fn`, whose
/// vtables, one per closure, also hold `FnMut` / `FnOnce` shims.
pub(crate) trait Compute {
    fn run(&self, prev: Value) -> Value;
}

impl<F: Fn(Value) -> Value> Compute for F {
    fn run(&self, prev: Value) -> Value {
        self(prev)
    }
}

/// The graph's host for Rust: values are `Rc<dyn Any>`, computations
/// closures.
#[derive(Clone, Copy)]
pub(crate) struct Rust;

/// What the Rust host keeps in the graph.
#[derive(Default)]
pub(crate) struct RustData {
    /// Panics of computations, with the owner they ran under, for the core
    /// to report ([`Runtime::take_failures`]).
    failures: Vec<(u32, String)>,
    runaway: bool,
    /// Events components that run once emitted, for the core.
    emits: Vec<super::once::Emitted>,
    /// The hosts of JS's components whose views went, for the core
    /// ([`Runtime::take_ended`]).
    ended: Vec<crate::NodeId>,
    /// The hosts of JS's components that lost what they were placed in, for
    /// the core ([`Runtime::take_displaced`]).
    displaced: Vec<crate::NodeId>,
    /// Hosts with at least one event handler registered (the core keeps
    /// this in step with its handler lists; see
    /// [`super::Scope::has_listeners`]).
    listened: rustc_hash::FxHashSet<crate::NodeId>,
    /// What components read of the core (the free functions of [`super`]).
    pub(crate) ambient: super::Ambient,
    /// The APIs views registered, by host ([`super::Scope::methods`]).
    apis: rustc_hash::FxHashMap<crate::NodeId, ApiEntry>,
    /// The error boundaries ([`super::catch_error`]): what fails under the
    /// owner sets its signal.
    boundaries: rustc_hash::FxHashMap<Owner, Signal<Option<super::ComponentError>>>,
}

/// The binding that owns a boundary, inherited by its content.
#[derive(Clone, Copy)]
pub(super) struct BoundaryScope(Owner);

/// Makes the current binding catch its own failures and those of its content.
pub(super) fn register_boundary(failed: Signal<Option<super::ComponentError>>) -> BoundaryScope {
    let owner = Owner::current();
    with_data(|d| d.boundaries.insert(owner, failed));
    cleanup(move || {
        with_data(|d| d.boundaries.remove(&owner));
    });
    BoundaryScope(owner)
}

/// The nearest error boundary at or above `owner`.
pub(crate) fn boundary_of(owner: Owner) -> Option<Signal<Option<super::ComponentError>>> {
    let handle = owner.0.filter(|_| owner.is_live())?;
    let graph = graph();
    let boundaries = &graph.data.boundaries;
    if let Some(&failed) = boundaries.get(&owner) {
        return Some(failed);
    }
    // Placed children can outlive one run of the boundary's content.
    // Their context still names the binding that catches their failures.
    let mut frame = graph.context_of(handle.id);
    while let Some(context) = frame {
        if let Some(scope) = context.data.1.downcast_ref::<BoundaryScope>()
            && let Some(&failed) = boundaries.get(&scope.0)
        {
            return Some(failed);
        }
        frame = context.parent.clone();
    }
    None
}

/// A registered [`super::Api`], its type erased (a method's call, made
/// in the JS call, downcasts it).
#[derive(Clone)]
struct ApiEntry {
    api: Rc<dyn Any>,
}

/// Registers `api` as the ref of the component on `host` for as long as the
/// current owner lives.
pub(crate) fn register_api<A: super::Api>(host: crate::NodeId, api: A) {
    let entry = ApiEntry { api: Rc::new(api) };
    with_data(|d| d.apis.insert(host, entry));
    cleanup(move || {
        with_data(|d| d.apis.remove(&host));
    });
}

/// Tells the core once the current owner, the view of the component JS made
/// on `host`, goes ([`Runtime::take_ended`]).
pub(super) fn report_end(host: crate::NodeId) {
    cleanup(move || with_data(|d| d.ended.push(host)));
}

/// Tells the core once `place`, where the component JS made on `host` is
/// placed, goes ([`Runtime::take_displaced`]), or its `view` does, when
/// there is nothing left to tell.
pub(super) fn report_displaced(host: crate::NodeId, view: Owner, place: Owner) {
    if !place.is_live() {
        return;
    }
    let (watch, ()) = super::create_root(|| {
        cleanup(move || with_data(|d| d.displaced.push(host)));
    });
    watch.dispose_with(place);
    watch.dispose_with(view);
}

/// The API of type `A` the component on `host` registered.
pub(crate) fn api_of<A: super::Api>(host: crate::NodeId) -> Option<Rc<A>> {
    // What the running handler wrote reaches the component first.
    crate::reactive::flush(Rust);
    let entry = with_data(|d| d.apis.get(&host).cloned())?;
    entry.api.downcast::<A>().ok()
}

/// Calls `call` (a method its arguments were decoded for) with the API of
/// the component on `host`; `None` without one, or with one of another
/// type.
pub(crate) fn call_api(host: crate::NodeId, call: super::MethodCall) -> Option<super::JsResult> {
    // What the running handler wrote reaches the component first.
    crate::reactive::flush(Rust);
    // Out of the data first: the method writes signals.
    let entry = with_data(|d| d.apis.get(&host).cloned())?;
    call(&*entry.api)
}

/// Runs `f` on the entered runtime's data.
pub(crate) fn with_data<R>(f: impl FnOnce(&mut RustData) -> R) -> R {
    f(&mut graph().data)
}

/// [`with_data`] where a graph is entered (the engine's thread, while it
/// runs Rust code), else `None`.
pub(crate) fn try_with_data<R>(f: impl FnOnce(&mut RustData) -> R) -> Option<R> {
    let graph = CURRENT.with(Cell::get);
    // SAFETY: an entered graph lives until its guard drops; the borrow
    // ends with `f`.
    (!graph.is_null()).then(|| f(unsafe { &mut (*graph).data }))
}

/// Queues `event` of the component on `host` for the core.
pub(crate) fn emit(host: crate::NodeId, event: Box<dyn super::builder::AnyEvent>) {
    graph().data.emits.push((host, event));
}

/// Whether any handler is registered for the component on `host` (the core
/// records it as handlers register and go).
pub(crate) fn has_listeners(host: crate::NodeId) -> bool {
    graph().data.listened.contains(&host)
}

crate::pooled_thread_local! {
    /// The graph entered on this thread ([`Runtime::enter`]).
    #[allow(
        clippy::missing_const_for_thread_local,
        reason = "it is const; clippy misreads Android's expansion"
    )]
    static CURRENT: Cell<*mut r::Graph<Rust>> = const { Cell::new(std::ptr::null_mut()) };
}

/// Unwinds a computation that was disposed while it ran ([`Handle::expect`]):
/// its result is no one's, so it stops quietly rather than as a failure.
struct DisposedRun;

// SAFETY: the graph is the one entered on this thread; the graph's
// functions and the handles here take only short borrows of it.
unsafe impl r::Host for Rust {
    type Value = Value;
    type Func = Func;
    type Equals = Compare;
    type Cleanup = Box<dyn FnOnce()>;
    type Context = (TypeId, Rc<dyn Any>);
    type Data = RustData;

    #[inline]
    unsafe fn graph<'a>(self) -> &'a mut r::Graph<Rust> {
        let graph = CURRENT.with(Cell::get);
        assert!(
            !graph.is_null(),
            "no reactive runtime: signals are used on the engine thread, while components run"
        );
        // SAFETY: an entered graph lives until its guard drops.
        unsafe { &mut *graph }
    }

    #[inline]
    fn empty() -> Value {
        None
    }

    #[inline]
    fn dup(self, v: &Value) -> Value {
        v.clone()
    }

    #[inline]
    fn free(self, v: Value) {
        drop(v);
    }

    #[inline]
    fn dup_func(self, f: &Func) -> Func {
        f.clone()
    }

    #[inline]
    fn free_func(self, f: Func) {
        drop(f);
    }

    fn dup_equals(self, e: &Compare) -> Compare {
        *e
    }

    fn free_equals(self, _: Compare) {}

    fn call(self, f: &Func, prev: Value) -> Option<Value> {
        match std::panic::catch_unwind(AssertUnwindSafe(|| f.run(prev))) {
            Ok(value) => Some(value),
            // The run was let go: `run_computation` discards whatever it
            // returns.
            Err(panic) if panic.is::<DisposedRun>() => None,
            Err(panic) => {
                let message = super::component::panic_message(panic);
                // SAFETY: a short borrow.
                let graph = unsafe { self.graph() };
                let owner = graph.owner();
                graph.data.failures.push((owner, message));
                None
            }
        }
    }

    #[inline]
    fn same(self, a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    fn truthy(self, v: &Value) -> bool {
        v.as_ref()
            .and_then(|v| v.downcast_ref::<bool>())
            .copied()
            .unwrap_or(v.is_some())
    }

    fn custom_changed(self, e: &Compare, prev: Value, next: &Value) -> bool {
        match (&prev, next) {
            (Some(a), Some(b)) => !e(&**a, &**b),
            (None, None) => false,
            _ => true,
        }
    }

    fn run_cleanup(self, f: Box<dyn FnOnce()>) {
        if let Err(panic) = std::panic::catch_unwind(AssertUnwindSafe(f)) {
            let message = super::component::panic_message(panic);
            // SAFETY: a short borrow.
            let graph = unsafe { self.graph() };
            let owner = graph.owner();
            graph.data.failures.push((owner, message));
        }
    }

    fn free_cleanup(self, f: Box<dyn FnOnce()>) {
        drop(f);
    }

    fn runaway(self) {
        // SAFETY: a short borrow.
        let graph = unsafe { self.graph() };
        graph.data.runaway = true;
        log::error!(target: "js", "potential infinite loop: an effect keeps changing what it reads");
    }
}

fn graph<'a>() -> &'a mut r::Graph<Rust> {
    // SAFETY: every borrow here is short and ends before the next call
    // into the graph's functions.
    unsafe { r::Host::graph(Rust) }
}

/// The reactive graph of an engine's Rust components.
pub struct Runtime {
    graph: Box<UnsafeCell<r::Graph<Rust>>>,
}

impl Default for Runtime {
    fn default() -> Self {
        // One runtime per engine: its id is the engine's.
        let mut data = RustData::default();
        data.ambient.engine_id = Some(super::EngineId::next());
        Self {
            graph: Box::new(UnsafeCell::new(r::Graph::new(data))),
        }
    }
}

impl fmt::Debug for Runtime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Runtime")
    }
}

/// While it lives, the graph it entered is the thread's
/// ([`Runtime::enter`]).
#[must_use = "the runtime is entered while the guard lives"]
pub struct Entered {
    previous: *mut r::Graph<Rust>,
}

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.with(|c| c.set(self.previous));
    }
}

impl Runtime {
    /// Makes this runtime the thread's until the guard drops (entries nest).
    pub fn enter(&self) -> Entered {
        let previous = CURRENT.with(|c| c.replace(self.graph.get()));
        Entered { previous }
    }

    /// The panics of computations since the last call, with the owner each
    /// ran under.
    pub(crate) fn take_failures(&self) -> Vec<(Owner, String)> {
        let _entered = self.enter();
        let graph = graph();
        std::mem::take(&mut graph.data.failures)
            .into_iter()
            .map(|(id, message)| (Owner::of(graph, id), message))
            .collect()
    }

    /// The hosts of the components JS made whose views went since the last
    /// call: with what they were placed in, or released.
    pub(crate) fn take_ended(&self) -> Vec<crate::NodeId> {
        let _entered = self.enter();
        std::mem::take(&mut graph().data.ended)
    }

    /// The hosts of the components JS made that lost what they were placed
    /// in since the last call, while their views stay.
    pub(crate) fn take_displaced(&self) -> Vec<crate::NodeId> {
        let _entered = self.enter();
        std::mem::take(&mut graph().data.displaced)
    }

    /// The events components emitted since the last call.
    pub(crate) fn take_emits(&self) -> Vec<super::once::Emitted> {
        let _entered = self.enter();
        std::mem::take(&mut graph().data.emits)
    }

    /// Records whether the component on `host` has any handler, as the
    /// core registers and drops them.
    pub(crate) fn set_listened(&self, host: crate::NodeId, listened: bool) {
        let _entered = self.enter();
        if listened {
            graph().data.listened.insert(host);
        } else {
            graph().data.listened.remove(&host);
        }
    }

    /// Whether the component on `host` has any handler.
    pub(crate) fn is_listened(&self, host: crate::NodeId) -> bool {
        let _entered = self.enter();
        has_listeners(host)
    }

    /// The user typed into `input`, whose text computation `value` gives.
    pub(crate) fn edited(&self, value: Node, input: crate::NodeId) {
        let _entered = self.enter();
        let Handle { id, generation } = value.0;
        let binding = r::TextBinding { id, generation };
        graph().edited(input, &[binding]);
    }

    /// The inputs that go back from what the user typed to the text their
    /// bindings give, each with it: what a binding reads was written, and
    /// the text stayed the same.
    pub(crate) fn take_rewritten(&self) -> Vec<(crate::NodeId, String)> {
        let _entered = self.enter();
        let graph = graph();
        graph
            .take_rewritten()
            .into_iter()
            .filter_map(|(input, value)| {
                let text = graph.value(value.id).as_ref()?.downcast_ref::<String>()?;
                Some((input, text.clone()))
            })
            .collect()
    }

    /// The graph's slots in use.
    #[cfg(test)]
    pub(crate) fn slots_in_use(&self) -> usize {
        let _entered = self.enter();
        graph().slots().0
    }

    /// Frees what the graph holds (at teardown; no component code runs).
    pub(crate) fn free_all(&self) {
        let _entered = self.enter();
        graph().free_all(Rust);
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // Cleanups and values may hold handles: release them inside the
        // runtime, before it goes.
        self.free_all();
    }
}

/// A handle of a node: its index and generation.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Handle {
    id: u32,
    generation: u32,
}

impl Handle {
    fn of(graph: &r::Graph<Rust>, id: u32) -> Self {
        Self {
            id,
            generation: graph.generation(id),
        }
    }

    fn live(self) -> bool {
        graph().live(self.id, self.generation, u32::MAX)
    }

    /// The node, or a panic naming where the handle was made.
    #[track_caller]
    fn expect(self, what: &str) -> u32 {
        let g = graph();
        if !g.live(self.id, self.generation, u32::MAX) {
            disposed_handle(g.running_disposed(), what);
        }
        self.id
    }
}

#[cold]
#[inline(never)]
#[track_caller]
fn disposed_handle(running_disposed: bool, what: &str) -> ! {
    // A read in a computation that a read before it disposed (a list
    // letting the row go while one of the row's memos catches up):
    // its sibling handles are gone with it. The run stops, unseen.
    if running_disposed {
        std::panic::resume_unwind(Box::new(DisposedRun));
    }
    panic!("{what} read or written after its owner was disposed");
}

/// A node of the graph, whatever it is (a signal, a memo), by handle.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Node(Handle);

impl Node {
    /// Settles this memo before queued computations under the current owner
    /// run. Used by a list cell before it builds its row's bindings.
    pub(crate) fn before_children(self) {
        if self.is_live() {
            graph().prerequisite(self.0.id);
        }
    }

    /// Whether its owner is still live (it was not disposed).
    pub(crate) fn is_live(self) -> bool {
        self.0.live()
    }

    /// `f` of its value, subscribing the running computation (`what` names
    /// it if it is gone).
    #[track_caller]
    pub(crate) fn with<T: 'static, R>(self, what: &str, f: impl FnOnce(&T) -> R) -> R {
        read_value(self.0, what, true, f)
    }

    /// `f` of its value, subscribing nothing (`what` names it if it is
    /// gone; brings a stale memo up to date).
    #[track_caller]
    pub(crate) fn with_untracked<T: 'static, R>(self, what: &str, f: impl FnOnce(&T) -> R) -> R {
        read_value(self.0, what, false, f)
    }

    /// Whether it is a memo that runs again before its value is current
    /// (what it reads changed). False once it is gone.
    pub(crate) fn is_outdated(self) -> bool {
        self.0.live() && graph().outdated(self.0.id)
    }

    /// Brings the memo it names up to date now, subscribing nothing: what
    /// its run writes is written before the caller reads it. Nothing when
    /// it is current or gone.
    #[inline(never)]
    pub(crate) fn bring_up_to_date(self) {
        if self.is_outdated() {
            let _guard = UntrackedGuard::enter();
            drop(r::read(Rust, self.0.id));
        }
    }

    /// Writes `value` to it (a signal's node): what read it runs again,
    /// unless the signal finds it equal.
    #[track_caller]
    pub(crate) fn set<T: 'static>(self, value: T) {
        self.0.expect("a prop");
        write_signal(self.0, value);
    }

    /// It was given the value it holds: nothing runs again, but an input
    /// the user typed into goes back to a text that depends on it.
    pub(crate) fn set_equal(self) {
        if self.0.live() {
            r::equal_write(Rust, self.0.id);
        }
    }
}

enum WriteCheck {
    Gone,
    Unchanged,
    Changed(Option<u32>),
}

/// The non-generic pre-check for [`write_signal`]: runs custom equality,
/// verifies the handle is still live, and snapshots observer state before
/// the new value is stored.
#[inline(never)]
fn check_signal_write(handle: Handle, value: &dyn Any) -> WriteCheck {
    let id = handle.id;
    if let Some(equal) = graph().custom_equals(id).copied() {
        let old = graph().value(id).clone();
        let unchanged = old.as_deref().is_some_and(|old| equal(old, value));
        drop(old);
        // Equality and dropping the old value may have disposed the owner.
        if !handle.live() {
            return WriteCheck::Gone;
        }
        if unchanged {
            r::equal_write(Rust, id);
            return WriteCheck::Unchanged;
        }
    }
    WriteCheck::Changed(graph().observed_generation(id))
}

/// Drops the replaced boxed value outside any graph borrow, then notifies
/// observers if the node is still live.
#[inline(never)]
fn finish_write_any(id: u32, observed: Option<u32>, old: Value) {
    drop(old);
    if let Some(generation) = observed {
        r::notify_after_write(Rust, id, generation);
    }
}

fn write_signal<T: 'static>(handle: Handle, value: T) -> bool {
    let observed = match check_signal_write(handle, &value) {
        WriteCheck::Gone => return false,
        WriteCheck::Unchanged => return true,
        WriteCheck::Changed(observed) => observed,
    };
    let replaced = {
        let current = graph().value_mut(handle.id);
        if let Some(slot) = current
            .as_mut()
            .and_then(Rc::get_mut)
            .and_then(|v| v.downcast_mut::<T>())
        {
            Err(std::mem::replace(slot, value))
        } else {
            Ok(current.replace(Rc::new(value)))
        }
    };
    let old_boxed = match replaced {
        Ok(old) => old,
        Err(old) => {
            drop(old);
            None
        }
    };
    finish_write_any(handle.id, observed, old_boxed);
    true
}

#[track_caller]
fn read_value<T: 'static, R>(
    handle: Handle,
    what: &str,
    tracked: bool,
    f: impl FnOnce(&T) -> R,
) -> R {
    let value = read_any(handle, what, tracked, TypeId::of::<T>());
    // SAFETY: `read_any` checked that the value is a `T`; `value` keeps it
    // alive while `f` borrows it.
    f(unsafe { &*value.as_ptr().cast::<T>() })
}

/// Node `handle`'s value, checked to be of type `ty`. The non-generic part of
/// every read, out of line: hundreds of types and closures read signals.
#[inline(never)]
#[track_caller]
fn read_any(handle: Handle, what: &str, tracked: bool, ty: TypeId) -> ReadValue {
    let g = graph();
    if !g.live(handle.id, handle.generation, u32::MAX) {
        disposed_handle(g.running_disposed(), what);
    }
    let id = handle.id;
    let value = if tracked {
        r::read(Rust, id)
    } else if g.needs_update(id) {
        let _guard = UntrackedGuard::enter();
        r::read(Rust, id)
    } else {
        g.value(id).clone()
    };
    let value = value.expect("a signal always holds a value");
    assert!(
        (*value).type_id() == ty,
        "a handle reads the type it was made with"
    );
    ReadValue(ManuallyDrop::new(value))
}

/// A value read out of the graph ([`read_any`]), released out of line.
struct ReadValue(ManuallyDrop<Rc<dyn Any>>);

impl ReadValue {
    fn as_ptr(&self) -> *const dyn Any {
        Rc::as_ptr(&self.0)
    }
}

impl Drop for ReadValue {
    #[inline(never)]
    fn drop(&mut self) {
        // SAFETY: dropped once, here.
        unsafe { ManuallyDrop::drop(&mut self.0) }
    }
}

fn compare<T: PartialEq + 'static>(a: &dyn Any, b: &dyn Any) -> bool {
    match both_of(a, b, TypeId::of::<T>()) {
        // SAFETY: `both_of` checked that both are `T`s.
        Ok((a, b)) => unsafe { *a.cast::<T>() == *b.cast::<T>() },
        Err(equal) => equal,
    }
}

/// The data of `a` and `b` when both are of type `ty`; else whether they
/// count as equal, as two downcasts compared would (both of another type).
#[inline(never)]
fn both_of(a: &dyn Any, b: &dyn Any, ty: TypeId) -> Result<(*const (), *const ()), bool> {
    match (a.type_id() == ty, b.type_id() == ty) {
        (true, true) => Ok((
            (a as *const dyn Any).cast::<()>(),
            (b as *const dyn Any).cast::<()>(),
        )),
        (a, b) => Err(a == b),
    }
}

/// How a signal decides that a write changed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalEquals {
    /// Every write notifies (types without `PartialEq`, or values that
    /// change in place).
    Never,
}

/// A value that is read in bindings and written from anywhere: reading it
/// in a computation subscribes the computation (TS: `signal(value)`).
pub struct Signal<T> {
    handle: Handle,
    _t: PhantomData<fn() -> T>,
}

impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Signal<T> {}

impl<T> PartialEq for Signal<T> {
    fn eq(&self, other: &Self) -> bool {
        self.handle == other.handle
    }
}

impl<T> fmt::Debug for Signal<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Signal({})", self.handle.id)
    }
}

/// A new signal holding `value`, owned by the current owner. A write of an
/// equal value notifies no one (TS: `===`).
pub fn signal<T: PartialEq + 'static>(value: T) -> Signal<T> {
    make_signal(value, Equals::Custom(compare::<T>))
}

/// A new signal holding `value` whose every write notifies.
pub fn signal_with<T: 'static>(value: T, equals: SignalEquals) -> Signal<T> {
    match equals {
        SignalEquals::Never => make_signal(value, Equals::Never),
    }
}

/// A value of the current owner that is not reactive ([`stored`]): a
/// `Copy` handle to state closures share but nothing displays (a running
/// task, a cache). It goes with the owner.
pub struct Stored<T: 'static>(Signal<Rc<RefCell<T>>>);

impl<T> Clone for Stored<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Stored<T> {}

impl<T: 'static> Stored<T> {
    /// `f` of the value, which it may change (`f` must not reach this
    /// value again).
    #[track_caller]
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        self.0.with_untracked(|cell| f(&mut cell.borrow_mut()))
    }

    /// `f` of the value, or `None` (and `f` not called) once the value's
    /// owner was disposed: for cleanups that may run after it.
    pub fn try_with<R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        self.0.is_live().then(|| self.with(f))
    }

    /// Replaces the value, returning the old one.
    #[track_caller]
    pub fn replace(&self, value: T) -> T {
        self.with(|v| std::mem::replace(v, value))
    }
}

impl<T: Clone + 'static> Stored<T> {
    /// A copy of the value (reading it subscribes nothing, unlike
    /// [`Signal::get`]).
    #[track_caller]
    pub fn get(&self) -> T {
        self.with(|v| v.clone())
    }
}

/// A value of the current owner that is not reactive: reading it subscribes
/// nothing, changing it notifies nothing.
pub fn stored<T: 'static>(value: T) -> Stored<T> {
    Stored(signal_with(
        Rc::new(RefCell::new(value)),
        SignalEquals::Never,
    ))
}

/// A value the current owner keeps for a `Copy` handle that is not a
/// signal ([`super::AnimatedValue`], [`super::ElementRef`]): released with
/// the owner (with no owner, it lives as long as the graph, as a signal
/// does). Unlike a signal's, its handle finds it gone afterwards rather
/// than panicking, and off the engine thread, where no graph is entered.
pub(crate) struct Kept<T: 'static> {
    handle: Handle,
    _t: PhantomData<fn() -> T>,
}

impl<T> Clone for Kept<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Kept<T> {}

impl<T> PartialEq for Kept<T> {
    fn eq(&self, other: &Self) -> bool {
        self.handle == other.handle
    }
}

impl<T: 'static> Kept<T> {
    /// Keeps `value` in the current owner. The `Rc` is the graph's value
    /// as it is (no allocation of its own).
    pub(crate) fn new(value: Rc<T>) -> Self {
        Self {
            handle: owned_signal(Some(value as Rc<dyn Any>), Equals::Never),
            _t: PhantomData,
        }
    }

    /// A handle of nothing: always gone.
    pub(crate) fn gone() -> Self {
        Self {
            handle: Handle {
                id: u32::MAX,
                generation: 0,
            },
            _t: PhantomData,
        }
    }

    /// `f` of the graph's value while the owner lives (and a graph is
    /// entered). `f` must not reach the graph: it runs inside a borrow.
    fn raw<R>(self, f: impl FnOnce(&Rc<dyn Any>) -> R) -> Option<R> {
        let graph = CURRENT.with(Cell::get);
        if graph.is_null() {
            return None;
        }
        // SAFETY: an entered graph lives until its guard drops; the borrow
        // ends with `f`, which does not reach the graph.
        let graph = unsafe { &*graph };
        let Handle { id, generation } = self.handle;
        if !graph.live(id, generation, u32::MAX) {
            return None;
        }
        graph.value(id).as_ref().map(f)
    }

    /// `f` of the value while its owner lives (and a graph is entered).
    /// `f` must not reach the graph: it runs inside a borrow of it.
    pub(crate) fn with<R>(self, f: impl FnOnce(&T) -> R) -> Option<R> {
        self.raw(|v| v.downcast_ref::<T>().map(f)).flatten()
    }

    /// Whether its owner lives (and a graph is entered).
    pub(crate) fn is_live(self) -> bool {
        self.raw(|_| ()).is_some()
    }

    /// The value while its owner lives (and a graph is entered).
    pub(crate) fn get(self) -> Option<Rc<T>> {
        self.raw(Rc::clone)?.downcast::<T>().ok()
    }
}

fn make_signal<T: 'static>(value: T, equals: Equals<Compare>) -> Signal<T> {
    Signal {
        handle: owned_signal(Some(Rc::new(value)), equals),
        _t: PhantomData,
    }
}

/// A signal node of the current owner; under [`DISPOSED`] one disposed at
/// once, its handle naming nothing.
#[inline(never)]
fn owned_signal(value: Value, equals: Equals<Compare>) -> Handle {
    let graph = graph();
    let id = graph.owned_signal(value, equals);
    let handle = Handle::of(graph, id);
    if graph.owner() == DISPOSED {
        r::dispose(Rust, id);
    }
    handle
}

/// Takes node `handle`'s stored value out of the graph for [`Signal::update`].
#[inline(never)]
#[track_caller]
fn take_signal_value(handle: Handle) -> Value {
    let id = handle.expect("a signal");
    graph().replace_value(id, None)
}

/// Writes back the updated value of [`Signal::update`] if the handle is still live.
#[inline(never)]
fn finish_signal_update(handle: Handle, value: Rc<dyn Any>) {
    if handle.live() {
        r::write(Rust, handle.id, Some(value));
    }
}

/// Writes back the value [`Signal::update`] took out of its signal when the
/// update returns, and when it unwinds: a panic in the update must not leave
/// the signal empty for every later read. What the update changed before
/// panicking stays and notifies.
struct UpdateGuard<T: 'static> {
    handle: Handle,
    value: Option<Rc<T>>,
}

impl<T: 'static> Drop for UpdateGuard<T> {
    fn drop(&mut self) {
        if let Some(value) = self.value.take() {
            finish_signal_update(self.handle, value);
        }
    }
}

impl<T: 'static> Signal<T> {
    /// The value (a clone), subscribing the running computation.
    #[track_caller]
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        self.with(T::clone)
    }

    /// `f` of the value, subscribing the running computation.
    #[track_caller]
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        read_value(self.handle, "a signal", true, f)
    }

    /// The value (a clone), without subscribing.
    #[track_caller]
    pub fn get_untracked(&self) -> T
    where
        T: Clone,
    {
        self.with_untracked(T::clone)
    }

    /// `f` of the value, without subscribing.
    #[track_caller]
    pub fn with_untracked<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        read_value(self.handle, "a signal", false, f)
    }

    /// Whether its owner lives: it may be read and written.
    pub(crate) fn is_live(&self) -> bool {
        self.handle.live()
    }

    /// The value, or `None` once the signal's owner was disposed.
    pub fn try_get(&self) -> Option<T>
    where
        T: Clone,
    {
        self.handle.live().then(|| self.get())
    }

    /// Writes `value`: what read the signal runs again, unless it is equal
    /// to the current value.
    #[track_caller]
    pub fn set(&self, value: T) {
        self.handle.expect("a signal");
        #[cfg(debug_assertions)]
        r::warn_write(Rust, self.handle.id, Some(std::panic::Location::caller()));
        write_signal(self.handle, value);
    }

    /// Writes `value`; false (and nothing written) once the signal's owner
    /// was disposed.
    #[track_caller]
    pub fn try_set(&self, value: T) -> bool {
        if !self.handle.live() {
            return false;
        }
        #[cfg(debug_assertions)]
        r::warn_write(Rust, self.handle.id, Some(std::panic::Location::caller()));
        write_signal(self.handle, value)
    }

    /// Changes the value in place and writes it: every update notifies.
    /// The value is cloned only while something else holds it (a reader
    /// in the middle of `with`).
    #[track_caller]
    pub fn update(&self, f: impl FnOnce(&mut T))
    where
        T: Clone,
    {
        #[cfg(debug_assertions)]
        r::warn_write(Rust, self.handle.id, Some(std::panic::Location::caller()));
        let taken = take_signal_value(self.handle);
        let shared = taken
            .and_then(|v| v.downcast::<T>().ok())
            .expect("a signal holds its type");
        let mut update = UpdateGuard {
            handle: self.handle,
            value: Some(shared),
        };
        if let Some(value) = &mut update.value {
            f(Rc::make_mut(value));
        }
    }

    /// Its node.
    pub(crate) fn node(&self) -> Node {
        Node(self.handle)
    }

    /// A read-only view of the signal.
    pub fn read_only(&self) -> ReadSignal<T> {
        ReadSignal {
            handle: self.handle,
            _t: PhantomData,
        }
    }
}

/// A signal that can only be read (from [`Signal::read_only`]).
pub struct ReadSignal<T> {
    handle: Handle,
    _t: PhantomData<fn() -> T>,
}

impl<T> Clone for ReadSignal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for ReadSignal<T> {}

impl<T> PartialEq for ReadSignal<T> {
    fn eq(&self, other: &Self) -> bool {
        self.handle == other.handle
    }
}

impl<T> fmt::Debug for ReadSignal<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ReadSignal({})", self.handle.id)
    }
}

/// A value computed from others and cached: it runs again only when what it
/// read changed, and notifies only when its result changed (TS:
/// `computed(fn)`).
pub struct Memo<T> {
    handle: Handle,
    _t: PhantomData<fn() -> T>,
}

impl<T> Clone for Memo<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Memo<T> {}

impl<T> PartialEq for Memo<T> {
    fn eq(&self, other: &Self) -> bool {
        self.handle == other.handle
    }
}

impl<T> fmt::Debug for Memo<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Memo({})", self.handle.id)
    }
}

/// A memo of `f`, owned by the current owner.
pub fn computed<T: PartialEq + 'static>(f: impl Fn() -> T + 'static) -> Memo<T> {
    let func: Func = Rc::new(move |_| Some(Rc::new(f()) as Rc<dyn Any>));
    Memo {
        handle: make_memo(func, compare::<T>),
        _t: PhantomData,
    }
}

#[inline(never)]
fn make_memo(func: Func, compare: Compare) -> Handle {
    let id = r::memo(Rust, func, None, Equals::Custom(compare), false);
    Handle::of(graph(), id)
}

macro_rules! readable {
    ($name:ident, $what:literal) => {
        impl<T: 'static> $name<T> {
            /// The value (a clone), subscribing the running computation.
            #[track_caller]
            pub fn get(&self) -> T
            where
                T: Clone,
            {
                self.with(T::clone)
            }

            /// `f` of the value, subscribing the running computation.
            #[track_caller]
            pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
                read_value(self.handle, $what, true, f)
            }

            /// The value (a clone), without subscribing.
            #[track_caller]
            pub fn get_untracked(&self) -> T
            where
                T: Clone,
            {
                self.with_untracked(T::clone)
            }

            /// `f` of the value, without subscribing.
            #[track_caller]
            pub fn with_untracked<R>(&self, f: impl FnOnce(&T) -> R) -> R {
                read_value(self.handle, $what, false, f)
            }

            /// The value, or `None` once its owner was disposed.
            pub fn try_get(&self) -> Option<T>
            where
                T: Clone,
            {
                self.handle.live().then(|| self.get())
            }

            /// Its node.
            pub(crate) fn node(&self) -> Node {
                Node(self.handle)
            }
        }
    };
}

readable!(ReadSignal, "a signal");
readable!(Memo, "a memo");

/// A writable value that follows `f` (TS: `linkedSignal(fn)`): it is `f()`
/// and is computed again whenever what `f` reads changes, but can also be
/// set here; a value set holds until `f`'s sources change, then `f()`
/// replaces it. For a value seeded from another that the user can edit (a
/// selection reset when its list changes, a draft reset when its document
/// changes), in place of an effect writing a signal.
///
/// After Angular's `linkedSignal`; Solid 2 makes it `createSignal(fn)`,
/// Svelte 5 an overridable `$derived`.
pub fn linked_signal<T: PartialEq + Clone + 'static>(
    f: impl Fn() -> T + 'static,
) -> LinkedSignal<T> {
    // How many times `f` ran: a local value counts while it was set under
    // the latest run.
    let runs = stored(0u64);
    let source = computed(move || {
        let value = f();
        let run = untracked(|| {
            runs.with(|r| {
                *r += 1;
                *r
            })
        });
        (run, value)
    });
    let local = stored(None::<(u64, T)>);
    let version = signal(0u64);
    let value = computed(move || {
        version.with(|_| ());
        let (run, value) = source.get();
        local
            .with(|l| match l {
                Some((at, v)) if *at == run => Some(v.clone()),
                _ => None,
            })
            .unwrap_or(value)
    });
    LinkedSignal {
        source,
        value,
        local,
        version,
    }
}

/// A value that follows a function and can be set ([`linked_signal`]); a
/// `Copy` handle, as signals are.
pub struct LinkedSignal<T: 'static> {
    source: Memo<(u64, T)>,
    value: Memo<T>,
    local: Stored<Option<(u64, T)>>,
    version: Signal<u64>,
}

impl<T> Clone for LinkedSignal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for LinkedSignal<T> {}

impl<T: Clone + PartialEq + 'static> LinkedSignal<T> {
    /// The value (a clone), subscribing the running computation.
    pub fn get(&self) -> T {
        self.value.get()
    }

    /// `f` of the value, subscribing the running computation.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.value.with(f)
    }

    /// The value, not subscribing.
    pub fn get_untracked(&self) -> T {
        self.value.get_untracked()
    }

    /// Sets the value until the function's sources change.
    #[track_caller]
    pub fn set(&self, value: T) {
        let run = self.source.with_untracked(|(run, _)| *run);
        self.local.replace(Some((run, value)));
        self.version.update(|v| *v += 1);
    }

    /// Changes the value in place, until the function's sources change.
    #[track_caller]
    pub fn update(&self, f: impl FnOnce(&mut T)) {
        let mut value = self.get_untracked();
        f(&mut value);
        self.set(value);
    }
}

/// Runs `f` now and again whenever what it read changes, after the
/// bindings of the change are updated (TS: `effect(fn)`). Owned by the
/// current owner.
#[track_caller]
pub fn effect(f: impl Fn() + 'static) {
    let func: Func = Rc::new(move |_| {
        f();
        None
    });
    make_effect(Kind::UserEffect, func, Some(std::panic::Location::caller()));
}

/// A binding: runs `f` now and again whenever what it read changes, before
/// user effects.
pub(crate) fn render_effect(f: impl Fn() + 'static) {
    let func: Func = Rc::new(move |_| {
        f();
        None
    });
    make_effect(Kind::Effect, func, None);
}

/// A [`render_effect`] whose `f` writes signal `into` (of the same owner)
/// what it reads: what follows `into` follows what `f` reads.
pub(crate) fn copy_effect(into: Node, f: impl Fn() + 'static) {
    let func: Func = Rc::new(move |_| {
        f();
        None
    });
    let effect = make_effect(Kind::Effect, func, None);
    graph().set_copied_by(into.0.id, effect);
}

#[inline(never)]
fn make_effect(kind: Kind, func: Func, at: Option<&'static std::panic::Location<'static>>) -> u32 {
    r::effect_at(Rust, kind, func, None, at)
}

/// Runs `f` before the current owner runs again or is disposed (TS:
/// `cleanup(fn)`). It still reads and writes the signals and [`Stored`]
/// values the owner made, which go after it, and reads its memos' last
/// values. Nothing follows such a write any more: no memo of the owner (so
/// not the value of its [`linked_signal`]) and nothing outside it. With no
/// owner it never runs; under an owner disposed while it ran
/// ([`Owner::scope`]) it runs at once.
pub fn cleanup(f: impl FnOnce() + 'static) {
    cleanup_boxed(Box::new(f));
}

/// [`cleanup`] of a boxed `f` (its non-generic part).
#[inline(never)]
fn cleanup_boxed(f: Box<dyn FnOnce()>) {
    if let Err(f) = graph().on_cleanup(f)
        && graph().owner() == DISPOSED
    {
        r::Host::run_cleanup(Rust, f);
    }
}

/// The number of cleanups `owner` holds.
#[cfg(test)]
pub(crate) fn cleanup_count(owner: Owner) -> usize {
    owner
        .0
        .filter(|h| h.live())
        .map_or(0, |h| graph().cleanup_count(h.id))
}

/// A cleanup [`removable_cleanup`] added, which its maker can take back
/// once what it undoes ended by itself (a task that finished).
pub(crate) struct RemovableCleanup {
    owner: Owner,
    /// The address of the boxed cleanup in the owner's list, which tells it
    /// from the others: unique while `pending` holds, as the box lives.
    key: *const (),
    pending: Rc<Cell<bool>>,
}

/// Clears `pending` once the cleanup runs or is dropped unrun.
struct Pending(Rc<Cell<bool>>);

impl Drop for Pending {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// [`cleanup`] of `f`, which [`RemovableCleanup::remove`] can take back
/// (`None` when there was no owner to add it to, or it ran at once).
pub(crate) fn removable_cleanup(f: impl FnOnce() + 'static) -> Option<RemovableCleanup> {
    let pending = Rc::new(Cell::new(true));
    let marker = Pending(pending.clone());
    let f: Box<dyn FnOnce()> = Box::new(move || {
        // Cleared before `f` runs: the box is freed by now, so what `f`
        // does (ending the task, whose end removes this cleanup) must not
        // look for it.
        drop(marker);
        f();
    });
    let key = (&*f as *const dyn FnOnce()).cast::<()>();
    let owner = Owner::current();
    match graph().on_cleanup(f) {
        Ok(()) => Some(RemovableCleanup {
            owner,
            key,
            pending,
        }),
        Err(f) => {
            if graph().owner() == DISPOSED {
                r::Host::run_cleanup(Rust, f);
            }
            None
        }
    }
}

impl RemovableCleanup {
    /// Removes the cleanup from its owner unrun; nothing once it ran, its
    /// owner went, or no graph is entered (the engine going away).
    pub(crate) fn remove(self) {
        if !self.pending.get() || CURRENT.with(Cell::get).is_null() || !self.owner.is_live() {
            return;
        }
        let Some(h) = self.owner.0 else { return };
        let key = self.key;
        let removed = graph().remove_cleanup(h.id, |c| {
            std::ptr::eq((&**c as *const dyn FnOnce()).cast::<()>(), key)
        });
        // Dropped outside the graph's borrow: what it holds may reach it.
        drop(removed);
    }
}

/// Ends a reactive update round when dropped, flushing queued updates and
/// effects on both normal return and unwind.
struct BatchGuard(Option<bool>);

impl BatchGuard {
    #[inline(never)]
    fn enter() -> Self {
        Self(r::begin_updates(Rust, false))
    }
}

impl Drop for BatchGuard {
    #[inline(never)]
    fn drop(&mut self) {
        if let Some(wait) = self.0 {
            r::end_updates(Rust, wait);
        }
    }
}

/// Runs `f`; its writes notify together at its end (TS: `batch(fn)`).
pub fn batch<R>(f: impl FnOnce() -> R) -> R {
    let _guard = BatchGuard::enter();
    f()
}

/// Restores the listener saved on entering an untracked scope, on normal
/// return and unwind alike.
struct UntrackedGuard(r::SavedOwner);

impl UntrackedGuard {
    #[inline(never)]
    fn enter() -> Self {
        Self(r::enter_listener(Rust, NONE))
    }
}

impl Drop for UntrackedGuard {
    #[inline(never)]
    fn drop(&mut self) {
        r::leave_listener(Rust, self.0);
    }
}

/// Runs `f` without subscribing to what it reads (TS: `untracked(fn)`).
pub fn untracked<R>(f: impl FnOnce() -> R) -> R {
    let _guard = UntrackedGuard::enter();
    f()
}

/// Provides `value` to what the current owner makes from now on, however
/// deep; [`use_context`] finds the nearest of its type.
pub fn provide_context<T: Clone + 'static>(value: T) {
    provide_context_any(TypeId::of::<T>(), Rc::new(value));
}

#[inline(never)]
fn provide_context_any(ty: TypeId, value: Rc<dyn Any>) {
    let replaced = graph().provide((ty, value));
    drop(replaced);
}

/// The nearest value of type `T` provided above the current owner.
pub fn use_context<T: Clone + 'static>() -> Option<T> {
    let found = use_context_any(TypeId::of::<T>())?;
    found.downcast_ref::<T>().cloned()
}

#[inline(never)]
fn use_context_any(ty: TypeId) -> Option<Rc<dyn Any>> {
    let mut frame = graph().context();
    while let Some(f) = frame {
        if f.data.0 == ty {
            return Some(f.data.1.clone());
        }
        frame = f.parent.clone();
    }
    None
}

/// The innermost context an owner sees ([`Owner::context_mark`]): its
/// address, which stays that context's while an owner that sees it lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ContextMark(usize);

/// Provides on the current owner what `caller` sees and the current owner
/// does not: the frames of the types it has no value of, the nearest of
/// each. A component placed away from the code that built its element
/// reads what is provided where it is placed first, and the rest from that
/// code.
pub(crate) fn provide_context_from(caller: Owner) {
    if !caller.is_live() {
        return;
    }
    let frames = {
        let graph = graph();
        let here = graph.context();
        let mut frame = graph.context_of(caller.graph_id());
        let mut frames: Vec<(TypeId, Rc<dyn Any>)> = Vec::new();
        while let Some(f) = frame {
            // The rest is what the current owner sees too.
            let mut seen = here.clone();
            let mut shadowed = false;
            let mut shared = false;
            while let Some(h) = seen {
                if Rc::ptr_eq(&h, &f) {
                    shared = true;
                    break;
                }
                shadowed |= h.data.0 == f.data.0;
                seen = h.parent.clone();
            }
            if shared {
                break;
            }
            if !shadowed && !frames.iter().any(|(ty, _)| *ty == f.data.0) {
                frames.push(f.data.clone());
            }
            frame = f.parent.clone();
        }
        frames
    };
    // Outermost first, as the caller's runs provided them.
    for data in frames.into_iter().rev() {
        let replaced = graph().provide(data);
        drop(replaced);
    }
}

/// Provides on the current owner, again, what `memo`'s run provided itself:
/// the context frames it sees above those of `root`, the root it was made
/// in. The elements a memo made are expanded under the owner that places
/// them, so what they make then (a [`super::dynamic`], a component) sees
/// what the run provided as if it had run under that owner.
pub(crate) fn provide_context_of<T>(memo: &Memo<T>, root: Owner) {
    if !memo.handle.live() {
        return;
    }
    let frames = {
        let graph = graph();
        let base = graph.context_of(root.graph_id());
        let mut frame = graph.context_of(memo.handle.id);
        let mut frames = Vec::new();
        while let Some(f) = frame {
            if base.as_ref().is_some_and(|base| Rc::ptr_eq(base, &f)) {
                break;
            }
            frames.push(f.data.clone());
            frame = f.parent.clone();
        }
        frames
    };
    // Outermost first, as the run provided them.
    for data in frames.into_iter().rev() {
        let replaced = graph().provide(data);
        drop(replaced);
    }
}

/// An owner: what was made under it is disposed with it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Owner(Option<Handle>);

impl fmt::Debug for Owner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(h) => write!(f, "Owner({})", h.id),
            None => f.write_str("Owner(none)"),
        }
    }
}

impl Owner {
    /// No owner: what is made under it lives until it is disposed itself.
    pub fn detached() -> Self {
        Owner(None)
    }

    fn of(graph: &r::Graph<Rust>, id: u32) -> Self {
        if id == NONE || id == UNOWNED {
            Owner(None)
        } else if id == DISPOSED {
            // A handle of no node: never live.
            Owner(Some(Handle { id, generation: 0 }))
        } else {
            Owner(Some(Handle::of(graph, id)))
        }
    }

    /// The owner of what runs now.
    pub fn current() -> Self {
        let graph = graph();
        Self::of(graph, graph.owner())
    }

    /// The owner it was made under (none for one made with no owner).
    pub(crate) fn parent(&self) -> Option<Owner> {
        let h = self.0?;
        if !h.live() {
            return None;
        }
        let graph = graph();
        let parent = Self::of(graph, graph.parent(h.id));
        parent.0.map(|_| parent)
    }

    /// Names the context this owner sees: two live owners have the same mark
    /// when neither sees anything provided that the other does not.
    pub(crate) fn context_mark(&self) -> ContextMark {
        ContextMark(
            graph()
                .context_of(self.graph_id())
                .map_or(0, |frame| Rc::as_ptr(&frame).addr()),
        )
    }

    /// Whether it is still live (not disposed).
    pub fn is_live(&self) -> bool {
        self.0.is_some_and(|h| h.live() && !graph().disposed(h.id))
    }

    /// Runs `f` under this owner, untracked (what it makes is this owner's;
    /// once it is disposed, what `f` makes is disposed at once).
    pub fn run<R>(&self, f: impl FnOnce() -> R) -> R {
        let _guard = OwnerRunGuard::enter(*self);
        f()
    }

    /// The graph's id of it: [`DISPOSED`] once it is disposed.
    fn graph_id(&self) -> u32 {
        match self.0 {
            Some(h) if self.is_live() => h.id,
            Some(_) => DISPOSED,
            None => NONE,
        }
    }

    /// The owner of what runs now, or none where no graph is entered.
    pub(crate) fn current_or_detached() -> Self {
        if CURRENT.with(Cell::get).is_null() {
            Self::detached()
        } else {
            Self::current()
        }
    }

    /// Runs `f` with this owner current, so what it makes is this owner's.
    /// Once the owner is disposed, before `f` or while it runs (a listener
    /// closing the view it belongs to), what `f` makes from then on is
    /// disposed at once: signals and memos panic when used, as disposed ones
    /// do, effects never run, cleanups (a task's cancel) run at once, and
    /// animated values and element refs do nothing. Unlike [`Self::run`] it
    /// is no batch and keeps the listener: writes notify as they happen, as
    /// they did before (listeners and tasks run their code this way).
    pub(crate) fn scope<R>(&self, f: impl FnOnce() -> R) -> R {
        let _guard = ScopeGuard::enter(*self);
        f()
    }

    /// Makes this root go with `owner` as well, before what `owner` made
    /// (it may still go first on its own). Nothing when either is gone.
    pub(crate) fn dispose_with(&self, owner: Owner) {
        if !self.is_live() || !owner.is_live() {
            return;
        }
        if let (Some(root), Some(keeper)) = (self.0, owner.0) {
            r::dispose_with(Rust, root.id, keeper.id);
        }
    }

    /// Disposes it: what was made under it, the last made first, then its
    /// cleanups run, which still read and write its values ([`cleanup`]).
    pub fn dispose(&self) {
        if let Some(h) = self.0
            && h.live()
        {
            r::dispose_owner(Rust, h.id);
        }
    }
}

/// Restores the owner, listener and update round of [`Owner::run`], on
/// normal return and unwind alike.
struct OwnerRunGuard {
    previous: (r::SavedOwner, r::SavedOwner),
    wait: Option<bool>,
}

impl OwnerRunGuard {
    #[inline(never)]
    fn enter(owner: Owner) -> Self {
        let previous = r::enter_owner_untracked(Rust, owner.graph_id());
        let wait = r::begin_updates(Rust, true);
        Self { previous, wait }
    }
}

impl Drop for OwnerRunGuard {
    #[inline(never)]
    fn drop(&mut self) {
        struct Leave((r::SavedOwner, r::SavedOwner));
        impl Drop for Leave {
            fn drop(&mut self) {
                r::leave_owner_untracked(Rust, self.0);
            }
        }
        let _leave = Leave(self.previous);
        if let Some(wait) = self.wait {
            r::end_updates(Rust, wait);
        }
    }
}

/// Restores the owner of [`Owner::scope`], on normal return and unwind alike.
struct ScopeGuard(r::SavedOwner);

impl ScopeGuard {
    #[inline(never)]
    fn enter(owner: Owner) -> Self {
        Self(graph().enter_owner(owner.graph_id()))
    }
}

impl Drop for ScopeGuard {
    #[inline(never)]
    fn drop(&mut self) {
        graph().leave_owner(self.0);
    }
}

/// Restores the owner, listener and update round of [`create_root`], and
/// disposes the new root if its body unwinds.
struct RootGuard {
    owner: Owner,
    previous: (r::SavedOwner, r::SavedOwner),
    wait: Option<bool>,
    dispose_on_drop: bool,
}

impl RootGuard {
    #[inline(never)]
    fn enter() -> Self {
        let id = r::new_root(Rust);
        let owner = Owner::of(graph(), id);
        let previous = r::enter_owner_untracked(Rust, id);
        let wait = r::begin_updates(Rust, true);
        Self {
            owner,
            previous,
            wait,
            dispose_on_drop: true,
        }
    }
}

impl Drop for RootGuard {
    #[inline(never)]
    fn drop(&mut self) {
        struct Leave((r::SavedOwner, r::SavedOwner));
        impl Drop for Leave {
            fn drop(&mut self) {
                r::leave_owner_untracked(Rust, self.0);
            }
        }
        {
            let _leave = Leave(self.previous);
            if let Some(wait) = self.wait {
                r::end_updates(Rust, wait);
            }
        }
        if self.dispose_on_drop {
            self.owner.dispose();
        }
    }
}

/// Runs `f` in a new owner under the current one (it sees its context; the
/// current owner does not dispose it): the owner, to dispose, and `f`'s
/// result.
pub fn create_root<R>(f: impl FnOnce() -> R) -> (Owner, R) {
    let mut guard = RootGuard::enter();
    let r = f();
    guard.dispose_on_drop = false;
    (guard.owner, r)
}

/// A value that is set once or bound: what element setters and props take
/// ([`IntoReactive`]).
pub enum Reactive<T> {
    /// A value set once (no binding).
    Static(T),
    /// A value read in a binding: a signal, a memo or a closure, run again
    /// when what it read changes.
    Bound(Rc<dyn Fn() -> T>),
}

impl<T: Clone> Clone for Reactive<T> {
    fn clone(&self) -> Self {
        match self {
            Self::Static(v) => Self::Static(v.clone()),
            Self::Bound(f) => Self::Bound(f.clone()),
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for Reactive<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Static(v) => f.debug_tuple("Static").field(v).finish(),
            Self::Bound(_) => f.write_str("Bound"),
        }
    }
}

impl<T: Clone> Reactive<T> {
    /// The value now (a bound one is read, subscribing the running
    /// computation).
    pub fn get(&self) -> T {
        match self {
            Self::Static(v) => v.clone(),
            Self::Bound(f) => f(),
        }
    }
}

impl<T: 'static> Reactive<T> {
    /// This value turned into another by `f` (static stays static).
    pub fn map<U: 'static>(self, f: impl Fn(T) -> U + 'static) -> Reactive<U> {
        match self {
            Self::Static(v) => Reactive::Static(f(v)),
            Self::Bound(g) => Reactive::Bound(Rc::new(move || f(g()))),
        }
    }
}

/// What can be a [`Reactive`] `T`: a value of a type that becomes a `T`
/// (set once), a [`Signal`], [`Memo`] or [`ReadSignal`] of `T`, or a
/// closure returning what becomes a `T` (bound).
pub trait IntoReactive<T> {
    /// As a [`Reactive`].
    fn into_reactive(self) -> Reactive<T>;
}

impl<T> IntoReactive<T> for Reactive<T> {
    fn into_reactive(self) -> Reactive<T> {
        self
    }
}

impl<T: 'static, U: Into<T>, F: Fn() -> U + 'static> IntoReactive<T> for F {
    fn into_reactive(self) -> Reactive<T> {
        Reactive::Bound(Rc::new(move || self().into()))
    }
}

macro_rules! bound_handles {
    ($($handle:ident),*) => {$(
        impl<T: Clone + 'static> IntoReactive<T> for $handle<T> {
            fn into_reactive(self) -> Reactive<T> {
                Reactive::Bound(Rc::new(move || self.get()))
            }
        }
    )*};
}

bound_handles!(Signal, Memo, ReadSignal);

/// Lets values of the types after the colon be passed as static values
/// where a setter or a builder takes `impl IntoReactive<Target>` (closures,
/// signals and memos of it are already taken): an app's own types, as
/// `nsh_core::static_reactive!(Tone: Tone);`. Each type converts with
/// `Target::from`.
#[macro_export]
macro_rules! static_reactive {
    ($target:ty: $($source:ty),* $(,)?) => {$(
        impl $crate::element::IntoReactive<$target> for $source {
            fn into_reactive(self) -> $crate::element::Reactive<$target> {
                $crate::element::Reactive::Static(<$target>::from(self))
            }
        }
    )*};
}

static_reactive!(bool: bool);
static_reactive!(f32: f32);
static_reactive!(f64: f64);
static_reactive!(u32: u32);
static_reactive!(i32: i32);
static_reactive!(usize: usize);
static_reactive!(u8: u8);
static_reactive!(u64: u64);
static_reactive!(u128: u128);
static_reactive!(i8: i8);
static_reactive!(i64: i64);
static_reactive!(i128: i128);
static_reactive!(isize: isize);
static_reactive!((u32, u32): (u32, u32));
static_reactive!(String: String);
static_reactive!(Vec<String>: Vec<String>);
static_reactive!(std::time::Duration: std::time::Duration);

impl IntoReactive<String> for &str {
    fn into_reactive(self) -> Reactive<String> {
        Reactive::Static(self.to_owned())
    }
}

/// As `&str`: what setters that took a `&str` were given (`&url`).
impl IntoReactive<String> for &String {
    fn into_reactive(self) -> Reactive<String> {
        Reactive::Static(self.clone())
    }
}
static_reactive!(super::SharedString: super::SharedString, String, &'static str, crate::FontFeatureSettings);

/// A string where an optional one goes (`.app_class("text-sm")`).
macro_rules! some_shared_string {
    ($($source:ty),*) => {$(
        impl IntoReactive<Option<super::SharedString>> for $source {
            fn into_reactive(self) -> Reactive<Option<super::SharedString>> {
                Reactive::Static(Some(self.into()))
            }
        }
    )*};
}

some_shared_string!(super::SharedString, String, &'static str);

impl<T: 'static> IntoReactive<Option<T>> for Option<T> {
    fn into_reactive(self) -> Reactive<Option<T>> {
        Reactive::Static(self)
    }
}

#[cfg(test)]
mod tests;
