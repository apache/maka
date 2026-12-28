//! The reactive graph: signals, memos, effects, owners and context, with
//! Solid 1.9's scheduling (`runUpdates`, the update and effect queues,
//! stale owners updated before their children).
//!
//! The graph is generic over a [`Host`]: what a value, a computation, an
//! equality, a cleanup and a context frame are, and how the graph is
//! reached. JS runs on it with QuickJS values and functions (`nsh-js`);
//! Rust components with Rust values and closures. Both share the algorithm
//! and its guarantees.
//!
//! Nodes live in an arena with generations; edges are two-way with back
//! indices, so unlinking is a swap-remove. Nothing here holds a reference
//! to the graph across a call into the host (a computation, an equality,
//! a cleanup, or freeing a value), which may re-enter the graph: every
//! function takes a [`Host`] handle and reaches the graph through it with
//! short borrows, and values leave their node before they are freed.

use std::rc::Rc;

/// No node (no listener, no owner).
pub const NONE: u32 = u32::MAX;
/// The owner of nodes made in a root that is never disposed: they are owned
/// by nothing.
pub const UNOWNED: u32 = u32::MAX - 1;
/// The current owner once the owner that was current is disposed while it
/// runs (a listener closing the view it belongs to, then going on): what is
/// made under it is disposed at once, since what it belongs to is gone. Its
/// slot is free to be reused, so the owner is never named by id again.
pub const DISPOSED: u32 = u32::MAX - 2;

/// Whether `owner` names a node (not [`NONE`], [`UNOWNED`] or
/// [`DISPOSED`]).
#[inline]
fn is_node(owner: u32) -> bool {
    owner < DISPOSED
}

/// Runs of computations in one flush before it counts as an infinite loop.
const MAX_RUNS: u64 = 1_000_000;

/// A node slot and the generation that occupies it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct SlotRef {
    id: u32,
    generation: u32,
}

impl SlotRef {
    #[inline]
    fn new(id: u32, generation: u32) -> Self {
        Self { id, generation }
    }
}

/// Propagation state of a computation node.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DirtyState {
    Clean,
    Stale,
    Pending,
}

/// Lifecycle state of an arena slot.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lifecycle {
    /// Active node (signal, memo, effect, or root).
    Live,
    /// Mid-disposal (`clean_node` running): not live, not yet owned by its handle.
    Disposing,
    /// Disposed computation kept alive solely for its external handle (retains last value).
    Disposed,
    /// Slot returned to the arena free list (`kind == Kind::Free`).
    Free,
}

/// What a node is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A value that is written.
    Signal,
    /// A value computed from others, cached.
    Memo,
    /// A render effect (runs as soon as possible, before user effects).
    Effect,
    /// A user effect (after the render effects).
    UserEffect,
    /// An owner that runs nothing.
    Root,
    /// A freed slot.
    Free,
}

/// When a signal or memo counts as changed.
#[derive(Debug)]
pub enum Equals<C> {
    /// The host's default ([`Host::same`]).
    Default,
    /// Always (every write notifies).
    Never,
    /// The same truthiness ([`Host::truthy`]): a condition.
    Truthiness,
    /// The host's comparison `C` ([`Host::custom_changed`]).
    Custom(C),
}

/// What a graph stores and runs, and how its functions reach it.
///
/// # Safety
///
/// [`Host::graph`] returns the graph this handle names, and the
/// implementation guarantees that the graph's functions are its only users
/// while they hold the reference (each borrow is short and ends before the
/// next call into the host).
pub unsafe trait Host: Copy + 'static {
    /// A signal's or memo's value. Owned: [`Host::dup`] makes another
    /// reference, [`Host::free`] releases one.
    type Value;
    /// A computation's function.
    type Func;
    /// A custom comparison ([`Equals::Custom`]).
    type Equals;
    /// A function run when its owner runs again or is disposed.
    type Cleanup;
    /// A context frame's content (its key and value); dropping it releases
    /// them.
    type Context;
    /// The host's own state, kept in the graph ([`Graph::data`]).
    type Data;

    /// The graph.
    ///
    /// # Safety
    ///
    /// The caller holds no other reference to the graph.
    unsafe fn graph<'a>(self) -> &'a mut Graph<Self>;
    /// The value of a node that has none (JS: `undefined`).
    fn empty() -> Self::Value;
    /// Another reference to `v`.
    fn dup(self, v: &Self::Value) -> Self::Value;
    /// Releases `v` (may re-enter the graph).
    fn free(self, v: Self::Value);
    /// Another reference to `f`.
    fn dup_func(self, f: &Self::Func) -> Self::Func;
    /// Releases `f`.
    fn free_func(self, f: Self::Func);
    /// Another reference to `e`.
    fn dup_equals(self, e: &Self::Equals) -> Self::Equals;
    /// Releases `e`.
    fn free_equals(self, e: Self::Equals);
    /// Runs computation `f` with its previous value (owned): its next
    /// value, or `None` when it failed (the host keeps the error).
    fn call(self, f: &Self::Func, prev: Self::Value) -> Option<Self::Value>;
    /// Whether `a` and `b` are the same under [`Equals::Default`] (runs no
    /// user code).
    fn same(self, a: &Self::Value, b: &Self::Value) -> bool;
    /// `v`'s truthiness, for [`Equals::Truthiness`] (runs no user code).
    fn truthy(self, v: &Self::Value) -> bool;
    /// Whether `next` counts as a change from `prev` (owned) under `e`.
    fn custom_changed(self, e: &Self::Equals, prev: Self::Value, next: &Self::Value) -> bool;
    /// Runs and releases cleanup `f`.
    fn run_cleanup(self, f: Self::Cleanup);
    /// Releases cleanup `f` without running it (a teardown).
    fn free_cleanup(self, f: Self::Cleanup);
    /// A flush ran away (an effect keeps changing what it reads): keep the
    /// error to report.
    fn runaway(self);
    /// Debug builds: where the running code wrote a signal (a JS stack
    /// frame), for [`warn_write`] when the writer gave none.
    fn write_site(self) -> Option<String> {
        None
    }
}

/// A context frame set by a provider, and the frame it shadows.
pub struct Frame<H: Host> {
    /// The frame it shadows.
    pub parent: Option<Rc<Frame<H>>>,
    /// Its key and value.
    pub data: H::Context,
}

struct Node<H: Host> {
    kind: Kind,
    /// Bumped when the slot is reused: handles of the old node go stale.
    generation: u32,
    state: DirtyState,
    value: H::Value,
    func: Option<H::Func>,
    equals: Equals<H::Equals>,
    /// The exec round of the last run (`None`: never ran).
    updated_at: Option<u64>,
    /// (source, its index in the source's observers)
    sources: Vec<(u32, u32)>,
    /// (observer, its index in the observer's sources)
    observers: Vec<(u32, u32)>,
    /// The owner (for a root, the one it was made under: context and
    /// `runTop` look through it, but it does not own the root).
    owner: u32,
    /// The owner's generation when the node was made under it. A root
    /// outlives the owner it was made under (that owner does not own it):
    /// once the owner is freed its slot may name another node, which the
    /// root must not take for its owner in `runTop` ([`Graph::owner_of`]).
    owner_generation: u32,
    /// For a signal, the effect that keeps writing it what the effect reads
    /// ([`Graph::set_copied_by`]), or [`NONE`]. Made under the signal's own
    /// owner, so it names no other node while the signal lives.
    copied_by: u32,
    /// Structural work to settle before this owner's computations start:
    /// a list moves or removes its cells before a row reads its data.
    prerequisite: Option<SlotRef>,
    owned: Vec<SlotRef>,
    cleanups: Vec<H::Cleanup>,
    context: Option<Rc<Frame<H>>>,
    /// Something outside the graph names the node (a JS object, a Rust
    /// handle): its slot is freed when that goes ([`Graph::drop_handle`]).
    handle: bool,
    /// Slot lifecycle (`Live` -> `Disposing` -> `Disposed`/`Free`).
    lifecycle: Lifecycle,
    /// Last run of this memo failed; orthogonal to `state` so upstream
    /// invalidation still propagates through it while direct reads retry.
    failed: bool,
    /// Monotonic run token of the latest started execution of this node.
    last_run: u64,
    /// Left dirty when runaway protection discarded its queue entry. The
    /// next write through one of its sources schedules it again. The bit is
    /// meaningful only for a dirty node; it is cleared when the node runs or
    /// is queued again.
    orphaned: bool,
    /// Some of what it reads is read for other props too ([`shared_reads`]).
    shares_reads: bool,
    /// Stopped until it is read ([`park`]).
    parked: bool,
}

impl<H: Host> Node<H> {
    fn new(kind: Kind, generation: u32) -> Self {
        debug_assert_ne!(kind, Kind::Free, "new nodes are allocated live");
        Node {
            kind,
            generation,
            state: DirtyState::Clean,
            value: H::empty(),
            func: None,
            equals: Equals::Default,
            updated_at: None,
            sources: Vec::new(),
            observers: Vec::new(),
            owner: NONE,
            owner_generation: 0,
            copied_by: NONE,
            prerequisite: None,
            owned: Vec::new(),
            cleanups: Vec::new(),
            context: None,
            handle: false,
            lifecycle: Lifecycle::Live,
            failed: false,
            last_run: 0,
            orphaned: false,
            shares_reads: false,
            parked: false,
        }
    }

    /// Resets a freed slot in place while keeping its link lists' buffers so
    /// steady-state reuse allocates nothing.
    fn reset(&mut self, kind: Kind, generation: u32) {
        debug_assert!(self.is_free(), "reusing a live slot");
        debug_assert!(self.cleanups.is_empty(), "a freed slot kept cleanups");
        let mut sources = std::mem::take(&mut self.sources);
        let mut observers = std::mem::take(&mut self.observers);
        let mut owned = std::mem::take(&mut self.owned);
        let mut cleanups = std::mem::take(&mut self.cleanups);
        reuse_list(&mut sources);
        reuse_list(&mut observers);
        reuse_list(&mut owned);
        reuse_list(&mut cleanups);
        *self = Self {
            sources,
            observers,
            owned,
            cleanups,
            ..Self::new(kind, generation)
        };
    }

    #[inline]
    fn is_computation(&self) -> bool {
        matches!(self.kind, Kind::Memo | Kind::Effect | Kind::UserEffect)
    }

    #[inline]
    fn is_live(&self) -> bool {
        self.lifecycle == Lifecycle::Live
    }

    #[inline]
    fn is_disposed(&self) -> bool {
        self.lifecycle != Lifecycle::Live
    }

    #[inline]
    fn is_free(&self) -> bool {
        self.lifecycle == Lifecycle::Free
    }
}

/// What a freed node held, released by [`Held::free`] once the graph is no
/// longer borrowed.
#[must_use]
pub struct Held<H: Host> {
    value: H::Value,
    func: Option<H::Func>,
    equals: Option<H::Equals>,
    cleanups: Vec<H::Cleanup>,
    context: Option<Rc<Frame<H>>>,
}

impl<H: Host> Held<H> {
    /// Releases what the node held.
    pub fn free(self, h: H) {
        h.free(self.value);
        if let Some(f) = self.func {
            h.free_func(f);
        }
        if let Some(e) = self.equals {
            h.free_equals(e);
        }
        for f in self.cleanups {
            h.free_cleanup(f);
        }
        drop(self.context);
    }
}

/// A computation that gives an input its text, for [`Graph::edited`].
#[derive(Clone, Copy, Debug)]
pub struct TextBinding {
    /// The computation.
    pub id: u32,
    /// Its generation.
    pub generation: u32,
}

impl TextBinding {
    #[inline]
    fn slot(&self) -> SlotRef {
        SlotRef::new(self.id, self.generation)
    }
}

/// A binding whose text the user typed over ([`Graph::edited`]).
struct Edit {
    /// The input, by the host's name.
    input: u32,
    binding: TextBinding,
    /// What it reads was written since the edit.
    written: bool,
}

/// The owner or listener that was current before a run
/// ([`Graph::enter_owner`]), with its generation and run token.
#[derive(Clone, Copy, Debug)]
pub struct SavedOwner {
    id: u32,
    generation: u32,
    last_run: u64,
}

/// The nodes and the scheduler's state.
pub struct Graph<H: Host> {
    nodes: Vec<Node<H>>,
    free: Vec<u32>,
    listener: u32,
    owner: u32,
    /// The innermost running computation ([`NONE`] outside any run,
    /// [`DISPOSED`] once it was disposed while it ran).
    running: u32,
    /// Solid's `Updates`: computations to run in this round (`None`: not
    /// in a round).
    updates: Option<Vec<u32>>,
    /// Solid's `Effects`.
    effects: Option<Vec<u32>>,
    /// Emptied `updates`/`effects` queues kept for the next round, so a
    /// round allocates no queue of its own ([`Graph::queue`]).
    spare: Vec<Vec<u32>>,
    /// The values kept for the cleanups running now, the innermost owner's
    /// last ([`clean_node`]): one stack, so an owner allocates no list.
    kept: Vec<SlotRef>,
    exec: u64,
    runs: u64,
    /// Monotonic per-run counter used to ignore superseded failure rollbacks.
    run_seq: u64,
    /// The generation a slot added at the end starts at: above every
    /// generation of the slots [`Graph::compact`] dropped, so a handle of a
    /// dropped node never names the node made in its place.
    floor: u32,
    /// Roots disposed with an owner other than the one they were made
    /// under, by that owner, each with its generation ([`dispose_with`]).
    companions: rustc_hash::FxHashMap<u32, Vec<SlotRef>>,
    /// The bindings of inputs that show what the user typed rather than what
    /// the binding gave ([`Graph::edited`]). An edit the app accepts leaves
    /// it, so it is nearly always empty, and holds a few at most: a write
    /// that changes nothing and a computation's run look at it only when it
    /// is not.
    edits: Vec<Edit>,
    /// Debug builds: the owners of the component bodies running (innermost
    /// last), for [`warn_write`].
    #[cfg(debug_assertions)]
    bodies: Vec<u32>,
    /// Debug builds: signals already warned about ([`warn_write`]).
    #[cfg(debug_assertions)]
    warned: rustc_hash::FxHashSet<(u32, u32)>,
    /// Debug builds: write sites already warned about ([`warn_write`]).
    #[cfg(debug_assertions)]
    warned_sites: rustc_hash::FxHashSet<(bool, String)>,
    /// Debug builds: where effects were made, with their generation
    /// ([`effect_at`]).
    #[cfg(debug_assertions)]
    effect_sites: rustc_hash::FxHashMap<u32, (u32, &'static std::panic::Location<'static>)>,
    /// Whether an event handler's batch ([`handler_batch`]) runs its body
    /// as the outermost round: [`flush`] may run what it queued so far.
    flushable: bool,
    /// The host's own state.
    pub data: H::Data,
}

impl<H: Host> Graph<H> {
    /// An empty graph with the host's state `data`.
    pub fn new(data: H::Data) -> Self {
        Graph {
            nodes: Vec::new(),
            free: Vec::new(),
            listener: NONE,
            owner: NONE,
            running: NONE,
            updates: None,
            effects: None,
            #[cfg(debug_assertions)]
            bodies: Vec::new(),
            #[cfg(debug_assertions)]
            warned: Default::default(),
            #[cfg(debug_assertions)]
            warned_sites: Default::default(),
            #[cfg(debug_assertions)]
            effect_sites: Default::default(),
            flushable: false,
            spare: Vec::new(),
            kept: Vec::new(),
            exec: 0,
            runs: 0,
            run_seq: 0,
            floor: 1,
            companions: rustc_hash::FxHashMap::default(),
            edits: Vec::new(),
            data,
        }
    }

    /// Slot `id`, if it lies within the arena. Because `alloc` enforces
    /// `self.nodes.len() <= DISPOSED as usize`, sentinel ids ([`NONE`],
    /// [`UNOWNED`], [`DISPOSED`]) and compacted ids fail in one bounds check.
    #[inline]
    fn slot(&self, id: u32) -> Option<&Node<H>> {
        self.nodes.get(id as usize)
    }

    #[inline]
    fn slot_mut(&mut self, id: u32) -> Option<&mut Node<H>> {
        self.nodes.get_mut(id as usize)
    }

    /// Whether `slot` still holds the same allocated node (including a
    /// `Disposed` computation retained for its handle).
    #[inline]
    fn has_slot(&self, slot: SlotRef) -> bool {
        self.slot(slot.id)
            .is_some_and(|n| !n.is_free() && n.generation == slot.generation)
    }

    /// Whether `slot` still holds the same live (not disposed) node.
    #[inline]
    fn is_live_slot(&self, slot: SlotRef) -> bool {
        self.slot(slot.id)
            .is_some_and(|n| n.is_live() && n.generation == slot.generation)
    }

    fn alloc(&mut self, kind: Kind) -> u32 {
        match self.free.pop() {
            Some(id) => {
                // Reset in place: the link lists keep their room, so a slot
                // reused by a node of the same shape allocates nothing.
                let n = &mut self.nodes[id as usize];
                let generation = n.generation.wrapping_add(1).max(1);
                n.reset(kind, generation);
                id
            }
            None => {
                assert!(self.nodes.len() < DISPOSED as usize, "reactive graph full");
                self.nodes.push(Node::new(kind, self.floor));
                (self.nodes.len() - 1) as u32
            }
        }
    }

    /// Gives back the slots a large tree used once it is gone: drops the
    /// free slots at the end of the arena, then lets the arena's spare
    /// room go. Freed slots are reused lowest first from then on, so those
    /// near the end empty out and go at the next compaction. Call when no
    /// round runs (the engine does when it is idle); a no-op otherwise.
    pub fn compact(&mut self) {
        if self.updates.is_some() || self.effects.is_some() || self.free.is_empty() {
            return;
        }
        while let Some(n) = self.nodes.last() {
            if !n.is_free() {
                break;
            }
            self.floor = self.floor.max(n.generation.wrapping_add(1).max(1));
            self.nodes.pop();
        }
        let len = self.nodes.len() as u32;
        self.free.retain(|&id| id < len);
        // `alloc` pops from the end: the lowest ids go first.
        self.free.sort_unstable_by(|a, b| b.cmp(a));
        shrink_spare(&mut self.nodes);
        shrink_spare(&mut self.free);
    }

    /// A new signal holding `value` (owned), compared by `equals`, named by
    /// a handle (freed with [`Graph::drop_handle`]).
    pub fn signal(&mut self, value: H::Value, equals: Equals<H::Equals>) -> u32 {
        let id = self.alloc(Kind::Signal);
        let n = &mut self.nodes[id as usize];
        let old = std::mem::replace(&mut n.value, value);
        n.equals = equals;
        n.handle = true;
        // A new node's value is empty: nothing to release.
        drop(old);
        id
    }

    /// A new signal holding `value` (owned), compared by `equals`, owned by
    /// the current owner: disposed with it (with no owner, it lives as long
    /// as the graph).
    pub fn owned_signal(&mut self, value: H::Value, equals: Equals<H::Equals>) -> u32 {
        // Snapshot the live owner before `alloc` so a freed/compacted owner
        // cannot panic OOB, alias `id == owner`, or leak children.
        let owner = self
            .slot(self.owner)
            .filter(|n| n.is_live())
            .map(|n| SlotRef::new(self.owner, n.generation));
        let id = self.alloc(Kind::Signal);
        let n = &mut self.nodes[id as usize];
        let child = SlotRef::new(id, n.generation);
        let old = std::mem::replace(&mut n.value, value);
        n.equals = equals;
        drop(old);
        if let Some(owner) = owner {
            n.owner = owner.id;
            n.owner_generation = owner.generation;
            self.nodes[owner.id as usize].owned.push(child);
        }
        id
    }

    /// Makes a computation running `func` under the current owner, with
    /// first value `value`; it has not run yet ([`update_computation`]).
    pub fn computation(&mut self, kind: Kind, func: H::Func, value: H::Value) -> u32 {
        let owner = self.slot(self.owner).filter(|n| n.is_live()).map(|n| {
            (
                SlotRef::new(self.owner, n.generation),
                n.context.clone(),
                n.prerequisite,
            )
        });
        let id = self.alloc(kind);
        let n = &mut self.nodes[id as usize];
        let child = SlotRef::new(id, n.generation);
        n.func = Some(func);
        let old = std::mem::replace(&mut n.value, value);
        drop(old);
        n.state = DirtyState::Stale;
        if let Some((owner, context, prerequisite)) = owner {
            n.owner = owner.id;
            n.owner_generation = owner.generation;
            n.context = context;
            n.prerequisite = prerequisite;
            self.nodes[owner.id as usize].owned.push(child);
        }
        id
    }

    /// A new root owner under the current owner (context passes through
    /// it; the current owner does not own it).
    pub fn root(&mut self) -> u32 {
        let current = self.owner;
        let live_parent = self.slot(current).filter(|n| n.is_live()).map(|n| {
            (
                SlotRef::new(current, n.generation),
                n.context.clone(),
                n.prerequisite,
            )
        });
        let id = self.alloc(Kind::Root);
        let n = &mut self.nodes[id as usize];
        if let Some((parent, context, prerequisite)) = live_parent {
            n.owner = parent.id;
            n.owner_generation = parent.generation;
            n.context = context;
            n.prerequisite = prerequisite;
        } else if current == UNOWNED {
            n.owner = UNOWNED;
        }
        id
    }

    /// Queued computations made under the current owner settle `memo` first.
    /// The list's memo lives outside its cells; nested lists inherit the
    /// outer cell's prerequisite before installing their own.
    pub(crate) fn prerequisite(&mut self, memo: u32) {
        let Some(node) = self.slot(memo).filter(|n| n.is_live()) else {
            return;
        };
        let prerequisite = SlotRef::new(memo, node.generation);
        let owner = self.owner;
        if let Some(node) = self.slot_mut(owner).filter(|n| n.is_live()) {
            node.prerequisite = Some(prerequisite);
        }
    }

    /// The context frames owner `owner` sees, innermost first (none for
    /// [`NONE`], [`UNOWNED`] and [`DISPOSED`]).
    pub fn context_of(&self, owner: u32) -> Option<Rc<Frame<H>>> {
        self.slot(owner).and_then(|n| n.context.clone())
    }

    /// The context frames the current owner sees, innermost first.
    pub fn context(&self) -> Option<Rc<Frame<H>>> {
        self.context_of(self.owner)
    }

    /// Sets a context frame on the current owner: it and what is made under
    /// it from now on see `data`. Returns the frame it replaced, to drop
    /// once the graph is no longer borrowed (`None` without an owner, and
    /// `data` comes back).
    pub fn provide(&mut self, data: H::Context) -> Result<Option<Rc<Frame<H>>>, H::Context> {
        let Some(n) = self.slot_mut(self.owner).filter(|n| n.is_live()) else {
            return Err(data);
        };
        let parent = n.context.clone();
        let frame = Rc::new(Frame { parent, data });
        Ok(n.context.replace(frame))
    }

    /// Whether handle (`id`, `generation`) still names its node; `mask`
    /// keeps the bits of the generation a handle holds.
    pub fn live(&self, id: u32, generation: u32, mask: u32) -> bool {
        self.slot(id)
            .is_some_and(|n| !n.is_free() && n.generation & mask == generation & mask)
    }

    /// The slots in use and all slots (freed ones are reused).
    pub fn slots(&self) -> (usize, usize) {
        (self.nodes.len() - self.free.len(), self.nodes.len())
    }

    /// Node `id`'s generation (for a handle), or `0` once its slot was compacted.
    pub fn generation(&self, id: u32) -> u32 {
        self.slot(id).map_or(0, |n| n.generation)
    }

    /// The owner of node `id`, or [`NONE`] once `id` or the owner slot it
    /// named was freed, compacted, or reused by another generation.
    pub fn parent(&self, id: u32) -> u32 {
        self.owner_of(id)
    }

    /// Node `id`'s owner for `runTop`, or [`NONE`] once the slot it named
    /// was freed (a root whose owner went: the slot may name another node
    /// now, maybe one under the root itself, which would close the walk up
    /// the owners into a loop).
    fn owner_of(&self, id: u32) -> u32 {
        let Some(n) = self.slot(id).filter(|n| !n.is_free()) else {
            return NONE;
        };
        let owner = n.owner;
        if !is_node(owner) {
            return owner;
        }
        if self.has_slot(SlotRef::new(owner, n.owner_generation)) {
            owner
        } else {
            NONE
        }
    }

    /// Node `id`'s kind.
    pub fn kind(&self, id: u32) -> Kind {
        self.slot(id).map_or(Kind::Free, |n| n.kind)
    }

    /// Whether node `id` was disposed.
    pub fn disposed(&self, id: u32) -> bool {
        self.slot(id).is_none_or(Node::is_disposed)
    }

    /// Whether computation `id` is to run again before its value is
    /// current (what it reads changed, here or upstream).
    pub(crate) fn outdated(&self, id: u32) -> bool {
        self.slot(id).is_some_and(|n| n.state != DirtyState::Clean)
    }

    /// Whether `id` is a live memo that needs updating before its value is
    /// read (stale, pending, or failed on its last run).
    #[inline]
    pub(crate) fn needs_update(&self, id: u32) -> bool {
        self.slot(id).is_some_and(|n| {
            n.kind == Kind::Memo && n.is_live() && (n.state != DirtyState::Clean || n.failed)
        })
    }

    /// Node `id`'s generation when it has observers to notify after a write.
    #[inline]
    pub(crate) fn observed_generation(&self, id: u32) -> Option<u32> {
        let n = self.slot(id)?;
        (!n.observers.is_empty()).then_some(n.generation)
    }

    /// Node `id`'s value (untracked; a disposed memo keeps its last one).
    pub fn value(&self, id: u32) -> &H::Value {
        &self.nodes[id as usize].value
    }

    pub(crate) fn value_mut(&mut self, id: u32) -> &mut H::Value {
        &mut self.nodes[id as usize].value
    }

    /// Replaces node `id`'s value with `value`, without notifying: the old
    /// one, to change and write back ([`write`]).
    pub fn replace_value(&mut self, id: u32, value: H::Value) -> H::Value {
        match self.slot_mut(id) {
            Some(n) if !n.is_free() => std::mem::replace(&mut n.value, value),
            _ => value,
        }
    }

    /// Node `id`'s function, if it has one.
    #[doc(hidden)]
    pub fn func(&self, id: u32) -> Option<&H::Func> {
        self.slot(id)?.func.as_ref()
    }

    /// Node `id`'s custom comparison, if it has one.
    pub fn custom_equals(&self, id: u32) -> Option<&H::Equals> {
        match &self.slot(id)?.equals {
            Equals::Custom(e) => Some(e),
            _ => None,
        }
    }

    /// Node `id`'s comparison.
    pub fn set_equals(&mut self, id: u32, equals: Equals<H::Equals>) -> Equals<H::Equals> {
        match self.slot_mut(id) {
            Some(n) if !n.is_free() => std::mem::replace(&mut n.equals, equals),
            _ => equals,
        }
    }

    /// Marks node `id` as named by a handle.
    pub fn set_handle(&mut self, id: u32) {
        if let Some(n) = self.slot_mut(id)
            && !n.is_free()
        {
            n.handle = true;
        }
    }

    /// Whether node `id`'s handle owns what the node holds: it is freed with
    /// the handle ([`Self::drop_handle`]), as a signal, a parked memo
    /// ([`park`]) or a disposed computation is. Any other live computation
    /// belongs to its owner and outlives its handle, so what it holds is not
    /// the handle's (a garbage collector must not count it among the
    /// handle's children); so does one being disposed, until that ends
    /// ([`dispose`] frees it then).
    pub fn held_by_handle(&self, id: u32) -> bool {
        self.slot(id).is_some_and(|n| match n.lifecycle {
            Lifecycle::Live => n.kind == Kind::Signal || n.parked,
            Lifecycle::Disposed => true,
            Lifecycle::Disposing | Lifecycle::Free => false,
        })
    }

    /// The handle of node `id` went: what it owns ([`Self::held_by_handle`])
    /// is freed now (what the node held comes back, to free once the graph is
    /// no longer borrowed).
    pub fn drop_handle(&mut self, id: u32) -> Option<Held<H>> {
        let n = self.slot_mut(id)?;
        if n.is_free() || !n.handle {
            return None;
        }
        n.handle = false;
        if self.held_by_handle(id) {
            self.unlink_observers(id);
            Some(self.release(id))
        } else {
            None
        }
    }

    /// The current owner.
    pub fn owner(&self) -> u32 {
        self.owner
    }

    /// Sets the current owner; returns the previous one.
    pub fn set_owner(&mut self, owner: u32) -> u32 {
        std::mem::replace(&mut self.owner, owner)
    }

    /// Makes `owner` current for a run (or [`NONE`] if `owner` names a dead
    /// slot, so reusing that slot inside the run cannot adopt later children);
    /// returns the previous owner, to put back with [`Self::leave_owner`].
    pub fn enter_owner(&mut self, owner: u32) -> SavedOwner {
        let next = if !is_node(owner) || self.is_live_owner(owner) {
            owner
        } else {
            NONE
        };
        let previous = std::mem::replace(&mut self.owner, next);
        self.save(previous)
    }

    /// Puts back the owner [`Self::enter_owner`] saved: [`DISPOSED`] if it
    /// was disposed meanwhile (its slot may name another node now).
    pub fn leave_owner(&mut self, saved: SavedOwner) {
        self.owner = self.kept(saved, DISPOSED);
    }

    /// `id` with its generation and run token, to tell after a run whether
    /// its slot still holds that same execution ([`Self::kept`]).
    fn save(&self, id: u32) -> SavedOwner {
        let (generation, last_run) = self.slot(id).map_or((0, 0), |n| (n.generation, n.last_run));
        SavedOwner {
            id,
            generation,
            last_run,
        }
    }

    /// The node `saved` names, or `gone` if it was disposed or superseded by
    /// a newer run since it was saved.
    fn kept(&self, saved: SavedOwner, gone: u32) -> u32 {
        if !is_node(saved.id) {
            return saved.id;
        }
        match self.slot(saved.id) {
            Some(n)
                if n.is_live()
                    && n.generation == saved.generation
                    && n.last_run == saved.last_run =>
            {
                saved.id
            }
            _ => gone,
        }
    }

    /// The current listener (what reads track into).
    pub fn listener(&self) -> u32 {
        self.listener
    }

    /// Sets the current listener; returns the previous one.
    pub fn set_listener(&mut self, listener: u32) -> u32 {
        std::mem::replace(&mut self.listener, listener)
    }

    /// Makes `listener` current for a run; returns the previous listener,
    /// to put back with [`Self::leave_listener`].
    fn enter_listener(&mut self, listener: u32) -> SavedOwner {
        let previous = std::mem::replace(&mut self.listener, listener);
        self.save(previous)
    }

    /// Puts back the listener [`Self::enter_listener`] saved: [`NONE`] if
    /// it was disposed meanwhile. Its slot may hold another computation by
    /// then, which the rest of the disposed one's run would track into.
    fn leave_listener(&mut self, saved: SavedOwner) {
        self.listener = self.kept(saved, NONE);
    }

    /// Makes `id` the running computation; returns the previous one with its
    /// generation, to put back with [`Self::leave_running`].
    #[inline]
    fn enter_running(&mut self, id: u32) -> SlotRef {
        let previous = std::mem::replace(&mut self.running, id);
        let generation = self.slot(previous).map_or(0, |n| n.generation);
        SlotRef::new(previous, generation)
    }

    /// Puts back the running computation [`Self::enter_running`] saved:
    /// [`DISPOSED`] if it was disposed meanwhile.
    #[inline]
    fn leave_running(&mut self, saved: SlotRef) {
        self.running = if !is_node(saved.id) || self.is_live_slot(saved) {
            saved.id
        } else {
            DISPOSED
        };
    }

    /// Whether the innermost running computation was disposed while it ran.
    #[inline]
    pub(crate) fn running_disposed(&self) -> bool {
        self.running == DISPOSED
    }

    /// Whether a live owner owns what runs now.
    pub fn has_owner(&self) -> bool {
        self.is_live_owner(self.owner)
    }

    /// Whether node `id` is a live owner (not disposed).
    pub fn is_live_owner(&self, id: u32) -> bool {
        self.slot(id).is_some_and(Node::is_live)
    }

    /// Adds cleanup `f` to the current owner; gives it back without one
    /// (and under [`DISPOSED`], where the host runs it at once).
    pub fn on_cleanup(&mut self, f: H::Cleanup) -> Result<(), H::Cleanup> {
        let Some(n) = self.slot_mut(self.owner).filter(|n| n.is_live()) else {
            return Err(f);
        };
        n.cleanups.push(f);
        Ok(())
    }

    /// Removes from owner `id` the first cleanup `matches` accepts, which
    /// then never runs: what it was to undo ended by itself.
    pub fn remove_cleanup(
        &mut self,
        id: u32,
        matches: impl Fn(&H::Cleanup) -> bool,
    ) -> Option<H::Cleanup> {
        let cleanups = &mut self.slot_mut(id)?.cleanups;
        let at = cleanups.iter().position(matches)?;
        Some(cleanups.remove(at))
    }

    /// The number of cleanups node `id` holds.
    #[cfg(test)]
    pub(crate) fn cleanup_count(&self, id: u32) -> usize {
        self.slot(id).map_or(0, |n| n.cleanups.len())
    }

    /// Whether a round is running (its end reports errors).
    pub fn in_round(&self) -> bool {
        self.updates.is_some()
    }

    /// Whether effects are being collected (a new user effect waits for
    /// them).
    pub fn collecting_effects(&self) -> bool {
        self.effects.is_some()
    }

    /// A round ended: the runaway count starts over.
    pub fn reset_runs(&mut self) {
        // A write made while the aborted round unwound can dirty another
        // computation after protection has already fired. Mark what is still
        // dirty once the round is over so those writes are recoverable too.
        if self.runs > MAX_RUNS {
            for n in &mut self.nodes {
                if n.is_computation() && n.is_live() && n.state != DirtyState::Clean {
                    n.orphaned = true;
                }
            }
        }
        self.runs = 0;
    }

    /// Queues user effect `id` after the render effects of the round.
    pub fn queue_effect(&mut self, id: u32) {
        match &mut self.effects {
            Some(q) => q.push(id),
            None => {
                let mut q = self.queue();
                q.push(id);
                self.effects = Some(q);
            }
        }
    }

    fn queue_update(&mut self, id: u32) {
        match &mut self.updates {
            Some(q) => q.push(id),
            None => {
                let mut q = self.queue();
                q.push(id);
                self.updates = Some(q);
            }
        }
    }

    /// An empty queue, from the spare ones when there is one.
    #[inline]
    fn queue(&mut self) -> Vec<u32> {
        self.spare.pop().unwrap_or_default()
    }

    /// Keeps queue `q` for a later round, unless it is large (a burst
    /// should not pin its room) or enough are kept already.
    ///
    /// `MAX_QUEUE` sits above the queue one write to a signal with a
    /// thousand observers fills, so steady fan-out reuses its queue instead
    /// of freeing and regrowing it on every write.
    #[inline]
    fn recycle(&mut self, q: Option<Vec<u32>>) {
        const MAX_QUEUE: usize = 4096;
        const MAX_SPARE: usize = 8;
        if let Some(mut q) = q
            && q.capacity() != 0
            && q.capacity() <= MAX_QUEUE
            && self.spare.len() < MAX_SPARE
        {
            q.clear();
            self.spare.push(q);
        }
    }

    /// Opens a new, empty `updates` queue, keeping the one it replaces.
    fn open_updates(&mut self) {
        let q = self.queue();
        let old = self.updates.replace(q);
        self.recycle(old);
    }

    /// Opens a new, empty `effects` queue, keeping the one it replaces.
    fn open_effects(&mut self) {
        let q = self.queue();
        let old = self.effects.replace(q);
        self.recycle(old);
    }

    /// Puts back the `updates` phase a nested round took
    /// (`run_top`, [`read`]), keeping the queue that round left.
    fn restore_updates(&mut self, saved: Option<Vec<u32>>) {
        let inner = std::mem::replace(&mut self.updates, saved);
        self.recycle(inner);
    }

    fn track(&mut self, id: u32) {
        let l = self.listener;
        if !is_node(l) {
            return;
        }
        // Only a live computation takes sources: it unlinks them before its
        // slot is freed (when it runs again or is disposed). One disposed
        // during its own run stays the listener until the run returns; one
        // disposed in a nested run is not put back (`leave_listener`), as
        // its slot may hold another node by then.
        let Some(n) = self.slot(l) else {
            return;
        };
        if !n.is_live() || !n.is_computation() {
            return;
        }
        // Repeated reads of the same source make one edge.
        if n.sources.last().is_some_and(|&(s, _)| s == id) {
            return;
        }
        let back = n.sources.len() as u32;
        let slot = self.nodes[id as usize].observers.len() as u32;
        self.nodes[l as usize].sources.push((id, slot));
        self.nodes[id as usize].observers.push((l, back));
    }

    fn unlink_sources(&mut self, id: u32) {
        while let Some((src, slot)) = self.nodes[id as usize].sources.pop() {
            let obs = &mut self.nodes[src as usize].observers;
            let Some(last) = obs.pop() else { continue };
            if (slot as usize) < obs.len() {
                obs[slot as usize] = last;
                self.nodes[last.0 as usize].sources[last.1 as usize].1 = slot;
            }
        }
    }

    #[inline]
    fn unlink_observers(&mut self, id: u32) {
        while let Some((o, slot)) = self.nodes[id as usize].observers.pop() {
            let srcs = &mut self.nodes[o as usize].sources;
            let Some(last) = srcs.pop() else { continue };
            if (slot as usize) < srcs.len() {
                srcs[slot as usize] = last;
                self.nodes[last.0 as usize].observers[last.1 as usize].1 = slot;
            }
        }
    }

    /// Frees slot `id`: what it held, to be freed by the caller once no
    /// borrow of the graph is live.
    fn release(&mut self, id: u32) -> Held<H> {
        let n = &mut self.nodes[id as usize];
        let cleanups = if n.cleanups.is_empty() {
            Vec::new()
        } else {
            std::mem::take(&mut n.cleanups)
        };
        let held = Held {
            value: std::mem::replace(&mut n.value, H::empty()),
            func: n.func.take(),
            equals: match std::mem::replace(&mut n.equals, Equals::Default) {
                Equals::Custom(e) => Some(e),
                _ => None,
            },
            cleanups,
            context: n.context.take(),
        };
        self.free_slot(id);
        held
    }

    /// Gives slot `id`, which holds nothing any more, back to the arena.
    #[inline]
    fn free_slot(&mut self, id: u32) {
        let n = &mut self.nodes[id as usize];
        n.kind = Kind::Free;
        n.handle = false;
        n.lifecycle = Lifecycle::Free;
        n.state = DirtyState::Clean;
        n.orphaned = false;
        if !self.companions.is_empty() {
            self.companions.remove(&id);
        }
        self.free.push(id);
    }

    /// Solid's `markDownstream`.
    fn mark_downstream(&mut self, id: u32) {
        if self.slot(id).is_none() {
            return;
        }
        let mut i = 0;
        while i < self.nodes[id as usize].observers.len() {
            let o = self.nodes[id as usize].observers[i].0;
            i += 1;
            let n = &self.nodes[o as usize];
            if n.is_disposed() {
                continue;
            }
            let clean = n.state == DirtyState::Clean;
            let orphaned = !clean && n.orphaned;
            let kind = n.kind;
            let observed = !n.observers.is_empty();
            if clean || orphaned {
                if clean {
                    self.nodes[o as usize].state = DirtyState::Pending;
                }
                if kind == Kind::Memo {
                    self.queue_update(o);
                } else {
                    self.queue_effect(o);
                }
                if orphaned {
                    self.nodes[o as usize].orphaned = false;
                }
                if observed {
                    self.mark_downstream(o);
                }
            }
        }
    }

    /// Frees every value the graph holds, for a teardown (no host code runs
    /// from here on but releasing).
    pub fn free_all(&mut self, h: H) {
        for n in &mut self.nodes {
            if n.is_free() {
                continue;
            }
            h.free(std::mem::replace(&mut n.value, H::empty()));
            if let Some(f) = n.func.take() {
                h.free_func(f);
            }
            if let Equals::Custom(e) = std::mem::replace(&mut n.equals, Equals::Default) {
                h.free_equals(e);
            }
            for f in n.cleanups.drain(..) {
                h.free_cleanup(f);
            }
            n.context = None;
            n.kind = Kind::Free;
            n.handle = false;
            n.lifecycle = Lifecycle::Free;
            n.state = DirtyState::Clean;
            n.orphaned = false;
        }
        self.companions.clear();
        self.edits.clear();
    }

    /// Makes live root `root` go with live owner `owner` ([`dispose_with`]).
    fn add_companion(&mut self, root: u32, owner: u32) {
        if !self.is_live_owner(root) || !self.is_live_owner(owner) || root == owner {
            return;
        }
        let entry = SlotRef::new(root, self.nodes[root as usize].generation);
        let list = self.companions.entry(owner).or_default();
        // Those that went on their own are dropped as the list grows.
        if list.len() == list.capacity() {
            let nodes = &self.nodes;
            list.retain(|entry| {
                nodes
                    .get(entry.id as usize)
                    .is_some_and(|n| n.is_live() && n.generation == entry.generation)
            });
        }
        list.push(entry);
    }

    /// The user typed into `input`, over the text its `bindings` give. A
    /// write that leaves a value as it was runs nothing again, so the graph
    /// alone would never tell the input to go back to that text. From now on
    /// it does ([`Self::take_rewritten`]) once something a binding reads is
    /// written, whatever is written, or the binding runs again and gives the
    /// same text. A run that gives another one ends the watch: that text
    /// goes to the input as any change does.
    ///
    /// An input nothing is written for keeps what the user typed: the app may
    /// take the edit later, or never.
    pub fn edited(&mut self, input: u32, bindings: &[TextBinding]) {
        // What was written before this edit was written without it: the
        // watch of the edit before starts over. Those of bindings that went
        // go too.
        let mut edits = std::mem::take(&mut self.edits);
        edits.retain(|e| e.input != input && self.is_live_slot(e.binding.slot()));
        let answered = bindings.iter().filter(|b| self.is_answered(b));
        edits.extend(answered.map(|&binding| Edit {
            input,
            binding,
            written: false,
        }));
        self.edits = edits;
    }

    /// Whether a write can be told to be for the text of `binding`: not when
    /// it reads nothing, nor when it reads for other props too
    /// ([`shared_reads`]). What the user typed is then left as it is.
    fn is_answered(&self, binding: &TextBinding) -> bool {
        self.is_live_slot(binding.slot())
            && self
                .slot(binding.id)
                .is_some_and(|n| !n.sources.is_empty() && !n.shares_reads)
    }

    /// `binding` gives `input` its text in place of one that went, as a
    /// spread makes the binding again on each of its runs. An edit over the
    /// old one's text is over the new one's when that is the `same`; another
    /// text has replaced what the user typed.
    pub fn rebound(&mut self, input: u32, binding: TextBinding, same: bool) {
        if self.edits.is_empty() {
            return;
        }
        let answered = self.is_answered(&binding);
        let mut edits = std::mem::take(&mut self.edits);
        edits.retain_mut(|e| {
            if e.input != input || self.is_live_slot(e.binding.slot()) {
                return true;
            }
            e.binding = binding;
            same && (e.written || answered)
        });
        self.edits = edits;
    }

    /// Whether `binding` still gives a text.
    pub fn is_bound(&self, binding: TextBinding) -> bool {
        self.is_live_slot(binding.slot())
    }

    /// Computation `slot`, which was to run again, goes before it did (the
    /// spread that owns it runs again first): what it reads was written all
    /// the same.
    #[cold]
    fn gone_unrun(&mut self, slot: SlotRef) {
        let Some(i) = self.edits.iter().position(|e| e.binding.slot() == slot) else {
            return;
        };
        if self.reads(slot.id, |_, n| n.state == DirtyState::Stale) {
            self.edits[i].written = true;
        }
    }

    /// Whether some input is watched ([`Self::edited`]).
    pub fn has_edits(&self) -> bool {
        !self.edits.is_empty()
    }

    /// Whether [`Self::take_rewritten`] has inputs to give.
    pub fn has_rewritten(&self) -> bool {
        self.edits.iter().any(|e| e.written)
    }

    /// The inputs that go back from what the user typed to what their
    /// bindings give ([`Self::edited`]), each with its binding. Each is given
    /// once.
    pub fn take_rewritten(&mut self) -> Vec<(u32, TextBinding)> {
        if !self.has_rewritten() {
            return Vec::new();
        }
        let (written, waiting): (Vec<_>, _) = std::mem::take(&mut self.edits)
            .into_iter()
            .partition(|e| e.written);
        self.edits = waiting;
        written
            .into_iter()
            .filter(|e| self.is_live_slot(e.binding.slot()))
            .map(|e| (e.input, e.binding))
            .collect()
    }

    /// Effect `effect` writes signal `id` what it reads, whenever that
    /// changes: a component's own signal of a prop its parent bound. What
    /// reads the signal reads, through it, what the effect reads.
    pub(crate) fn set_copied_by(&mut self, id: u32, effect: u32) {
        if let Some(n) = self.slot_mut(id)
            && !n.is_free()
        {
            n.copied_by = effect;
        }
    }

    /// Whether `is` holds for computation `from` or for a node it reads,
    /// directly or through what it reads. A computation that reads for other
    /// props too ([`shared_reads`]) is not looked at, nor what it reads.
    fn reads(&self, from: u32, is: impl Fn(u32, &Node<H>) -> bool) -> bool {
        let mut seen = rustc_hash::FxHashSet::default();
        let mut stack = vec![from];
        while let Some(at) = stack.pop() {
            let Some(n) = self.slot(at) else {
                continue;
            };
            if n.shares_reads {
                continue;
            }
            if is(at, n) {
                return true;
            }
            for &(source, _) in &n.sources {
                let Some(s) = self.slot(source) else {
                    continue;
                };
                let through = if s.is_computation() {
                    source
                } else if is(source, s) {
                    return true;
                } else {
                    s.copied_by
                };
                if is_node(through) && seen.insert(through) {
                    stack.push(through);
                }
            }
        }
        false
    }
}

/// Empties a freed slot's list for its next node, letting a large room go
/// (one huge former node should not pin it in a slot reused by small ones).
fn reuse_list<T>(v: &mut Vec<T>) {
    const KEEP: usize = 64;
    v.clear();
    if v.capacity() > KEEP {
        v.shrink_to(KEEP);
    }
}

/// Lets `v`'s room go when it is more than twice what it holds (and more
/// than a small arena's), keeping a quarter more for growth.
fn shrink_spare<T>(v: &mut Vec<T>) {
    const SMALL: usize = 1024;
    if v.capacity() > SMALL && v.capacity() > 2 * v.len() {
        v.shrink_to((v.len() + v.len() / 4).max(SMALL));
    }
}

/// The graph of `h`, for one short borrow.
#[inline]
fn g<'a, H: Host>(h: H) -> &'a mut Graph<H> {
    // SAFETY: every borrow in this module is short and ends before the next
    // call into the host, as `Host`'s contract requires.
    unsafe { h.graph() }
}

/// Solid's `runUpdates`: runs `f`, then the queued computations and
/// effects (unless a round is running already: they join it). `init` (a
/// root, `runWithOwner`): what `f` makes runs at once rather than queued;
/// only effects wait for the end.
pub fn run_updates<H: Host, R>(h: H, init: bool, f: impl FnOnce() -> R) -> R {
    let Some(wait) = begin_updates(h, init) else {
        return f();
    };
    let r = f();
    end_updates(h, wait);
    r
}

/// The start of a [`run_updates`] round, out of line so the generic
/// function is little more than its closure (one per closure, hundreds in
/// all): `None` inside a running round, else whether the effects wait for
/// an outer round.
#[inline(never)]
pub(crate) fn begin_updates<H: Host>(h: H, init: bool) -> Option<bool> {
    let graph = g(h);
    if graph.updates.is_some() {
        return None;
    }
    if !init {
        graph.open_updates();
    }
    let wait = if graph.effects.is_some() {
        true
    } else {
        graph.open_effects();
        false
    };
    graph.exec += 1;
    Some(wait)
}

/// The end of a [`run_updates`] round.
#[inline(never)]
pub(crate) fn end_updates<H: Host>(h: H, wait: bool) {
    complete_updates(h, wait);
    if !wait {
        // The round ended: the runaway count starts over. The JS host also
        // resets it when a call returns; Rust components make no such call.
        g(h).reset_runs();
    }
}

/// Solid's `completeUpdates`. Solid runs the effects in a new round, whose
/// end runs the effects that round queued, and so on: here that recursion
/// is a loop (the same order), so an effect that keeps changing what it
/// reads ends in the runaway error, not in a stack overflow.
fn complete_updates<H: Host>(h: H, wait: bool) {
    run_queued_updates(h);
    if wait {
        return;
    }
    loop {
        let graph = g(h);
        let effects = graph.effects.take().unwrap_or_default();
        if effects.is_empty() {
            graph.recycle(Some(effects));
            break;
        }
        // `run_updates(false, || run_effects(..))` at the end of a round:
        // no round runs, and the effects were taken.
        graph.open_updates();
        graph.open_effects();
        graph.exec += 1;
        run_effects(h, &effects);
        g(h).recycle(Some(effects));
        run_queued_updates(h);
    }
}

/// Runs the computations queued in the round, and ends it.
fn run_queued_updates<H: Host>(h: H) {
    let mut i = 0;
    while let Some(next) = g(h).updates.as_ref().and_then(|q| q.get(i).copied()) {
        i += 1;
        if !count_run(h) {
            break;
        }
        run_queued(h, next);
    }
    let graph = g(h);
    let q = graph.updates.take();
    graph.recycle(q);
}

/// Counts a run; false (with an error) once a flush runs away.
fn count_run<H: Host>(h: H) -> bool {
    let graph = g(h);
    graph.runs += 1;
    if graph.runs <= MAX_RUNS {
        return true;
    }
    graph.open_updates();
    // Keep collecting effects: `effects` is also how a nested memo read
    // knows that an outer round exists. If it became `None`, that read would
    // end as the outermost round, reset `runs`, and let the aborted flush
    // resume. Effects made after the abort run at once instead of joining a
    // queue this round discards.
    graph.open_effects();
    if graph.runs == MAX_RUNS + 1 {
        h.runaway();
    }
    false
}

/// Solid's `runEffects` with user effects after the render effects.
fn run_effects<H: Host>(h: H, effects: &[u32]) {
    for user in [false, true] {
        for &e in effects {
            let kind = g(h).kind(e);
            if (kind == Kind::UserEffect) == user && count_run(h) {
                run_queued(h, e);
            }
        }
    }
}

/// Settles list structure before queued work, not on direct memo updates.
/// A running handler or effect may remove its own row and still read its
/// memos before the queued structural update retires it.
fn run_queued<H: Host>(h: H, id: u32) {
    let graph = g(h);
    let Some(node) = graph.slot(id) else {
        return;
    };
    if node.state == DirtyState::Clean || !node.is_live() || !node.is_computation() {
        return;
    }
    if let Some(before) = node.prerequisite {
        let slot = SlotRef::new(id, node.generation);
        let last_run = node.last_run;
        settle_prerequisite(h, before);
        let graph = g(h);
        // Settling structure may retire/reuse this slot or run it already.
        if !graph.is_live_slot(slot) || graph.nodes[id as usize].last_run != last_run {
            return;
        }
    }
    run_top(h, id);
}

/// Solid's `runTop`: updates the node, its stale owners first.
fn run_top<H: Host>(h: H, id: u32) {
    let graph = g(h);
    let Some(node) = graph.slot(id) else {
        return;
    };
    if node.state == DirtyState::Clean || !node.is_live() || !node.is_computation() {
        return;
    }
    if node.state == DirtyState::Pending {
        return look_upstream(h, id, NONE);
    }
    let exec = graph.exec;
    // Owners needing an update run outermost first, then the node itself.
    // Usually none needs one, and the empty list allocates nothing.
    let mut ancestors = Vec::new();
    let mut at = graph.owner_of(id);
    while is_node(at) {
        let Some(n) = graph.slot(at) else {
            break;
        };
        if n.updated_at.is_some_and(|t| t >= exec) {
            break;
        }
        if n.state != DirtyState::Clean && n.is_computation() {
            ancestors.push(at);
        }
        at = graph.owner_of(at);
    }
    for node in ancestors.into_iter().rev().chain(std::iter::once(id)) {
        let Some(n) = g(h).slot(node) else {
            continue;
        };
        // A parked one waits for a read, also when it was queued before.
        if !n.is_live() || n.parked {
            continue;
        }
        if n.state == DirtyState::Stale {
            update_computation(h, node);
        } else if n.state == DirtyState::Pending {
            let updates = g(h).updates.take();
            run_updates(h, false, || look_upstream(h, node, id));
            g(h).restore_updates(updates);
        }
    }
}

/// Solid's `lookUpstream`: brings the stale memos `id` reads up to date.
fn look_upstream<H: Host>(h: H, id: u32, ignore: u32) {
    let Some(n) = g(h).slot_mut(id) else {
        return;
    };
    if n.is_free() {
        return;
    }
    n.state = DirtyState::Clean;
    n.orphaned = false;
    let slot = SlotRef::new(id, n.generation);
    let mut i = 0;
    loop {
        let graph = g(h);
        // A source's run let the node go (its slot may hold another).
        if !graph.has_slot(slot) {
            break;
        }
        let Some(&(source, _)) = graph.nodes[id as usize].sources.get(i) else {
            break;
        };
        i += 1;
        let Some(s) = graph.slot(source) else {
            continue;
        };
        if s.kind != Kind::Memo {
            continue;
        }
        if s.state == DirtyState::Stale {
            if source != ignore && s.updated_at.is_none_or(|t| t < graph.exec) {
                run_top(h, source);
            }
        } else if s.state == DirtyState::Pending {
            look_upstream(h, source, ignore);
        }
    }
}

/// Solid's `updateComputation`: cleans the node and runs it again.
pub fn update_computation<H: Host>(h: H, id: u32) {
    let slot = {
        let Some(n) = g(h).slot_mut(id) else {
            return;
        };
        if !n.is_live() {
            return;
        }
        let slot = SlotRef::new(id, n.generation);
        n.failed = false;
        n.orphaned = false;
        n.parked = false;
        slot
    };
    clean_node(h, id);
    // A cleanup let the node go: nothing runs in its slot.
    let graph = g(h);
    if !graph.is_live_slot(slot) {
        return;
    }
    let exec = graph.exec;
    run_computation(h, id, exec);
}

/// Outer lists first, even when the inner list's own rows are unchanged:
/// its cell may be about to disappear with an outer row. Each prerequisite
/// was made outside the cells it precedes, so this chain is acyclic.
fn settle_prerequisite<H: Host>(h: H, before: SlotRef) {
    let graph = g(h);
    if !graph.is_live_slot(before) {
        return;
    }
    if let Some(outer) = graph.nodes[before.id as usize].prerequisite {
        settle_prerequisite(h, outer);
    }
    let graph = g(h);
    if graph.is_live_slot(before) && graph.outdated(before.id) {
        let value = untracked(h, || read(h, before.id));
        h.free(value);
    }
}

/// Solid's `runComputation`.
fn run_computation<H: Host>(h: H, id: u32, time: u64) {
    let graph = g(h);
    let Some(n) = graph.slot(id) else {
        return;
    };
    let Some(func) = n.func.as_ref().map(|f| h.dup_func(f)) else {
        return;
    };
    let prev = h.dup(&n.value);
    let slot = SlotRef::new(id, n.generation);
    // Save the previous listener/owner before advancing `last_run` so a
    // re-entrant run of `id` captures the outer run's token and restores
    // `NONE`/`DISPOSED` when it returns.
    let listener = graph.enter_listener(id);
    let owner = graph.enter_owner(id);
    let running = graph.enter_running(id);
    graph.run_seq += 1;
    let run = graph.run_seq;
    let n = &mut graph.nodes[id as usize];
    n.failed = false;
    n.last_run = run;
    let result = h.call(&func, prev);
    h.free_func(func);
    let graph = g(h);
    graph.leave_listener(listener);
    graph.leave_owner(owner);
    graph.leave_running(running);
    // The run let the node go (its owner was disposed: a list letting a
    // cell's content go) and its slot was freed, maybe made another node
    // since: the result is no one's.
    // If this node was freed/reused OR a newer re-entrant execution of this
    // same node already started while `h.call` was on the stack, discard this
    // stale run's outcome without touching its value, `failed`, or `owned`.
    if !graph.has_slot(slot) || graph.nodes[id as usize].last_run != run {
        if let Some(next) = result {
            h.free(next);
        }
        return;
    }
    let Some(next) = result else {
        // Keep `state == DirtyState::Clean` so dependency writes and
        // `mark_downstream` still propagate through this memo normally;
        // `failed` separately tells direct reads to retry.
        let is_memo = graph.nodes[id as usize].kind == Kind::Memo;
        if is_memo {
            let owned = std::mem::take(&mut graph.nodes[id as usize].owned);
            for c in owned {
                if g(h).is_live_slot(c) {
                    dispose(h, c.id);
                }
            }
        }
        let graph = g(h);
        if !graph.has_slot(slot) {
            return;
        }
        let n = &mut graph.nodes[id as usize];
        // Only publish failure if no newer execution of this node has run
        // during child rollback (e.g. a cleanup writing a signal and reading it).
        if n.last_run == run {
            if is_memo && n.is_live() {
                n.failed = true;
            }
            n.updated_at = Some(time);
        }
        return;
    };
    let n = &mut graph.nodes[id as usize];
    if !n.is_live() {
        // Disposed while running (its owner re-ran).
        h.free(next);
        return;
    }
    if n.updated_at.is_none_or(|t| t <= time) {
        let first = n.updated_at.is_none();
        let notify = !first && n.kind == Kind::Memo;
        n.failed = false;
        n.updated_at = Some(time);
        if notify {
            if !graph.edits.is_empty() {
                note_run(h, id, &next);
            }
            write(h, id, next);
        } else if first || graph.edits.is_empty() {
            // Every effect's run ends here: the node in hand is not looked
            // up again (`bench_reactive_updates`).
            let old = std::mem::replace(&mut n.value, next);
            h.free(old);
        } else {
            note_run(h, id, &next);
            let old = std::mem::replace(&mut g(h).nodes[id as usize].value, next);
            h.free(old);
        }
    } else {
        h.free(next);
    }
}

/// Computation `id` ran and gives `next`. When it is the binding of an input
/// the user typed into ([`Graph::edited`]): the same text again puts the
/// input back to it, another one has replaced what was typed.
#[cold]
#[inline(never)]
fn note_run<H: Host>(h: H, id: u32, next: &H::Value) {
    let at = |graph: &Graph<H>| {
        graph
            .edits
            .iter()
            .position(|e| e.binding.id == id && graph.is_live_slot(e.binding.slot()))
    };
    if at(g(h)).is_none() {
        return;
    }
    let same = !changed(h, id, next);
    // Looked up again: the comparison is the host's.
    let graph = g(h);
    let Some(i) = at(graph) else {
        return;
    };
    if same {
        graph.edits[i].written = true;
    } else {
        graph.edits.remove(i);
    }
}

/// Node `id` was written what it held already, which runs nothing again.
#[inline]
pub(crate) fn equal_write<H: Host>(h: H, id: u32) {
    if !g(h).edits.is_empty() {
        note_equal_write(h, id);
    }
}

/// [`equal_write`] while the user has typed over some binding's text: the
/// inputs whose bindings follow node `id` go back to it.
#[cold]
#[inline(never)]
fn note_equal_write<H: Host>(h: H, id: u32) {
    let graph = g(h);
    for i in 0..graph.edits.len() {
        let Edit {
            binding, written, ..
        } = graph.edits[i];
        if !written
            && graph.is_live_slot(binding.slot())
            && graph.reads(binding.id, |at, _| at == id)
        {
            graph.edits[i].written = true;
        }
    }
}

/// Whether `next` counts as a change from node `id`'s value.
fn changed<H: Host>(h: H, id: u32, next: &H::Value) -> bool {
    let Some(n) = g(h).slot(id) else {
        return false;
    };
    if n.is_free() {
        return false;
    }
    match &n.equals {
        Equals::Default => !h.same(&n.value, next),
        Equals::Never => true,
        Equals::Truthiness => h.truthy(&n.value) != h.truthy(next),
        Equals::Custom(e) => {
            let slot = SlotRef::new(id, n.generation);
            let (e, prev) = (h.dup_equals(e), h.dup(&n.value));
            let changed = h.custom_changed(&e, prev, next);
            h.free_equals(e);
            // The comparison may dispose the node and reuse its slot.
            changed && g(h).is_live_slot(slot)
        }
    }
}

/// Solid's `writeSignal`: takes `next` (owned).
pub fn write<H: Host>(h: H, id: u32, next: H::Value) {
    #[cfg(debug_assertions)]
    warn_write(h, id, None);
    if !changed(h, id, &next) {
        h.free(next);
        equal_write(h, id);
        return;
    }
    let (old, observed) = {
        let graph = g(h);
        let old = graph.replace_value(id, next);
        let observed = graph.observed_generation(id);
        (old, observed)
    };
    h.free(old);
    if let Some(generation) = observed {
        notify_after_write(h, id, generation);
    }
}

/// Notifies observers of `id` once its new value is in the graph and its old
/// value has been released, if the node of `generation` is still live.
#[inline(never)]
pub(crate) fn notify_after_write<H: Host>(h: H, id: u32, generation: u32) {
    if g(h).is_live_slot(SlotRef::new(id, generation)) {
        notify_observers(h, id);
    }
}

fn notify_observers<H: Host>(h: H, id: u32) {
    run_updates(h, false, || {
        let graph = g(h);
        if graph.slot(id).is_none() {
            return;
        }
        let mut i = 0;
        while i < graph.nodes[id as usize].observers.len() {
            let o = graph.nodes[id as usize].observers[i].0;
            i += 1;
            if graph.nodes[o as usize].is_disposed() {
                continue;
            }
            let n = &graph.nodes[o as usize];
            let clean = n.state == DirtyState::Clean;
            let orphaned = !clean && n.orphaned;
            let kind = n.kind;
            let observed = !n.observers.is_empty();
            if clean || orphaned {
                if kind == Kind::Memo {
                    graph.queue_update(o);
                } else {
                    graph.queue_effect(o);
                }
                if orphaned {
                    graph.nodes[o as usize].orphaned = false;
                }
                if observed {
                    graph.mark_downstream(o);
                }
            }
            graph.nodes[o as usize].state = DirtyState::Stale;
        }
    });
}

/// Solid's `readSignal`: brings a memo up to date, tracks, and returns
/// another reference to the value.
pub fn read<H: Host>(h: H, id: u32) -> H::Value {
    let graph = g(h);
    let Some(n) = graph.slot(id) else {
        return H::empty();
    };
    if n.is_live() {
        if n.kind == Kind::Memo && (n.state != DirtyState::Clean || n.failed) {
            let (slot, stale_or_failed, last) = (
                SlotRef::new(id, n.generation),
                n.state == DirtyState::Stale || n.failed,
                h.dup(&n.value),
            );
            if stale_or_failed {
                update_computation(h, id);
            } else {
                let updates = g(h).updates.take();
                run_updates(h, false, || look_upstream(h, id, NONE));
                g(h).restore_updates(updates);
            }
            // Bringing it up to date let the memo go (what it read disposed its
            // owner, as a list lets a cell's content go) and freed its slot,
            // which another node may hold by now: the reader gets the memo's
            // last value, as a disposed memo keeps it, and nothing to track.
            let graph = g(h);
            if !graph.has_slot(slot) {
                return last;
            }
            if graph.nodes[id as usize].is_live() {
                graph.track(id);
            }
            let result = h.dup(&graph.nodes[id as usize].value);
            // Release `last` only after tracking and duplicating the new value so
            // re-entrant disposal/compaction in `Host::free` cannot invalidate `id`.
            h.free(last);
            return result;
        }
        graph.track(id);
        return h.dup(&graph.nodes[id as usize].value);
    }
    if n.is_free() {
        return H::empty();
    }
    h.dup(&n.value)
}

/// Solid's `cleanNode`: unlinks the node's sources, disposes what it owns
/// and runs its cleanups. Those still read the values it owns: signals (a
/// host's that are owned, [`Graph::owned_signal`]) go after them, and a
/// memo, disposed before them, keeps its last value until then, as one a
/// handle names does.
#[inline]
fn clean_node<H: Host>(h: H, id: u32) {
    let graph = g(h);
    if graph.slot(id).is_none_or(Node::is_free) {
        return;
    }
    graph.unlink_sources(id);
    let n = &mut graph.nodes[id as usize];
    if n.owned.is_empty() && n.cleanups.is_empty() && graph.companions.is_empty() {
        n.state = DirtyState::Clean;
        return;
    }
    clean_owner(h, id);
}

/// The rest of [`clean_node`], for a node that may own something or have
/// cleanups. Apart, so the many that do not pay nothing for it.
#[inline(never)]
fn clean_owner<H: Host>(h: H, id: u32) {
    let graph = g(h);
    let n = &graph.nodes[id as usize];
    let slot = SlotRef::new(id, n.generation);
    let cleans = !n.cleanups.is_empty();
    let kept = graph.kept.len();
    if !graph.companions.is_empty() {
        dispose_companions(h, id);
    }
    // What runs here may let the node go (a cleanup disposing its owner),
    // and its slot may hold another node by the next step: that node's
    // children and cleanups are not this one's.
    while let Some(child) = {
        let graph = g(h);
        graph
            .has_slot(slot)
            .then(|| graph.nodes[id as usize].owned.pop())
            .flatten()
    } {
        let graph = g(h);
        let Some(n) = graph.slot_mut(child.id) else {
            continue;
        };
        if !n.is_live() || n.generation != child.generation {
            continue;
        }
        match n.kind {
            // Nothing to clean: a signal has no sources, children or
            // cleanups.
            Kind::Signal if !n.handle => {
                if cleans {
                    // Unlinked now, as a disposed memo is: what reads it
                    // outside would run after the round, when it is gone.
                    graph.unlink_observers(child.id);
                    graph.kept.push(child);
                } else {
                    free_value(h, child.id);
                }
                continue;
            }
            // One whose last run failed may hold no value to keep.
            Kind::Memo if cleans && !n.handle && !n.failed => {
                n.handle = true;
                graph.kept.push(child);
            }
            _ => {}
        }
        dispose(h, child.id);
    }
    while let Some(f) = {
        let graph = g(h);
        graph
            .has_slot(slot)
            .then(|| graph.nodes[id as usize].cleanups.pop())
            .flatten()
    } {
        h.run_cleanup(f);
    }
    let mut graph = g(h);
    if graph.kept.len() > kept {
        for at in kept..graph.kept.len() {
            let graph = g(h);
            let value = graph.kept[at];
            if graph.has_slot(value) {
                free_value(h, value.id);
            }
        }
        graph = g(h);
        graph.kept.truncate(kept);
    }
    if graph.has_slot(slot) {
        graph.nodes[id as usize].state = DirtyState::Clean;
    }
}

/// Disposes the roots that go with owner `id`, the last added first. They go
/// before what it made, which their cleanups still find.
#[cold]
fn dispose_companions<H: Host>(h: H, id: u32) {
    let companions = g(h).companions.remove(&id).unwrap_or_default();
    for companion in companions.into_iter().rev() {
        if g(h).is_live_slot(companion) {
            dispose(h, companion.id);
        }
    }
}

/// Frees node `id`, which holds only its value: a signal, or a memo that is
/// disposed already. [`dispose`] without what neither needs.
fn free_value<H: Host>(h: H, id: u32) {
    let graph = g(h);
    graph.unlink_observers(id);
    let n = &mut graph.nodes[id as usize];
    debug_assert!(n.func.is_none() && n.context.is_none() && n.cleanups.is_empty());
    let value = std::mem::replace(&mut n.value, H::empty());
    let equals = std::mem::replace(&mut n.equals, Equals::Default);
    graph.free_slot(id);
    h.free(value);
    if let Equals::Custom(equals) = equals {
        h.free_equals(equals);
    }
}

/// Disposes node `id`: cleans it, unlinks it and frees it (a node named by
/// a handle keeps its value until the handle goes).
pub fn dispose<H: Host>(h: H, id: u32) {
    let graph = g(h);
    let Some(n) = graph.slot_mut(id) else {
        return;
    };
    if !n.is_live() {
        return;
    }
    // Disposed before it is cleaned: what runs meanwhile (what it owns
    // going, its cleanups, a flush they start) neither tracks into it, runs
    // it again nor disposes it again. Each would leave links to its slot
    // once the slot is freed, or free the slot twice.
    let slot = SlotRef::new(id, n.generation);
    let to_run = n.state != DirtyState::Clean;
    n.lifecycle = Lifecycle::Disposing;
    if to_run && !graph.edits.is_empty() {
        graph.gone_unrun(slot);
    }
    // Code running under it goes on under no owner it could reuse the slot
    // of: what it makes from now on goes at once (its cleanups' too).
    if graph.owner == id {
        graph.owner = DISPOSED;
    }
    if graph.running == id {
        graph.running = DISPOSED;
    }
    clean_node(h, id);
    let (func, context, held) = {
        let graph = g(h);
        if !graph.has_slot(slot) {
            return;
        }
        graph.unlink_observers(id);
        let n = &mut graph.nodes[id as usize];
        n.state = DirtyState::Clean;
        n.orphaned = false;
        if n.handle {
            // Transition out of `Disposing` and drop the graph borrow before
            // releasing `func`/`context`, whose finalizers may call
            // `drop_handle(id)`.
            n.lifecycle = Lifecycle::Disposed;
            (n.func.take(), n.context.take(), None)
        } else {
            (None, None, Some(graph.release(id)))
        }
    };
    if let Some(held) = held {
        held.free(h);
    } else {
        if let Some(f) = func {
            h.free_func(f);
        }
        drop(context);
    }
}

/// Stops memo `id` if nothing follows it, and returns whether it did: for a
/// memo that was replaced, but that some code may still read.
///
/// A parked memo reacts to nothing. Reading it runs it again, so its reader
/// gets the current value, and it goes on from there. Until then its handle
/// owns it, as it owns a signal; one without a handle cannot be read any
/// more, and is disposed.
///
/// A memo that made a computation or a cleanup of its own goes on: they
/// would end with it, and may be in use although nothing follows the memo.
///
/// Nothing is parked while a computation runs: the memo may be the one
/// running, and what it reads next would link it to its sources again.
#[doc(hidden)]
pub fn park<H: Host>(h: H, id: u32) -> bool {
    let graph = g(h);
    let Some(n) = graph.slot(id) else {
        return false;
    };
    let idle = graph.running == NONE
        && n.kind == Kind::Memo
        && n.is_live()
        && !n.parked
        && n.observers.is_empty()
        && n.owned.is_empty()
        && n.cleanups.is_empty();
    if !idle {
        return false;
    }
    if n.handle {
        graph.unlink_sources(id);
        let n = &mut graph.nodes[id as usize];
        n.state = DirtyState::Stale;
        n.parked = true;
    } else {
        dispose(h, id);
    }
    true
}

/// Makes a memo of `func` under the current owner and runs it at once
/// (inside a round too: what is made while rendering reads it right away,
/// as in Solid without transitions). With `handle`, something outside the
/// graph names it and it keeps its value after it is disposed, until
/// [`Graph::drop_handle`]; without, it is freed when disposed.
pub fn memo<H: Host>(
    h: H,
    func: H::Func,
    value: H::Value,
    equals: Equals<H::Equals>,
    handle: bool,
) -> u32 {
    let graph = g(h);
    let gone = graph.owner == DISPOSED;
    let id = graph.computation(Kind::Memo, func, value);
    graph.nodes[id as usize].equals = equals;
    graph.nodes[id as usize].handle = handle;
    if gone {
        dispose(h, id);
    } else {
        update_computation(h, id);
    }
    id
}

/// Makes an effect of `func` under the current owner. A render effect runs
/// at once (inside a round too); a user effect after the render effects of
/// the round, or now outside one.
pub fn effect<H: Host>(h: H, kind: Kind, func: H::Func, value: H::Value) -> u32 {
    effect_at(h, kind, func, value, None)
}

/// [`effect`], recording in debug builds where it was made (`at`) before
/// it first runs, for [`warn_write`].
pub(crate) fn effect_at<H: Host>(
    h: H,
    kind: Kind,
    func: H::Func,
    value: H::Value,
    _at: Option<&'static std::panic::Location<'static>>,
) -> u32 {
    debug_assert!(matches!(kind, Kind::Effect | Kind::UserEffect));
    let graph = g(h);
    let gone = graph.owner == DISPOSED;
    let id = graph.computation(kind, func, value);
    #[cfg(debug_assertions)]
    if let Some(at) = _at
        && let Some(generation) = graph.slot(id).map(|n| n.generation)
    {
        graph.effect_sites.insert(id, (generation, at));
    }
    if gone {
        dispose(h, id);
    } else if kind == Kind::UserEffect && graph.effects.is_some() && graph.runs <= MAX_RUNS {
        graph.queue_effect(id);
    } else {
        // Once protection has fired, this round discards what is queued. A
        // user effect made while it unwinds must run now, as it did when the
        // abort closed the effect queue.
        update_computation(h, id);
    }
    id
}

/// Runs `f`, a function that gives several props, for one of them (props
/// merged from such a function call it for each one that is read). What `f`
/// itself reads, not the getters of the props it gives, it reads for all of
/// them: a write of it cannot be told to be for the one ([`Graph::edited`]).
pub fn shared_reads<H: Host, R>(h: H, f: impl FnOnce() -> R) -> R {
    let graph = g(h);
    let reader = graph.slot(graph.listener).map(|n| {
        let slot = SlotRef::new(graph.listener, n.generation);
        (slot, n.sources.len())
    });
    let r = f();
    if let Some((slot, before)) = reader {
        let graph = g(h);
        if graph.has_slot(slot) {
            let n = &mut graph.nodes[slot.id as usize];
            n.shares_reads |= n.sources.len() > before;
        }
    }
    r
}

/// Runs `f` with no listener (untracked).
pub fn untracked<H: Host, R>(h: H, f: impl FnOnce() -> R) -> R {
    let listener = enter_listener(h, NONE);
    let r = f();
    leave_listener(h, listener);
    r
}

/// Makes `listener` the graph's, returning the previous one (out of line
/// for the generic functions around closures).
#[inline(never)]
pub(crate) fn enter_listener<H: Host>(h: H, listener: u32) -> SavedOwner {
    g(h).enter_listener(listener)
}

/// Puts back the listener [`enter_listener`] saved (out of line as it is).
#[inline(never)]
pub(crate) fn leave_listener<H: Host>(h: H, saved: SavedOwner) {
    g(h).leave_listener(saved)
}

/// Runs `f` as a component's body (its view function): in debug builds a
/// write there to a signal made outside the body is reported
/// ([`warn_write`]). Release builds run `f` as is.
pub fn component_body<H: Host, R>(h: H, f: impl FnOnce() -> R) -> R {
    #[cfg(debug_assertions)]
    {
        let owner = g(h).owner;
        g(h).bodies.push(owner);
        let r = f();
        g(h).bodies.pop();
        r
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = h;
        f()
    }
}

/// Debug builds: reports, once per signal, a write made while a tracked
/// effect runs or in a component body (to a signal the body did not make).
/// Such a write runs the graph again from inside a run: a value that
/// follows another is a `computed` or a `linked_signal`; a reaction to an
/// event belongs in its listener. Writes in `untracked` code are not
/// reported (a deliberate step, as a resource's load), nor a memo
/// publishing its new value: that write brings the memos it feeds up to
/// date, and only the signal written first is the app's.
#[cfg(debug_assertions)]
#[inline(never)]
pub(crate) fn warn_write<H: Host>(
    h: H,
    id: u32,
    at: Option<&'static std::panic::Location<'static>>,
) {
    let graph = g(h);
    let Some(node) = graph.slot(id) else {
        return;
    };
    if node.kind != Kind::Signal {
        return;
    }
    let in_effect = graph
        .slot(graph.listener)
        .is_some_and(|n| matches!(n.kind, Kind::Effect | Kind::UserEffect));
    let in_body = graph.listener == NONE
        && graph
            .bodies
            .last()
            .is_some_and(|&body| body == graph.owner && node.owner != body);
    if !in_effect && !in_body {
        return;
    }
    let generation = node.generation;
    if graph.warned.contains(&(id, generation)) {
        return;
    }
    let effect = in_effect
        .then(|| {
            let listener = graph.listener;
            let live = graph.slot(listener).map(|n| n.generation);
            graph
                .effect_sites
                .get(&listener)
                .filter(|(g, _)| Some(*g) == live)
                .map(|(_, at)| *at)
        })
        .flatten();
    // The JS stack is read only once a warning is due.
    let site = match at {
        Some(at) => Some(at.to_string()),
        None => h.write_site(),
    };
    let graph = g(h);
    graph.warned.insert((id, generation));
    // One warning per place: a write in a list's rows reports once.
    if let Some(site) = &site
        && !graph.warned_sites.insert((in_effect, site.clone()))
    {
        return;
    }
    let place = if in_effect {
        "an effect"
    } else {
        "a component body"
    };
    let site = site.map_or(String::new(), |s| format!(" at {s}"));
    let made = effect.map_or(String::new(), |e| format!(" (effect made at {e})"));
    log::warn!(
        "a signal was written in {place}{site}{made}: it makes the graph run again from inside a \
         run. For a value that follows another use `computed` or `linked_signal` (TS: \
         `linkedSignal`); for a reaction to an event write it in the listener \
         (reported in debug builds only)"
    );
}

/// Runs `f` as one batch: its writes apply together at the end.
pub fn batch<H: Host, R>(h: H, f: impl FnOnce() -> R) -> R {
    run_updates(h, false, f)
}

/// Runs an event handler `f` as one batch ([`batch`]) that [`flush`] can
/// bring forward: a component API the handler reads sees the effects of
/// what it wrote before.
pub fn handler_batch<H: Host, R>(h: H, f: impl FnOnce() -> R) -> R {
    let Some(wait) = begin_updates(h, false) else {
        return f();
    };
    let was = std::mem::replace(&mut g(h).flushable, !wait);
    let r = f();
    g(h).flushable = was;
    end_updates(h, wait);
    r
}

/// [`handler_batch`] in two halves, for a host that ends the batch from
/// inside its own call frame: `None` inside a running round.
pub fn begin_handler_batch<H: Host>(h: H) -> Option<(bool, bool)> {
    let wait = begin_updates(h, false)?;
    let was = std::mem::replace(&mut g(h).flushable, !wait);
    Some((wait, was))
}

/// How many computations and effects the running round queued.
pub fn queued<H: Host>(h: H) -> usize {
    let graph = g(h);
    graph.updates.as_ref().map_or(0, Vec::len) + graph.effects.as_ref().map_or(0, Vec::len)
}

/// Ends what [`begin_handler_batch`] began.
pub fn end_handler_batch<H: Host>(h: H, (wait, was): (bool, bool)) {
    g(h).flushable = was;
    end_updates(h, wait);
}

/// Runs now what the running handler's batch ([`handler_batch`]) queued so
/// far (its computations, then its effects, as its end would) and goes on
/// batching the rest. Called before a component's API is read or called:
/// its state is what effects copy into it (a table's columns, from the
/// app's signals), and a handler that wrote those signals expects the API
/// to see the writes, as it did before handlers were batched. Does nothing
/// outside a handler's body (in an effect, a computation or a nested run).
pub fn flush<H: Host>(h: H) {
    let graph = g(h);
    if !graph.flushable || graph.listener != NONE || graph.running != NONE {
        return;
    }
    let pending = graph.updates.as_ref().is_some_and(|q| !q.is_empty())
        || graph.effects.as_ref().is_some_and(|q| !q.is_empty());
    if !pending {
        return;
    }
    graph.flushable = false;
    complete_updates(h, false);
    let graph = g(h);
    graph.open_updates();
    graph.open_effects();
    graph.exec += 1;
    graph.flushable = true;
}

/// Runs `f` under owner `owner` with no listener, as a root runs (what `f`
/// makes runs at once).
pub fn with_owner<H: Host, R>(h: H, owner: u32, f: impl FnOnce() -> R) -> R {
    let previous = enter_owner_untracked(h, owner);
    let r = run_updates(h, true, f);
    leave_owner_untracked(h, previous);
    r
}

/// The start of [`with_owner`]: `owner` current, no listener; what was
/// before, for [`leave_owner_untracked`].
#[inline(never)]
pub(crate) fn enter_owner_untracked<H: Host>(h: H, owner: u32) -> (SavedOwner, SavedOwner) {
    let graph = g(h);
    let previous_owner = graph.enter_owner(owner);
    let previous_listener = graph.enter_listener(NONE);
    (previous_owner, previous_listener)
}

/// The end of [`with_owner`]: the owner and listener before it back.
#[inline(never)]
pub(crate) fn leave_owner_untracked<H: Host>(
    h: H,
    (previous_owner, previous_listener): (SavedOwner, SavedOwner),
) {
    let graph = g(h);
    graph.leave_owner(previous_owner);
    graph.leave_listener(previous_listener);
}

/// Runs `f` in a new root owner under the current one (context passes
/// through it); returns the root and `f`'s result. The root is disposed
/// with [`dispose_owner`].
///
/// Under [`DISPOSED`] there is no root: `f` runs there too (what it makes
/// goes at once) and the root is `DISPOSED`, which disposing ignores.
pub fn with_root<H: Host, R>(h: H, f: impl FnOnce() -> R) -> (u32, R) {
    let id = new_root(h);
    (id, with_owner(h, id, f))
}

/// The root [`with_root`] runs under: a new one, or [`DISPOSED`].
#[inline(never)]
pub(crate) fn new_root<H: Host>(h: H) -> u32 {
    let graph = g(h);
    if graph.owner == DISPOSED {
        DISPOSED
    } else {
        graph.root()
    }
}

/// [`with_root`] as if run under `owner`: what is made later (a list's
/// rows) sees that owner's context.
pub fn with_root_under<H: Host, R>(h: H, owner: u32, f: impl FnOnce() -> R) -> (u32, R) {
    let graph = g(h);
    let live = graph.is_live_owner(owner);
    let previous = graph.enter_owner(if live { owner } else { NONE });
    let r = with_root(h, f);
    g(h).leave_owner(previous);
    r
}

/// Disposes root `root` with owner `owner` as well, before what `owner`
/// made: a root made under one owner, whose context it sees, that cannot
/// outlive another. Nothing when either is gone. The root may still go
/// first on its own.
pub(crate) fn dispose_with<H: Host>(h: H, root: u32, owner: u32) {
    g(h).add_companion(root, owner);
}

/// Disposes owner `id`, untracked.
pub fn dispose_owner<H: Host>(h: H, id: u32) {
    untracked(h, || dispose(h, id));
}

#[cfg(test)]
mod tests;
