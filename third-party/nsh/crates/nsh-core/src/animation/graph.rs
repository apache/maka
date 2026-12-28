use std::cell::{Cell, RefCell};

use rustc_hash::{FxHashMap, FxHashSet};

use super::{
    driver::{Running, ease},
    ops::{
        AnimationId, AnimationOp, Composite, Driver, Easing, Extrapolate, MathOp, NodeId, Operand,
        Output,
    },
};

/// Animations of composite steps get ids from here up (JS's are small).
const LEAF_IDS: AnimationId = 0x8000_0000;

/// How long a snapping `diffClamp` takes to reach its bound (seconds), as
/// Flutter's floating app bar.
const SNAP_SECONDS: f64 = 0.2;
/// How far past an animation's end [`Graph::deadline`] is.
const PAST_SECONDS: f64 = 0.001;

/// The evaluated value of a node.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AnimationValue {
    /// A number.
    Number(f32),
    /// A color, `0xRRGGBBAA`.
    Color(u32),
}

impl AnimationValue {
    /// The number, or 0 for colors.
    pub fn number(self) -> f32 {
        match self {
            AnimationValue::Number(n) => n,
            AnimationValue::Color(_) => 0.0,
        }
    }
}

/// A finished (or interrupted) animation, to report back to JS; also the
/// answer to an [`AnimationOp::Read`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Finished {
    /// The animation (or the read request).
    pub animation: AnimationId,
    /// False if it was stopped or replaced before reaching its end.
    pub finished: bool,
    /// The node's value, for a read.
    pub value: Option<f32>,
}

impl Finished {
    /// The end of `animation`.
    pub fn new(animation: AnimationId, finished: bool) -> Self {
        Finished {
            animation,
            finished,
            value: None,
        }
    }
}

#[derive(Debug, Clone)]
enum Node {
    Value {
        value: f32,
        /// Added when evaluated (`setOffset`).
        offset: f32,
        velocity: f32,
        running: Option<Running>,
    },
    Interpolate {
        input: Input,
        input_range: Vec<f32>,
        output: Output,
        extrapolate: (Extrapolate, Extrapolate),
        easing: Easing,
        /// Its breakpoints ascend (none below the one before, no NaN):
        /// a segment is found by bisection.
        ascending: bool,
    },
    DiffClamp {
        input: Input,
        /// Bounds, read at each evaluation (an upper bound below the lower
        /// one is the lower one).
        min: Arg,
        max: Arg,
        /// The input and output at the last evaluation.
        state: Cell<Option<(f32, f32)>>,
        /// Settles at the nearer bound when its scroll view rests.
        snap: bool,
        /// Its settling, while it runs.
        snapping: Cell<Option<Snap>>,
    },
    Math {
        op: MathOp,
        a: Arg,
        b: Arg,
    },
}

/// A node another node reads: its id, and the slot it was last found in,
/// so that evaluating reads it there without looking the id up (checked
/// against the id: a slot is taken again once its node is released).
#[derive(Debug, Clone)]
struct Input {
    id: NodeId,
    slot: Cell<u32>,
}

impl Input {
    fn new(id: NodeId) -> Input {
        Input {
            id,
            slot: Cell::new(u32::MAX),
        }
    }
}

/// An operand of a math node: [`Operand`], its node an [`Input`].
#[derive(Debug, Clone)]
enum Arg {
    Node(Input),
    Const(f32),
}

impl From<Operand> for Arg {
    fn from(operand: Operand) -> Arg {
        match operand {
            Operand::Node(id) => Arg::Node(Input::new(id)),
            Operand::Const(c) => Arg::Const(c),
        }
    }
}

/// A `diffClamp` moving to a bound after its scroll view came to rest.
#[derive(Debug, Clone, Copy)]
struct Snap {
    from: f32,
    to: f32,
    /// The scroll value that came to rest, and where: scrolling it again
    /// ends the settling.
    source: NodeId,
    at: f32,
    /// Its input at the last evaluation: a snapping `diffClamp` it reads
    /// settles too and moves it meanwhile.
    input: f32,
    /// The first frame's time.
    start: Option<f64>,
    /// It arrived: the next evaluation takes in where its input went.
    done: bool,
}

/// Nodes deeper than this are treated as cycles (JS bug) and evaluate to 0.
const MAX_DEPTH: u32 = 64;

/// Sentinel for an absent slot index in intrusive lists / animating positions.
const NONE_SLOT: u32 = u32::MAX;

/// Reusable traversal buffers for [`Graph::any_reachable`] so
/// recomputation allocates zero heap memory after warm-up.
#[derive(Debug, Default, Clone)]
pub struct ReachScratch {
    seen_slots: FxHashSet<u32>,
    seen_pending: FxHashSet<NodeId>,
    stack: Vec<NodeId>,
}

/// Reusable BFS buffers for [`Graph::depends`].
#[derive(Debug, Default)]
struct DependsScratch {
    queue: Vec<NodeId>,
    seen: FxHashSet<NodeId>,
}

impl Clone for DependsScratch {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// All animation nodes of one surface.
#[derive(Debug, Default, Clone)]
pub struct Graph {
    /// The UI scale the platform's lengths are divided by before they set
    /// values ([`AnimationOp::SetInputScale`]; `None`: 1.0).
    input_scale: Option<f32>,
    /// The live nodes, each in a slot of its own: as many slots as nodes
    /// lived at once, not as ids were ever made (JS and the core each
    /// count theirs up and never reuse one).
    slots: Vec<Option<Slot>>,
    /// The slots of the nodes, by id.
    index: FxHashMap<NodeId, u32>,
    /// Slots of released nodes, for the next nodes made.
    free: Vec<u32>,
    /// Reverse edges for inputs that are not live yet (forward references or
    /// released inputs whose readers are still live): `input_id -> readers`.
    pending_dependents: FxHashMap<NodeId, Vec<NodeId>>,
    /// Value nodes with a running animation.
    animating: Vec<NodeId>,
    /// Running composite animations, indexed by id, key and target node.
    programs: ProgramTable,
    /// `(program_slot, seq)` of programs waiting for their first display frame
    /// ([`Graph::tick_frame`]).
    pending_first_frame: Vec<(u32, u64)>,
    /// Reusable buffer for candidate program slots in [`Graph::interrupt_pending`].
    scratch_programs: Vec<u32>,
    /// Ends of composite steps (and when they ended), keyed by leaf id.
    leaf_ends: FxHashMap<AnimationId, (bool, f64)>,
    /// `run_programs` holds the programs locally; their leaf ends still
    /// belong to live programs while they advance.
    advancing: bool,
    next_leaf: AnimationId,
    /// Values a composite step started in this frame.
    started: Vec<NodeId>,
    /// Idle nodes whose velocity was preserved for a queued replacement; any
    /// still idle after the next tick are zeroed so momentum cannot leak.
    preserved_velocities: Vec<NodeId>,
    /// Values of each composite when it last started, for resets, by key.
    baselines: FxHashMap<u32, Vec<(NodeId, f32)>>,
    /// Live `diffClamp` nodes with `snap: true`, so [`Graph::settle`] avoids
    /// scanning every slot in the graph.
    snap_clamps: Vec<NodeId>,
    /// `diffClamp` nodes settling at a bound.
    snaps: Vec<NodeId>,
    /// Reusable buffer of slot indices updated during [`Graph::run_snaps`].
    snap_moved: Vec<u32>,
    /// Reusable BFS buffers for [`Graph::depends`].
    depends_scratch: RefCell<DependsScratch>,
    /// Monotonic stamp of changes to the active driver set (running leaf
    /// values, composite programs and settling snaps). Steady ticking does
    /// not change it, so visibility reachability can stay cached.
    drivers_epoch: u64,
    /// Monotonic stamp incremented for each dirty propagation pass.
    epoch: u64,
    /// Reusable DFS stack for dirty propagation.
    dirty_stack: Vec<u32>,
    /// Whether this graph records invalidated node ids in `dirty_nodes` for
    /// an owner ([`super::Animator`] or a platform backend) that drains them.
    track_dirty: bool,
    /// Node ids invalidated since the last [`Graph::drain_dirty`].
    dirty_nodes: Vec<NodeId>,
    /// `epoch` at the last [`Graph::drain_dirty`]; slots with
    /// `dirty_epoch > drained_epoch` are already recorded in `dirty_nodes`.
    drained_epoch: u64,
    /// The evaluation under way reached a node deeper than `MAX_DEPTH`:
    /// what it gave stands for a cycle, not for a value to keep.
    cut: Cell<bool>,
}

/// A node and its value as last evaluated.
#[derive(Debug, Clone)]
struct Slot {
    id: NodeId,
    node: Node,
    /// The value last evaluated; valid while `!dirty.get()`.
    value: Cell<AnimationValue>,
    /// True when this node or a transitive input changed since `value` was
    /// last evaluated.
    dirty: Cell<bool>,
    /// Stamp of the latest propagation that marked this slot dirty.
    dirty_epoch: u64,
    /// Index of this node inside [`Graph::animating`], or [`NONE_SLOT`].
    animating_pos: u32,
    /// Slot indices of live nodes that directly read this node.
    dependents: Vec<u32>,
}

impl Node {
    /// Calls `f` once for each distinct input node id read by this node.
    fn for_each_input(&self, mut f: impl FnMut(NodeId)) {
        match self {
            Node::Value { .. } => {}
            Node::Interpolate { input, .. } => f(input.id),
            Node::DiffClamp {
                input, min, max, ..
            } => {
                f(input.id);
                if let Arg::Node(n) = min
                    && n.id != input.id
                {
                    f(n.id);
                }
                if let Arg::Node(n) = max
                    && n.id != input.id
                    && !matches!(min, Arg::Node(m) if m.id == n.id)
                {
                    f(n.id);
                }
            }
            Node::Math { a, b, .. } => {
                if let Arg::Node(n) = a {
                    f(n.id);
                }
                if let Arg::Node(n) = b
                    && !matches!(a, Arg::Node(m) if m.id == n.id)
                {
                    f(n.id);
                }
            }
        }
    }

    /// The distinct input node ids read by this node (at most 3).
    fn inputs(&self) -> ([Option<NodeId>; 3], usize) {
        let mut out = [None; 3];
        let mut len = 0;
        self.for_each_input(|id| {
            out[len] = Some(id);
            len += 1;
        });
        (out, len)
    }
}

/// A running composite animation.
#[derive(Debug, Clone)]
struct Program {
    id: AnimationId,
    key: u32,
    /// Monotonic insertion sequence, preserving original start order.
    seq: u64,
    /// Deduplicated value nodes referenced by this composite (`Composite::nodes`).
    nodes: Vec<NodeId>,
    root: Step,
    /// When it started (its first frame).
    at: Option<f64>,
    /// `at` while no display frame has followed its first one
    /// ([`Graph::tick_frame`]).
    first_frame: Option<f64>,
    /// The highest frame rate its steps need ([`Composite::frame_rate`]),
    /// asked for while it runs, delays included.
    frame_rate: Option<f32>,
}

#[derive(Debug, Clone)]
struct ProgramSlot {
    program: Option<Program>,
    prev: u32,
    next: u32,
}

/// Live composite programs stored in a slot table with an intrusive insertion-order
/// list and reverse indices by animation id, composite key and targeted value node.
#[derive(Debug, Clone)]
struct ProgramTable {
    slots: Vec<ProgramSlot>,
    free: Vec<u32>,
    head: u32,
    tail: u32,
    len: usize,
    next_seq: u64,
    by_id: FxHashMap<AnimationId, u32>,
    by_key: FxHashMap<u32, Vec<u32>>,
    by_node: FxHashMap<NodeId, Vec<u32>>,
}

impl Default for ProgramTable {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            head: NONE_SLOT,
            tail: NONE_SLOT,
            len: 0,
            next_seq: 0,
            by_id: FxHashMap::default(),
            by_key: FxHashMap::default(),
            by_node: FxHashMap::default(),
        }
    }
}

impl ProgramTable {
    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn push(&mut self, mut program: Program) -> u32 {
        program.seq = self.next_seq;
        self.next_seq += 1;
        let prev = self.tail;
        let idx = match self.free.pop() {
            Some(i) => {
                self.slots[i as usize] = ProgramSlot {
                    program: None,
                    prev,
                    next: NONE_SLOT,
                };
                i
            }
            None => {
                let i = self.slots.len() as u32;
                self.slots.push(ProgramSlot {
                    program: None,
                    prev,
                    next: NONE_SLOT,
                });
                i
            }
        };
        if prev != NONE_SLOT {
            self.slots[prev as usize].next = idx;
        } else {
            self.head = idx;
        }
        self.tail = idx;
        self.by_id.insert(program.id, idx);
        self.by_key.entry(program.key).or_default().push(idx);
        for &node in &program.nodes {
            self.by_node.entry(node).or_default().push(idx);
        }
        self.slots[idx as usize].program = Some(program);
        self.len += 1;
        idx
    }

    fn next_of(&self, idx: u32) -> u32 {
        self.slots
            .get(idx as usize)
            .map_or(NONE_SLOT, |slot| slot.next)
    }

    fn slot_seq(&self, idx: u32) -> Option<u64> {
        self.slots
            .get(idx as usize)
            .and_then(|slot| slot.program.as_ref())
            .map(|p| p.seq)
    }

    fn take_program(&mut self, idx: u32) -> Option<Program> {
        self.slots.get_mut(idx as usize)?.program.take()
    }

    fn put_program(&mut self, idx: u32, program: Program) {
        self.slots[idx as usize].program = Some(program);
    }

    fn unlink_removed(&mut self, idx: u32, program: &Program) {
        let prev = self.slots[idx as usize].prev;
        let next = self.slots[idx as usize].next;
        if prev != NONE_SLOT {
            self.slots[prev as usize].next = next;
        } else {
            self.head = next;
        }
        if next != NONE_SLOT {
            self.slots[next as usize].prev = prev;
        } else {
            self.tail = prev;
        }
        self.slots[idx as usize].prev = NONE_SLOT;
        self.slots[idx as usize].next = NONE_SLOT;

        if self.by_id.get(&program.id) == Some(&idx) {
            self.by_id.remove(&program.id);
        }
        if let Some(list) = self.by_key.get_mut(&program.key) {
            if let Some(pos) = list.iter().position(|&s| s == idx) {
                list.swap_remove(pos);
            }
            if list.is_empty() {
                self.by_key.remove(&program.key);
            }
        }
        for &node in &program.nodes {
            if let Some(list) = self.by_node.get_mut(&node) {
                if let Some(pos) = list.iter().position(|&s| s == idx) {
                    list.swap_remove(pos);
                }
                if list.is_empty() {
                    self.by_node.remove(&node);
                }
            }
        }
        self.free.push(idx);
        self.len -= 1;
        if self.len == 0 && self.slots.len() > 64 {
            self.slots.clear();
            self.slots.shrink_to(16);
            self.free.clear();
            self.free.shrink_to(16);
            self.by_id.shrink_to(16);
            self.by_key.shrink_to(16);
            self.by_node.shrink_to(16);
            self.head = NONE_SLOT;
            self.tail = NONE_SLOT;
        }
    }

    fn iter(&self) -> ProgramIter<'_> {
        ProgramIter {
            slots: &self.slots,
            cur: self.head,
        }
    }
}

struct ProgramIter<'a> {
    slots: &'a [ProgramSlot],
    cur: u32,
}

impl<'a> Iterator for ProgramIter<'a> {
    type Item = &'a Program;

    fn next(&mut self) -> Option<Self::Item> {
        while self.cur != NONE_SLOT {
            let slot = self.slots.get(self.cur as usize)?;
            self.cur = slot.next;
            if let Some(ref program) = slot.program {
                return Some(program);
            }
        }
        None
    }
}

/// The state of one part of a composite animation.
#[derive(Debug, Clone)]
enum Step {
    Run {
        node: NodeId,
        driver: Driver,
        /// The animation once started.
        leaf: Option<AnimationId>,
    },
    Sequence {
        steps: Vec<Step>,
        index: usize,
        /// When the current step starts.
        at: Option<f64>,
    },
    Parallel {
        steps: Vec<Step>,
        ends: Vec<Option<(bool, f64)>>,
        stop_together: bool,
        at: Option<f64>,
    },
    Delay {
        ms: f32,
        until: Option<f64>,
    },
    Loop {
        template: Composite,
        current: Box<Step>,
        runs: u32,
        iterations: Option<u32>,
        reset: bool,
        /// Values at the start, restored before each run with `reset`.
        initial: Option<Vec<(NodeId, f32)>>,
        /// When the current run starts.
        at: Option<f64>,
    },
}

/// How a step ended: completed (or stopped) and when.
type End = (bool, f64);

/// [`warn_out_of_range`](super::driver::warn_out_of_range) for every
/// driver of a composite, and a delay that is not a number: once when it
/// starts, not on each pass of a loop.
fn warn_composite_out_of_range(spec: &Composite) {
    match spec {
        Composite::Run { driver, .. } => super::driver::warn_out_of_range(driver),
        Composite::Sequence(children) | Composite::Parallel { children, .. } => {
            children.iter().for_each(warn_composite_out_of_range);
        }
        Composite::Delay(ms) if ms.is_nan() => {
            log::warn!("animation delay out of range (NaN): no delay");
        }
        Composite::Delay(_) => {}
        Composite::Loop { child, .. } => warn_composite_out_of_range(child),
    }
}

impl Step {
    fn new(spec: &Composite) -> Step {
        match spec {
            Composite::Run { node, driver } => Step::Run {
                node: *node,
                driver: *driver,
                leaf: None,
            },
            Composite::Sequence(children) => Step::Sequence {
                steps: children.iter().map(Step::new).collect(),
                index: 0,
                at: None,
            },
            Composite::Parallel {
                children,
                stop_together,
            } => Step::Parallel {
                steps: children.iter().map(Step::new).collect(),
                ends: vec![None; children.len()],
                stop_together: *stop_together,
                at: None,
            },
            // A NaN delay never ended (`at + NaN`): it is none. An infinite
            // one is the app's to wait out.
            Composite::Delay(ms) => Step::Delay {
                ms: if ms.is_nan() { 0.0 } else { *ms },
                until: None,
            },
            Composite::Loop {
                child,
                iterations,
                reset,
            } => Step::Loop {
                template: (**child).clone(),
                current: Box::new(Step::new(child)),
                runs: 0,
                iterations: *iterations,
                reset: *reset,
                initial: None,
                at: None,
            },
        }
    }

    /// Runs as far as possible at `now`; a step that has not started yet
    /// starts at `at` (the exact end of the step before it, possibly a
    /// little in the past). `Some` once over.
    fn advance(
        &mut self,
        g: &mut Graph,
        now: f64,
        at: f64,
        finished: &mut Vec<Finished>,
    ) -> Option<End> {
        match self {
            Step::Run { node, driver, leaf } => match *leaf {
                None => {
                    let id = g.next_leaf.max(LEAF_IDS);
                    g.next_leaf = id.wrapping_add(1).max(LEAF_IDS);
                    if !g.start(*node, id, *driver, Some(at), finished) {
                        // The value is gone (released): the composite
                        // cannot go on (a loop would spin forever).
                        return Some((false, at));
                    }
                    g.started.push(*node);
                    *leaf = Some(id);
                    None
                }
                Some(id) => {
                    let (ok, end) = g.leaf_ends.remove(&id)?;
                    Some((ok, end))
                }
            },
            Step::Sequence {
                steps,
                index,
                at: start,
            } => {
                let mut at = *start.get_or_insert(at);
                loop {
                    let Some(step) = steps.get_mut(*index) else {
                        return Some((true, at));
                    };
                    match step.advance(g, now, at, finished)? {
                        (true, end) => {
                            *index += 1;
                            at = end;
                            *start = Some(end);
                        }
                        (false, end) => return Some((false, end)),
                    }
                }
            }
            Step::Parallel {
                steps,
                ends,
                stop_together,
                at: start,
            } => {
                let at = *start.get_or_insert(at);
                let mut interrupted = false;
                for (step, end) in steps.iter_mut().zip(ends.iter_mut()) {
                    if end.is_none() {
                        *end = step.advance(g, now, at, finished);
                        interrupted |= matches!(*end, Some((false, _)));
                    }
                }
                if interrupted && *stop_together {
                    for (step, end) in steps.iter_mut().zip(ends.iter()) {
                        if end.is_none() {
                            step.stop(g, PreserveVelocity::None, finished);
                        }
                    }
                    return Some((false, now));
                }
                let mut last = at;
                for end in ends.iter() {
                    let (_, t) = (*end)?;
                    last = last.max(t);
                }
                Some((ends.iter().all(|e| matches!(e, Some((true, _)))), last))
            }
            Step::Delay { ms, until } => {
                let until = *until.get_or_insert(at + *ms as f64 / 1000.0);
                (now >= until).then_some((true, until))
            }
            Step::Loop {
                template,
                current,
                runs,
                iterations,
                reset,
                initial,
                at: start,
            } => {
                if *reset && initial.is_none() {
                    let mut nodes = Vec::new();
                    template.nodes(&mut nodes);
                    *initial = Some(
                        nodes
                            .into_iter()
                            .filter_map(|n| Some((n, g.value(n)?)))
                            .collect(),
                    );
                }
                let mut at = *start.get_or_insert(at);
                // Runs that take no time (zero durations) must not spin.
                for _ in 0..64 {
                    match current.advance(g, now, at, finished)? {
                        (false, end) => return Some((false, end)),
                        (true, end) => {
                            *runs += 1;
                            if iterations.is_some_and(|n| *runs >= n) {
                                return Some((true, end));
                            }
                            if let Some(values) = initial {
                                for &(node, value) in values.iter() {
                                    g.set(node, value, finished);
                                }
                            }
                            **current = Step::new(template);
                            at = end;
                            *start = Some(end);
                        }
                    }
                }
                None
            }
        }
    }

    /// When something in what runs now happens next (seconds; see
    /// [`Graph::deadline`]): the end of the step that runs, `now` for one
    /// that has to start or has ended.
    fn deadline(&self, g: &Graph, now: f64) -> Option<f64> {
        match self {
            Step::Run { node, leaf, .. } => match *leaf {
                Some(id) if g.running_id(*node) == Some(id) => {
                    g.running(*node).map(|r| r.deadline(now))
                }
                _ => Some(now),
            },
            Step::Sequence { steps, index, .. } => {
                steps.get(*index).map_or(Some(now), |s| s.deadline(g, now))
            }
            Step::Parallel { steps, ends, .. } => steps
                .iter()
                .zip(ends)
                .filter(|(_, end)| end.is_none())
                .filter_map(|(step, _)| step.deadline(g, now))
                .reduce(f64::min),
            Step::Delay { until, .. } => Some(until.unwrap_or(now)),
            Step::Loop { current, .. } => current.deadline(g, now),
        }
    }

    /// Whether this step is guaranteed to finish with `(false, _)` once its
    /// remaining active work ends (because a `Parallel { stop_together: false }`
    /// branch was already cancelled while surviving siblings finish).
    fn is_draining(&self) -> bool {
        match self {
            Step::Run { .. } | Step::Delay { .. } => false,
            Step::Sequence { steps, index, .. } => steps.get(*index).is_some_and(Step::is_draining),
            Step::Parallel { steps, ends, .. } => {
                ends.iter().any(|e| matches!(e, Some((false, _))))
                    || steps
                        .iter()
                        .zip(ends)
                        .any(|(s, end)| end.is_none() && s.is_draining())
            }
            Step::Loop { current, .. } => current.is_draining(),
        }
    }

    /// Whether what runs now never ends by itself: it runs in a loop
    /// without a number of iterations (every unfinished part of a parallel
    /// does).
    fn endless(&self) -> bool {
        match self {
            Step::Run { .. } | Step::Delay { .. } => false,
            Step::Sequence { steps, index, .. } => steps.get(*index).is_some_and(Step::endless),
            Step::Parallel { steps, ends, .. } => {
                let mut running = steps
                    .iter()
                    .zip(ends)
                    .filter(|(_, end)| end.is_none())
                    .peekable();
                running.peek().is_some() && running.all(|(step, _)| step.endless())
            }
            Step::Loop {
                iterations,
                current,
                ..
            } => (iterations.is_none() && !current.is_draining()) || current.endless(),
        }
    }

    /// Moves the times it has started at (and what it runs) `by` seconds
    /// later: a composite counting from its first display frame
    /// ([`Graph::tick_frame`]).
    fn shift(&mut self, g: &mut Graph, by: f64) {
        match self {
            Step::Run {
                node,
                leaf: Some(id),
                ..
            } => {
                if let Some(Node::Value {
                    running: Some(r), ..
                }) = g.node_mut(*node)
                    && r.id == *id
                {
                    r.shift(by);
                }
            }
            Step::Run { .. } => {}
            Step::Delay { until, .. } => {
                if let Some(until) = until {
                    *until += by;
                }
            }
            Step::Sequence { steps, index, at } => {
                if let Some(at) = at {
                    *at += by;
                }
                if let Some(step) = steps.get_mut(*index) {
                    step.shift(g, by);
                }
            }
            Step::Parallel {
                steps, ends, at, ..
            } => {
                if let Some(at) = at {
                    *at += by;
                }
                for (step, end) in steps.iter_mut().zip(ends.iter_mut()) {
                    match end {
                        Some((_, t)) => *t += by,
                        None => step.shift(g, by),
                    }
                }
            }
            Step::Loop { current, at, .. } => {
                if let Some(at) = at {
                    *at += by;
                }
                current.shift(g, by);
            }
        }
    }

    /// Stops what runs (values stay where they are). Nodes matched by
    /// `preserve` keep their current velocity so an immediate replacement
    /// driver inherits their momentum.
    fn stop(
        &mut self,
        g: &mut Graph,
        preserve: PreserveVelocity<'_>,
        finished: &mut Vec<Finished>,
    ) {
        match self {
            Step::Run {
                node,
                leaf: Some(id),
                ..
            } => {
                if g.running_id(*node) == Some(*id) {
                    g.stop_node(*node, preserve.contains(*node), finished);
                }
            }
            Step::Run {
                node, leaf: None, ..
            } => {
                if !preserve.contains(*node) {
                    g.clear_idle_velocity(*node);
                }
            }
            Step::Delay { .. } => {}
            Step::Sequence { steps, index, .. } => {
                if let Some(rest) = steps.get_mut(*index..) {
                    for step in rest {
                        step.stop(g, preserve, finished);
                    }
                }
            }
            Step::Parallel { steps, ends, .. } => {
                for (step, end) in steps.iter_mut().zip(ends.iter()) {
                    if end.is_none() {
                        step.stop(g, preserve, finished);
                    }
                }
            }
            Step::Loop { current, .. } => current.stop(g, preserve, finished),
        }
    }

    /// Whether this step already owns the running leaf on `target` (or already
    /// has its ended leaf queued in `leaf_ends` to be routed on the next tick).
    fn has_active_leaf(&self, target: NodeId, g: &Graph) -> bool {
        match self {
            Step::Run {
                node,
                leaf: Some(id),
                ..
            } => {
                *node == target
                    && (g.running_id(*node) == Some(*id) || g.leaf_ends.contains_key(id))
            }
            Step::Run { .. } | Step::Delay { .. } => false,
            Step::Sequence { steps, index, .. } => steps
                .get(*index)
                .is_some_and(|s| s.has_active_leaf(target, g)),
            Step::Parallel { steps, ends, .. } => steps
                .iter()
                .zip(ends)
                .any(|(s, end)| end.is_none() && s.has_active_leaf(target, g)),
            Step::Loop { current, .. } => current.has_active_leaf(target, g),
        }
    }

    /// Whether any step in this subtree (completed or remaining) references `target`.
    fn mentions_node(&self, target: NodeId) -> bool {
        match self {
            Step::Run { node, .. } => *node == target,
            Step::Delay { .. } => false,
            Step::Sequence { steps, .. } | Step::Parallel { steps, .. } => {
                steps.iter().any(|s| s.mentions_node(target))
            }
            Step::Loop {
                template, current, ..
            } => current.mentions_node(target) || composite_targets_node(template, target),
        }
    }

    /// Whether any remaining step in this subtree still has a `Run` to execute.
    fn has_remaining_run(&self) -> bool {
        match self {
            Step::Run { .. } => true,
            Step::Delay { .. } => false,
            Step::Sequence { steps, index, .. } => steps
                .get(*index..)
                .is_some_and(|rest| rest.iter().any(Step::has_remaining_run)),
            Step::Parallel { steps, ends, .. } => steps
                .iter()
                .zip(ends)
                .any(|(s, end)| end.is_none() && s.has_remaining_run()),
            Step::Loop {
                template,
                current,
                runs,
                iterations,
                ..
            } => {
                current.has_remaining_run()
                    || (iterations.is_none_or(|n| runs.saturating_add(1) < n)
                        && composite_has_run(template))
            }
        }
    }

    /// Whether remaining steps will animate `target`, or are a trailing delay
    /// hold after earlier steps animated `target`.
    fn targets_node(&self, target: NodeId) -> bool {
        match self {
            Step::Run { node, .. } => *node == target,
            Step::Delay { .. } => false,
            Step::Sequence { steps, index, .. } => {
                let Some(rest) = steps.get(*index..) else {
                    return false;
                };
                if rest.iter().any(|s| s.targets_node(target)) {
                    return true;
                }
                !rest.iter().any(Step::has_remaining_run)
                    && steps[..*index].iter().any(|s| s.mentions_node(target))
            }
            Step::Parallel { steps, ends, .. } => steps
                .iter()
                .zip(ends)
                .any(|(s, end)| end.is_none() && s.targets_node(target)),
            Step::Loop {
                template,
                current,
                runs,
                iterations,
                ..
            } => {
                current.targets_node(target)
                    || (iterations.is_none_or(|n| runs.saturating_add(1) < n)
                        && composite_targets_node(template, target))
            }
        }
    }

    /// Cancels pending work in this step targeting `target` when no active leaf
    /// on `target` already tracks it.
    fn interrupt_pending(
        &mut self,
        target: NodeId,
        preserve: PreserveVelocity<'_>,
        g: &mut Graph,
        finished: &mut Vec<Finished>,
    ) -> PendingInterrupt {
        match self {
            Step::Run { node, leaf, .. } => {
                if *node == target && leaf.is_none() {
                    if !preserve.contains(*node) {
                        g.clear_idle_velocity(*node);
                    }
                    PendingInterrupt::Interrupted
                } else {
                    PendingInterrupt::None
                }
            }
            Step::Delay { .. } => PendingInterrupt::None,
            Step::Sequence { steps, index, .. } => {
                let i = *index;
                let Some((cur, rest)) = steps.get_mut(i..).and_then(<[Step]>::split_first_mut)
                else {
                    return PendingInterrupt::None;
                };
                match cur.interrupt_pending(target, preserve, g, finished) {
                    PendingInterrupt::None => {}
                    PendingInterrupt::Draining => {
                        let keep = PreserveVelocity::Step {
                            inner: &preserve,
                            active: cur,
                        };
                        for step in rest {
                            step.stop(g, keep, finished);
                        }
                        return PendingInterrupt::Draining;
                    }
                    PendingInterrupt::Interrupted => {
                        for step in rest {
                            step.stop(g, preserve, finished);
                        }
                        return PendingInterrupt::Interrupted;
                    }
                }
                if cur.has_active_leaf(target, g) {
                    return PendingInterrupt::None;
                }
                let later_targets = steps[i + 1..].iter().any(|s| s.targets_node(target));
                let trailing_hold = !steps[i..].iter().any(Step::has_remaining_run)
                    && steps[..i].iter().any(|s| s.mentions_node(target));
                if later_targets || trailing_hold {
                    for step in &mut steps[i..] {
                        step.stop(g, preserve, finished);
                    }
                    return PendingInterrupt::Interrupted;
                }
                PendingInterrupt::None
            }
            Step::Parallel {
                steps,
                ends,
                stop_together,
                ..
            } => {
                let mut interrupted = false;
                let mut draining = ends.iter().any(|e| matches!(e, Some((false, _))));
                for (step, end) in steps.iter_mut().zip(ends.iter_mut()) {
                    if end.is_none() {
                        match step.interrupt_pending(target, preserve, g, finished) {
                            PendingInterrupt::Interrupted => {
                                *end = Some((false, 0.0));
                                interrupted = true;
                            }
                            PendingInterrupt::Draining => {
                                draining = true;
                            }
                            PendingInterrupt::None => {}
                        }
                    }
                }
                if interrupted && *stop_together {
                    for (step, end) in steps.iter_mut().zip(ends.iter()) {
                        if end.is_none() {
                            step.stop(g, preserve, finished);
                        }
                    }
                    return PendingInterrupt::Interrupted;
                }
                if interrupted && ends.iter().all(Option::is_some) {
                    return PendingInterrupt::Interrupted;
                }
                if interrupted || draining {
                    PendingInterrupt::Draining
                } else {
                    PendingInterrupt::None
                }
            }
            Step::Loop {
                template,
                current,
                runs,
                iterations,
                ..
            } => {
                match current.interrupt_pending(target, preserve, g, finished) {
                    PendingInterrupt::None => {}
                    status => return status,
                }
                if current.has_active_leaf(target, g) {
                    return PendingInterrupt::None;
                }
                if iterations.is_none_or(|n| runs.saturating_add(1) < n)
                    && composite_targets_node(template, target)
                {
                    current.stop(g, preserve, finished);
                    return PendingInterrupt::Interrupted;
                }
                PendingInterrupt::None
            }
        }
    }
}

/// Outcome of cancelling pending work for a node inside a [`Step`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingInterrupt {
    /// No pending step in this subtree was affected.
    None,
    /// A `Parallel { stop_together: false }` branch has been cancelled while
    /// surviving siblings are still finishing; enclosing `Sequence` and `Loop`
    /// steps will receive `(false, _)` once they end and must not abort them.
    Draining,
    /// This step is cancelled and its enclosing program or step should stop.
    Interrupted,
}

/// Nodes whose velocity should be preserved when stopping a superseded leaf
/// because an incoming operation or surviving branch will immediately start a
/// driver on them.
#[derive(Clone, Copy)]
enum PreserveVelocity<'a> {
    None,
    Node(NodeId),
    Composite(&'a Composite),
    Step {
        inner: &'a PreserveVelocity<'a>,
        active: &'a Step,
    },
}

impl PreserveVelocity<'_> {
    fn contains(self, node: NodeId) -> bool {
        match self {
            PreserveVelocity::None => false,
            PreserveVelocity::Node(n) => n == node,
            PreserveVelocity::Composite(spec) => composite_starts_immediately(spec, node),
            PreserveVelocity::Step { inner, active } => {
                inner.contains(node) || active.targets_node(node)
            }
        }
    }
}

fn composite_starts_immediately(spec: &Composite, target: NodeId) -> bool {
    match spec {
        Composite::Run { node, .. } => *node == target,
        Composite::Delay(_) => false,
        Composite::Parallel { children, .. } => children
            .iter()
            .any(|c| composite_starts_immediately(c, target)),
        Composite::Loop { child, .. } => composite_starts_immediately(child, target),
        Composite::Sequence(children) => {
            for child in children {
                if composite_starts_immediately(child, target) {
                    return true;
                }
                if !composite_finishes_immediately(child) {
                    return false;
                }
            }
            false
        }
    }
}

fn composite_finishes_immediately(spec: &Composite) -> bool {
    match spec {
        Composite::Delay(ms) => ms.is_nan() || *ms <= 0.0,
        Composite::Run {
            driver:
                Driver::Timing {
                    duration_ms,
                    delay_ms,
                    ..
                },
            ..
        } => {
            (duration_ms.is_nan() || *duration_ms <= 0.0) && (delay_ms.is_nan() || *delay_ms <= 0.0)
        }
        Composite::Run { .. } => false,
        Composite::Sequence(children) | Composite::Parallel { children, .. } => {
            children.iter().all(composite_finishes_immediately)
        }
        Composite::Loop {
            child, iterations, ..
        } => iterations.is_some_and(|n| n <= 64) && composite_finishes_immediately(child),
    }
}

fn composite_targets_node(spec: &Composite, target: NodeId) -> bool {
    match spec {
        Composite::Run { node, .. } => *node == target,
        Composite::Sequence(children) | Composite::Parallel { children, .. } => {
            children.iter().any(|c| composite_targets_node(c, target))
        }
        Composite::Delay(_) => false,
        Composite::Loop { child, .. } => composite_targets_node(child, target),
    }
}

fn composite_has_run(spec: &Composite) -> bool {
    match spec {
        Composite::Run { .. } => true,
        Composite::Sequence(children) | Composite::Parallel { children, .. } => {
            children.iter().any(composite_has_run)
        }
        Composite::Delay(_) => false,
        Composite::Loop { child, .. } => composite_has_run(child),
    }
}

impl Graph {
    /// A graph that records invalidated node ids for [`Graph::drain_dirty`].
    pub fn new_tracked() -> Self {
        Self {
            track_dirty: true,
            ..Self::default()
        }
    }

    /// Moves the node ids invalidated since the last call into `out`.
    pub fn drain_dirty(&mut self, out: &mut Vec<NodeId>) {
        self.drained_epoch = self.epoch;
        out.append(&mut self.dirty_nodes);
    }

    /// Applies an op. Interrupted animations are pushed to `finished`.
    pub fn apply(&mut self, op: AnimationOp, finished: &mut Vec<Finished>) {
        self.apply_op(op, finished);
        self.route_leaf_ends(finished);
    }

    /// Marks `id` and every node that transitively depends on it dirty.
    fn mark_dirty(&mut self, id: NodeId) {
        if let Some(&slot) = self.index.get(&id) {
            self.mark_dirty_slot(slot);
        }
    }

    /// Marks the node at `root` and all of its transitive dependents dirty.
    /// Skips subtrees that are already dirty (and already recorded since the
    /// last [`Graph::drain_dirty`] when `track_dirty` is enabled).
    fn mark_dirty_slot(&mut self, root: u32) {
        let Some(slot) = self.slots.get(root as usize).and_then(Option::as_ref) else {
            return;
        };
        let track = self.track_dirty;
        if slot.dirty.get() && (!track || slot.dirty_epoch > self.drained_epoch) {
            return;
        }
        self.epoch += 1;
        let epoch = self.epoch;
        self.dirty_stack.clear();
        self.dirty_stack.push(root);
        while let Some(s) = self.dirty_stack.pop() {
            let Some(slot) = self.slots.get_mut(s as usize).and_then(Option::as_mut) else {
                continue;
            };
            if slot.dirty.get() && (!track || slot.dirty_epoch > self.drained_epoch) {
                continue;
            }
            slot.dirty.set(true);
            if track && slot.dirty_epoch <= self.drained_epoch {
                self.dirty_nodes.push(slot.id);
            }
            slot.dirty_epoch = epoch;
            self.dirty_stack.extend_from_slice(&slot.dependents);
        }
    }

    /// Adds reverse edge `input_id -> (dep_slot, dep_id)`.
    fn add_edge(&mut self, input_id: NodeId, dep_slot: u32, dep_id: NodeId) {
        if input_id == dep_id {
            return;
        }
        if let Some(&in_slot) = self.index.get(&input_id) {
            if let Some(slot) = self.slots[in_slot as usize].as_mut()
                && !slot.dependents.contains(&dep_slot)
            {
                slot.dependents.push(dep_slot);
            }
        } else {
            let deps = self.pending_dependents.entry(input_id).or_default();
            if !deps.contains(&dep_id) {
                deps.push(dep_id);
            }
        }
    }

    /// Removes reverse edge `input_id -> (dep_slot, dep_id)`.
    fn remove_edge(&mut self, input_id: NodeId, dep_slot: u32, dep_id: NodeId) {
        if input_id == dep_id {
            return;
        }
        if let Some(&in_slot) = self.index.get(&input_id) {
            if let Some(slot) = self.slots[in_slot as usize].as_mut()
                && let Some(pos) = slot.dependents.iter().position(|&d| d == dep_slot)
            {
                slot.dependents.swap_remove(pos);
            }
        } else if let Some(deps) = self.pending_dependents.get_mut(&input_id) {
            if let Some(pos) = deps.iter().position(|&d| d == dep_id) {
                deps.swap_remove(pos);
            }
            if deps.is_empty() {
                self.pending_dependents.remove(&input_id);
            }
        }
    }

    /// Ends of composite steps go to their programs, not to JS.
    fn route_leaf_ends(&mut self, finished: &mut Vec<Finished>) {
        if finished.iter().any(|f| f.animation >= LEAF_IDS) {
            if !self.programs.is_empty() || self.advancing {
                // Interrupted: when does not matter (the program stops).
                for f in finished.iter().filter(|f| f.animation >= LEAF_IDS) {
                    self.leaf_ends.insert(f.animation, (f.finished, 0.0));
                }
            }
            finished.retain(|f| f.animation < LEAF_IDS);
        }
    }

    /// Cancels composite programs waiting to animate `node` without an active
    /// leaf on it (queued before the first tick, waiting in a delay, or in a
    /// trailing delay hold). Programs that already own `node`'s running leaf
    /// are left to finish through `leaf_ends` so replacement drivers keep its
    /// velocity; sibling leaves cancelled alongside a pending branch also keep
    /// their velocity for nodes matched by `preserve`.
    fn interrupt_pending(
        &mut self,
        node: NodeId,
        preserve: PreserveVelocity<'_>,
        finished: &mut Vec<Finished>,
    ) {
        if self.advancing || self.programs.is_empty() {
            return;
        }
        let Some(list) = self.programs.by_node.get(&node) else {
            return;
        };
        if list.is_empty() {
            return;
        }
        let mut candidates = std::mem::take(&mut self.scratch_programs);
        candidates.clear();
        candidates.extend_from_slice(list);
        if candidates.len() > 1 {
            candidates.sort_unstable_by_key(|&idx| self.programs.slot_seq(idx).unwrap_or(u64::MAX));
        }
        for &idx in &candidates {
            let Some(mut p) = self.programs.take_program(idx) else {
                continue;
            };
            if p.root.has_active_leaf(node, self) {
                self.programs.put_program(idx, p);
                continue;
            }
            if p.root.interrupt_pending(node, preserve, self, finished)
                == PendingInterrupt::Interrupted
            {
                finished.push(Finished::new(p.id, false));
                self.unlink_program(idx, &p);
            } else {
                self.programs.put_program(idx, p);
            }
        }
        candidates.clear();
        self.scratch_programs = candidates;
    }

    fn apply_op(&mut self, op: AnimationOp, finished: &mut Vec<Finished>) {
        match op {
            AnimationOp::CreateValue { node, value } => self.insert(
                node,
                Node::Value {
                    value,
                    offset: 0.0,
                    velocity: 0.0,
                    running: None,
                },
            ),
            AnimationOp::CreateInterpolate {
                node,
                input,
                input_range,
                output,
                extrapolate_left,
                extrapolate_right,
                easing,
            } => self.insert(
                node,
                Node::Interpolate {
                    input: Input::new(input),
                    ascending: input_range.windows(2).all(|w| w[0] <= w[1]),
                    input_range,
                    output,
                    extrapolate: (extrapolate_left, extrapolate_right),
                    easing,
                },
            ),
            AnimationOp::CreateDiffClamp {
                node,
                input,
                min,
                max,
                snap,
            } => self.insert(
                node,
                Node::DiffClamp {
                    input: Input::new(input),
                    min: min.into(),
                    max: max.into(),
                    state: Cell::new(None),
                    snap,
                    snapping: Cell::new(None),
                },
            ),
            AnimationOp::CreateMath { node, op, a, b } => self.insert(
                node,
                Node::Math {
                    op,
                    a: a.into(),
                    b: b.into(),
                },
            ),
            AnimationOp::Set { node, value } => self.set(node, value, finished),
            AnimationOp::Adjust {
                node,
                factor,
                offset,
            } => {
                if let Some(value) = self.value(node) {
                    self.set(node, value * factor + offset, finished);
                }
            }
            AnimationOp::SetOutput { node, output } => {
                if let Some(&i) = self.index.get(&node)
                    && let Some(slot) = self.slots[i as usize].as_mut()
                    && let Node::Interpolate {
                        input_range,
                        output: current,
                        ..
                    } = &mut slot.node
                    && output_len(&output) == input_range.len()
                {
                    *current = output;
                    self.mark_dirty_slot(i);
                }
            }
            AnimationOp::Start {
                node,
                animation,
                driver,
            } => {
                super::driver::warn_out_of_range(&driver);
                self.interrupt_pending(node, PreserveVelocity::Node(node), finished);
                self.start(node, animation, driver, None, finished);
            }
            AnimationOp::StartComposite {
                animation,
                key,
                spec,
            } => {
                warn_composite_out_of_range(&spec);
                let mut nodes = Vec::new();
                spec.nodes(&mut nodes);
                let preserve = PreserveVelocity::Composite(&spec);
                for &node in &nodes {
                    self.interrupt_pending(node, preserve, finished);
                }
                let values = nodes
                    .iter()
                    .filter_map(|&n| Some((n, self.value(n)?)))
                    .collect();
                self.baselines.insert(key, values);
                self.programs.push(Program {
                    id: animation,
                    key,
                    seq: 0,
                    nodes,
                    root: Step::new(&spec),
                    at: None,
                    first_frame: None,
                    frame_rate: spec.frame_rate(),
                });
                self.drivers_epoch += 1;
            }
            AnimationOp::ResetComposite { key } => {
                if let Some(mut slots) = self.programs.by_key.get(&key).cloned() {
                    if slots.len() > 1 {
                        slots.sort_unstable_by_key(|&idx| {
                            self.programs.slot_seq(idx).unwrap_or(u64::MAX)
                        });
                    }
                    for idx in slots {
                        if let Some(mut program) = self.programs.take_program(idx) {
                            self.unlink_program(idx, &program);
                            program.root.stop(self, PreserveVelocity::None, finished);
                            finished.push(Finished {
                                animation: program.id,
                                finished: false,
                                value: None,
                            });
                        }
                    }
                }
                if let Some(values) = self.baselines.remove(&key) {
                    for &(node, value) in &values {
                        self.set(node, value, finished);
                    }
                    self.baselines.insert(key, values);
                }
            }
            AnimationOp::ReleaseComposite { key } => {
                self.baselines.remove(&key);
            }
            AnimationOp::Stop { node } => {
                self.interrupt_pending(node, PreserveVelocity::None, finished);
                self.stop(node, finished);
            }
            AnimationOp::StopAnimation { animation } => {
                if let Some(&idx) = self.programs.by_id.get(&animation)
                    && let Some(mut program) = self.programs.take_program(idx)
                {
                    self.unlink_program(idx, &program);
                    program.root.stop(self, PreserveVelocity::None, finished);
                    finished.push(Finished::new(animation, false));
                }
            }
            AnimationOp::Release { node } => {
                self.interrupt_pending(node, PreserveVelocity::None, finished);
                self.stop(node, finished);
                self.remove(node);
            }
            AnimationOp::SetOffset { node, offset: new } => {
                if let Some(&i) = self.index.get(&node)
                    && let Some(slot) = self.slots[i as usize].as_mut()
                    && let Node::Value { offset, .. } = &mut slot.node
                    && offset.to_bits() != new.to_bits()
                {
                    *offset = new;
                    self.mark_dirty_slot(i);
                }
            }
            AnimationOp::FlattenOffset { node } => {
                if let Some(&i) = self.index.get(&node)
                    && let Some(slot) = self.slots[i as usize].as_mut()
                    && let Node::Value { value, offset, .. } = &mut slot.node
                {
                    *value += std::mem::take(offset);
                    self.mark_dirty_slot(i);
                }
            }
            AnimationOp::ExtractOffset { node } => {
                if let Some(&i) = self.index.get(&node)
                    && let Some(slot) = self.slots[i as usize].as_mut()
                    && let Node::Value { value, offset, .. } = &mut slot.node
                {
                    *offset += std::mem::take(value);
                    self.mark_dirty_slot(i);
                }
            }
            AnimationOp::Read { node, request } => finished.push(Finished {
                animation: request,
                finished: true,
                value: Some(self.eval(node).number()),
            }),
            AnimationOp::SetInputScale { scale } => {
                self.input_scale =
                    (scale.is_finite() && scale > 0.0 && scale != 1.0).then_some(scale);
            }
        }
    }

    fn unlink_program(&mut self, idx: u32, program: &Program) {
        self.programs.unlink_removed(idx, program);
        self.drivers_epoch += 1;
    }

    fn push_animating(&mut self, slot_idx: u32, node: NodeId) {
        let Some(slot) = self.slots[slot_idx as usize].as_mut() else {
            return;
        };
        if slot.animating_pos == NONE_SLOT {
            slot.animating_pos = self.animating.len() as u32;
            self.animating.push(node);
            self.drivers_epoch += 1;
        }
    }

    fn remove_animating(&mut self, node: NodeId) {
        let Some(&slot_idx) = self.index.get(&node) else {
            return;
        };
        let Some(slot) = self.slots[slot_idx as usize].as_mut() else {
            return;
        };
        let pos = slot.animating_pos;
        if pos == NONE_SLOT {
            return;
        }
        slot.animating_pos = NONE_SLOT;
        self.remove_animating_at(pos as usize);
    }

    fn remove_animating_at(&mut self, pos: usize) {
        self.animating.swap_remove(pos);
        self.drivers_epoch += 1;
        if let Some(&moved_node) = self.animating.get(pos)
            && let Some(&moved_slot) = self.index.get(&moved_node)
            && let Some(slot) = self.slots[moved_slot as usize].as_mut()
        {
            slot.animating_pos = pos as u32;
        }
    }

    fn remove_snap(&mut self, id: NodeId) {
        if !self.snaps.is_empty()
            && let Some(pos) = self.snaps.iter().position(|&n| n == id)
        {
            self.snaps.swap_remove(pos);
            self.drivers_epoch += 1;
        }
    }

    /// Starts `driver` on value `node` (at `start`, or on the next tick),
    /// replacing its animation. False if there is no such value.
    fn start(
        &mut self,
        node: NodeId,
        animation: AnimationId,
        driver: Driver,
        start: Option<f64>,
        finished: &mut Vec<Finished>,
    ) -> bool {
        let Some(&slot_idx) = self.index.get(&node) else {
            return false;
        };
        let Some(Node::Value {
            value,
            velocity,
            running,
            ..
        }) = self.slots[slot_idx as usize]
            .as_mut()
            .map(|slot| &mut slot.node)
        else {
            return false;
        };
        let mut new = Running::new(animation, driver, *value, *velocity);
        // Replacing one in motion, it goes on from that one's last frame,
        // where `value` and `velocity` were taken: started on the next
        // frame instead, a value retargeted on every frame (one following
        // the pointer) would never move.
        if let Some(start) = start.or_else(|| running.as_ref().and_then(Running::last_step)) {
            new = new.starting_at(start);
        }
        if let Some(old) = running.replace(new) {
            finished.push(Finished {
                animation: old.id,
                finished: false,
                value: None,
            });
        }
        self.push_animating(slot_idx, node);
        true
    }

    /// The animation running on value `node`.
    fn running_id(&self, node: NodeId) -> Option<AnimationId> {
        match self.node(node) {
            Some(Node::Value {
                running: Some(r), ..
            }) => Some(r.id),
            _ => None,
        }
    }

    fn insert(&mut self, id: NodeId, node: Node) {
        let (new_inputs, new_len) = node.inputs();
        let is_snap = matches!(node, Node::DiffClamp { snap: true, .. });
        if let Some(&i) = self.index.get(&id) {
            let (old_inputs, old_len, was_snap) =
                self.slots[i as usize]
                    .as_ref()
                    .map_or(([None; 3], 0, false), |s| {
                        let (inputs, len) = s.node.inputs();
                        (
                            inputs,
                            len,
                            matches!(s.node, Node::DiffClamp { snap: true, .. }),
                        )
                    });
            for input_id in old_inputs[..old_len].iter().flatten() {
                self.remove_edge(*input_id, i, id);
            }
            let (dependents, dirty_epoch, old_anim_pos) =
                self.slots[i as usize].take().map_or_else(
                    || (Vec::new(), 0, NONE_SLOT),
                    |old| (old.dependents, old.dirty_epoch, old.animating_pos),
                );
            if old_anim_pos != NONE_SLOT {
                self.remove_animating_at(old_anim_pos as usize);
            }
            if was_snap {
                self.remove_snap(id);
                if !is_snap && let Some(pos) = self.snap_clamps.iter().position(|&n| n == id) {
                    self.snap_clamps.swap_remove(pos);
                }
            } else if is_snap {
                self.snap_clamps.push(id);
            }
            self.slots[i as usize] = Some(Slot {
                id,
                node,
                value: Cell::new(AnimationValue::Number(0.0)),
                dirty: Cell::new(false),
                dirty_epoch,
                animating_pos: NONE_SLOT,
                dependents,
            });
            for input_id in new_inputs[..new_len].iter().flatten() {
                self.add_edge(*input_id, i, id);
            }
            self.mark_dirty_slot(i);
            return;
        }
        let mut dependents = Vec::new();
        if let Some(pending) = self.pending_dependents.remove(&id) {
            for dep_id in pending {
                if let Some(&dep_slot) = self.index.get(&dep_id)
                    && !dependents.contains(&dep_slot)
                {
                    dependents.push(dep_slot);
                }
            }
        }
        let slot = Slot {
            id,
            node,
            value: Cell::new(AnimationValue::Number(0.0)),
            dirty: Cell::new(false),
            dirty_epoch: 0,
            animating_pos: NONE_SLOT,
            dependents,
        };
        let i = match self.free.pop() {
            Some(i) => {
                self.slots[i as usize] = Some(slot);
                i
            }
            None => {
                self.slots.push(Some(slot));
                (self.slots.len() - 1) as u32
            }
        };
        self.index.insert(id, i);
        if is_snap {
            self.snap_clamps.push(id);
        }
        for input_id in new_inputs[..new_len].iter().flatten() {
            self.add_edge(*input_id, i, id);
        }
        self.mark_dirty_slot(i);
    }

    /// Releases node `id`; once most slots are free, the nodes move
    /// together and give back what a crowd of nodes, since released, took.
    fn remove(&mut self, id: NodeId) {
        let Some(&i) = self.index.get(&id) else {
            return;
        };
        // Readers of `id` will now evaluate it to 0, and any binding directly
        // referencing `id` sees the change too.
        self.mark_dirty_slot(i);
        self.index.remove(&id);
        let Some(slot) = self.slots[i as usize].take() else {
            return;
        };
        if slot.animating_pos != NONE_SLOT {
            self.remove_animating_at(slot.animating_pos as usize);
        }
        if matches!(slot.node, Node::DiffClamp { snap: true, .. }) {
            self.remove_snap(id);
            if let Some(pos) = self.snap_clamps.iter().position(|&n| n == id) {
                self.snap_clamps.swap_remove(pos);
            }
        }
        let (old_inputs, old_len) = slot.node.inputs();
        for input_id in old_inputs[..old_len].iter().flatten() {
            self.remove_edge(*input_id, i, id);
        }
        if !slot.dependents.is_empty() {
            let mut pending = Vec::with_capacity(slot.dependents.len());
            for dep_slot in slot.dependents {
                if let Some(dep) = self.slots.get(dep_slot as usize).and_then(Option::as_ref) {
                    pending.push(dep.id);
                }
            }
            if !pending.is_empty() {
                self.pending_dependents.insert(id, pending);
            }
        }
        self.free.push(i);
        let live = self.index.len();
        if self.slots.len() > 4 * live.max(16) {
            // Readers find a moved input by its id, once, on their next
            // evaluation; reverse edges are remapped in place here.
            let mut remap = vec![u32::MAX; self.slots.len()];
            let mut write = 0usize;
            for (read, mapped) in remap.iter_mut().enumerate() {
                if self.slots[read].is_some() {
                    if write != read {
                        self.slots.swap(write, read);
                    }
                    *mapped = write as u32;
                    let slot = self.slots[write].as_ref().expect("checked");
                    self.index.insert(slot.id, write as u32);
                    write += 1;
                }
            }
            self.slots.truncate(write);
            for slot in self.slots.iter_mut().flatten() {
                for dep in &mut slot.dependents {
                    *dep = remap[*dep as usize];
                }
            }
            self.slots.shrink_to(2 * live);
            self.free.clear();
            self.free.shrink_to(live);
            self.index.shrink_to(2 * live);
            self.pending_dependents.shrink_to(live);
        }
    }

    /// The slot of node `id`.
    fn slot(&self, id: NodeId) -> Option<&Slot> {
        let &i = self.index.get(&id)?;
        self.slots[i as usize].as_ref()
    }

    /// The slot of the node `input` reads: where it was last, or found by
    /// its id.
    fn find(&self, input: &Input) -> Option<&Slot> {
        if let Some(Some(slot)) = self.slots.get(input.slot.get() as usize)
            && slot.id == input.id
        {
            return Some(slot);
        }
        let &i = self.index.get(&input.id)?;
        input.slot.set(i);
        self.slots[i as usize].as_ref()
    }

    fn node(&self, id: NodeId) -> Option<&Node> {
        self.slot(id).map(|slot| &slot.node)
    }

    fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        let &i = self.index.get(&id)?;
        self.slots[i as usize].as_mut().map(|slot| &mut slot.node)
    }

    /// How many nodes the graph has room for, live or not.
    #[cfg(test)]
    fn storage(&self) -> usize {
        self.slots
            .capacity()
            .max(self.index.capacity())
            .max(self.free.capacity())
            .max(self.pending_dependents.capacity())
    }

    /// `length`, measured by the platform in its own points (a scroll
    /// offset, a pull, a drag's translation), as the value it sets: in the
    /// app's points, divided by the UI scale
    /// ([`AnimationOp::SetInputScale`]).
    pub fn input_points(&self, length: crate::geometry::Points) -> f32 {
        match self.input_scale {
            Some(scale) => length.0 / scale,
            None => length.0,
        }
    }

    /// Sets a value directly (gestures, scroll offsets, JS `set`), stopping
    /// its animation.
    pub fn set(&mut self, node: NodeId, new: f32, finished: &mut Vec<Finished>) {
        self.interrupt_pending(node, PreserveVelocity::None, finished);
        self.stop(node, finished);
        self.route_leaf_ends(finished);
        if let Some(&i) = self.index.get(&node)
            && let Some(slot) = self.slots[i as usize].as_mut()
            && let Node::Value {
                value, velocity, ..
            } = &mut slot.node
        {
            let changed = value.to_bits() != new.to_bits();
            *value = new;
            *velocity = 0.0;
            if changed {
                self.mark_dirty_slot(i);
            }
        }
    }

    fn stop(&mut self, node: NodeId, finished: &mut Vec<Finished>) {
        self.stop_node(node, false, finished);
    }

    fn stop_node(&mut self, node: NodeId, preserve_velocity: bool, finished: &mut Vec<Finished>) {
        let mut preserved = false;
        if let Some(Node::Value {
            running, velocity, ..
        }) = self.node_mut(node)
        {
            if !preserve_velocity {
                *velocity = 0.0;
            } else if *velocity != 0.0 {
                preserved = true;
            }
            if let Some(old) = running.take() {
                finished.push(Finished {
                    animation: old.id,
                    finished: false,
                    value: None,
                });
            }
        }
        if preserved && !self.preserved_velocities.contains(&node) {
            self.preserved_velocities.push(node);
        }
        self.remove_animating(node);
    }

    fn clear_idle_velocity(&mut self, node: NodeId) {
        if let Some(Node::Value {
            running: None,
            velocity,
            ..
        }) = self.node_mut(node)
        {
            *velocity = 0.0;
        }
    }

    /// The current value of a value node.
    pub fn value(&self, node: NodeId) -> Option<f32> {
        match self.node(node) {
            Some(Node::Value { value, .. }) => Some(*value),
            _ => None,
        }
    }

    /// True while any animation runs (the platform keeps its frame clock on).
    pub fn is_animating(&self) -> bool {
        !self.animating.is_empty() || !self.programs.is_empty() || !self.snaps.is_empty()
    }

    /// Monotonic stamp of the active driver set: running leaf values,
    /// composite programs and settling snaps. Steady ticking leaves it
    /// unchanged; a driver starting or ending increments it.
    pub fn drivers_epoch(&self) -> u64 {
        self.drivers_epoch
    }

    /// Visits every node reachable from currently active animation sources
    /// (`animating` leaf values, active `programs`' referenced `nodes`, and
    /// settling `snaps`), following live reverse dependency edges (`dependents`,
    /// plus `pending_dependents` if an active source is not live in `index`).
    /// Stops early as soon as `visit(node_id)` returns `true`.
    pub fn any_animating_reachable(
        &self,
        scratch: &mut ReachScratch,
        visit: impl FnMut(NodeId) -> bool,
    ) -> bool {
        if !self.is_animating() {
            return false;
        }
        let programs = self.programs.iter().flat_map(|p| p.nodes.iter());
        let sources = self.animating.iter().chain(programs).chain(&self.snaps);
        self.any_reachable(sources.copied(), scratch, visit)
    }

    /// Visits `sources` and every node whose value reads one of them,
    /// directly or through other nodes: along the edges a change
    /// invalidates, so every input counts, the bounds of a `diffClamp`
    /// included ([`Graph::depends`] leaves those out). Stops early as soon
    /// as `visit(node_id)` returns `true`.
    pub fn any_reachable(
        &self,
        sources: impl IntoIterator<Item = NodeId>,
        scratch: &mut ReachScratch,
        mut visit: impl FnMut(NodeId) -> bool,
    ) -> bool {
        scratch.seen_slots.clear();
        scratch.seen_pending.clear();
        scratch.stack.clear();
        scratch.stack.extend(sources);
        let mut found = false;
        while let Some(id) = scratch.stack.pop() {
            if let Some(&slot_idx) = self.index.get(&id) {
                if !scratch.seen_slots.insert(slot_idx) {
                    continue;
                }
                let Some(slot) = self.slots.get(slot_idx as usize).and_then(Option::as_ref) else {
                    continue;
                };
                if visit(slot.id) {
                    found = true;
                    break;
                }
                for &dep in &slot.dependents {
                    if scratch.seen_slots.contains(&dep) {
                        continue;
                    }
                    if let Some(dep_slot) = self.slots.get(dep as usize).and_then(Option::as_ref) {
                        scratch.stack.push(dep_slot.id);
                    }
                }
                // A derived node can name this live input before the derived
                // node itself exists; that edge lives in `pending_dependents`.
                if let Some(deps) = self.pending_dependents.get(&slot.id) {
                    scratch.stack.extend(deps.iter().copied());
                }
            } else {
                if !scratch.seen_pending.insert(id) {
                    continue;
                }
                if visit(id) {
                    found = true;
                    break;
                }
                if let Some(deps) = self.pending_dependents.get(&id) {
                    scratch.stack.extend(deps.iter().copied());
                }
            }
        }
        scratch.seen_slots.clear();
        scratch.seen_pending.clear();
        scratch.stack.clear();
        found
    }

    /// The highest frame rate the running animations need, in Hz
    /// ([`Driver::frame_rate`]): `None` as soon as one asks for the
    /// screen's highest (or none runs). A composite asks for the highest
    /// rate of its steps for as long as it runs; a snapping `diffClamp`
    /// settling asks for the screen's highest. Platforms that can lower
    /// their frame rate fold it with what else wants frames.
    pub fn frame_rate(&self) -> Option<f32> {
        if !self.snaps.is_empty() {
            return None;
        }
        let mut rate: Option<f32> = None;
        for &node in &self.animating {
            let r = match self.node(node) {
                Some(Node::Value {
                    running: Some(r), ..
                }) => r.frame_rate(),
                _ => None,
            };
            let hz = r?;
            rate = Some(rate.map_or(hz, |cur| cur.max(hz)));
        }
        for p in self.programs.iter() {
            let hz = p.frame_rate?;
            rate = Some(rate.map_or(hz, |cur| cur.max(hz)));
        }
        rate
    }

    /// True while an animation that ends by itself runs: as
    /// [`Graph::is_animating`], without the composite animations that run
    /// a loop with no end now (a spinner), which only stopping them ends.
    /// What waits for the animations to end (a test's step) waits for
    /// these.
    pub fn is_finishing(&self) -> bool {
        !self.snaps.is_empty()
            || self.programs.iter().any(|p| !p.root.endless())
            // The steps of composite animations are their programs'.
            || self
                .animating
                .iter()
                .any(|&node| self.running_id(node).is_some_and(|id| id < LEAF_IDS))
    }

    /// When the next animation that ends by itself ends (seconds, on the
    /// clock [`Graph::tick`] is given), or `now` when one has to be
    /// stepped to start: what a surface that draws no frames (a hidden
    /// window) ticks the graph at, so animations end on time and report
    /// it without frames. `None` while none runs, or only ones that loop
    /// forever ([`Graph::is_finishing`]), which only frames move.
    pub fn deadline(&self, now: f64) -> Option<f64> {
        let leaves = self
            .animating
            .iter()
            // The steps of composite animations are their programs'.
            .filter(|&&node| self.running_id(node).is_some_and(|id| id < LEAF_IDS))
            .filter_map(|&node| self.running(node).map(|r| r.deadline(now)));
        let programs = self
            .programs
            .iter()
            .filter(|p| !p.root.endless())
            .filter_map(|p| match p.at {
                None => Some(now),
                Some(_) => p.root.deadline(self, now),
            });
        let snaps = self.snaps.iter().filter_map(|&node| match self.node(node) {
            Some(Node::DiffClamp { snapping, .. }) => {
                let snap = snapping.get()?;
                Some(snap.start.map_or(now, |start| start + SNAP_SECONDS))
            }
            _ => None,
        });
        // A millisecond past it: a step there finds it ended whatever the
        // rounding of the time elapsed.
        leaves
            .chain(programs)
            .chain(snaps)
            .reduce(f64::min)
            .map(|t| t + PAST_SECONDS)
    }

    /// The animation running on value `node`.
    fn running(&self, node: NodeId) -> Option<&Running> {
        match self.node(node) {
            Some(Node::Value { running, .. }) => running.as_ref(),
            _ => None,
        }
    }

    /// The scroll view whose scroll value is `source` came to rest (its
    /// drag and momentum ended): every snapping `diffClamp` that follows it
    /// and rests between its bounds settles at the nearer one, at `max`
    /// only once its input reached `max` (a page scrolled less than a
    /// bar's height shows the whole bar). True if one starts settling.
    pub fn settle(&mut self, source: NodeId) -> bool {
        if self.snap_clamps.is_empty() {
            return false;
        }
        let mut started = false;
        let at = self.eval(source).number();
        // In the order of their ids, as they were made.
        let mut clamps = self.snap_clamps.clone();
        clamps.sort_unstable();
        // Register moving nodes first, independent of their ids. Bound
        // dependents then hold their output while those inputs settle.
        for hold_bounds in [false, true] {
            if hold_bounds && !started {
                break;
            }
            for &i in &clamps {
                let Some(Node::DiffClamp {
                    input, min, max, ..
                }) = self.node(i)
                else {
                    continue;
                };
                let input = input.id;
                if !self.depends(input, source) {
                    continue;
                }
                let (min, max) = self.bounds(min, max, 0);
                // Brings its output up to the input.
                let out = self.eval(i).number();
                let x = self.eval(input).number();
                let bounded = out <= min || out >= max;
                if bounded != hold_bounds {
                    continue;
                }
                if hold_bounds && !self.snaps.iter().any(|&node| self.depends(input, node)) {
                    continue;
                }
                let to = if hold_bounds {
                    out
                } else if out - min >= (max - min) / 2.0 && x >= max {
                    max
                } else {
                    min
                };
                // An open side has no place to settle at.
                if !to.is_finite() {
                    continue;
                }
                if let Some(Node::DiffClamp { snapping, .. }) = self.node(i) {
                    snapping.set(Some(Snap {
                        from: out,
                        to,
                        source,
                        at,
                        input: x,
                        start: None,
                        done: false,
                    }));
                }
                // Read from now on as settling.
                self.mark_dirty(i);
                if !self.snaps.contains(&i) {
                    self.snaps.push(i);
                    self.drivers_epoch += 1;
                }
                started = true;
            }
        }
        started
    }

    /// The current `min..=max` of a `diffClamp` (`max` no lower than `min`).
    /// A bound that is NaN does not limit, as in a decay.
    fn bounds(&self, min: &Arg, max: &Arg, depth: u32) -> (f32, f32) {
        let value = |o: &Arg| match o {
            Arg::Node(n) => self.eval_input(n, depth + 1).number(),
            Arg::Const(c) => *c,
        };
        let or = |bound: f32, open: f32| if bound.is_nan() { open } else { bound };
        let min = or(value(min), f32::NEG_INFINITY);
        (min, or(value(max), f32::INFINITY).max(min))
    }

    /// Whether `node` reads `source`, directly or through other nodes
    /// (following `Interpolate.input`, `DiffClamp.input`, and `Math.{a, b}`
    /// within `MAX_DEPTH + 1` edges): whether it follows `source`'s
    /// movement. The bounds of a `diffClamp` only limit it and do not
    /// count; [`Graph::any_reachable`] finds all that a change may touch.
    pub fn depends(&self, node: NodeId, source: NodeId) -> bool {
        if node == source {
            return true;
        }
        let mut scratch = self.depends_scratch.borrow_mut();
        let DependsScratch { queue, seen } = &mut *scratch;
        queue.clear();
        seen.clear();
        queue.push(node);
        seen.insert(node);

        let mut head = 0;
        let mut found = false;
        'bfs: for depth in 0..=MAX_DEPTH {
            let level_end = queue.len();
            if head == level_end {
                break;
            }
            let enqueue = depth < MAX_DEPTH;
            while head < level_end {
                let cur = queue[head];
                head += 1;
                let mut visit = |next: NodeId| -> bool {
                    if next == source {
                        return true;
                    }
                    if enqueue && seen.insert(next) {
                        queue.push(next);
                    }
                    false
                };
                let hit = match self.node(cur) {
                    Some(Node::Interpolate { input, .. } | Node::DiffClamp { input, .. }) => {
                        visit(input.id)
                    }
                    Some(Node::Math { a, b, .. }) => [a, b].into_iter().any(|o| match o {
                        Arg::Node(n) => visit(n.id),
                        Arg::Const(_) => false,
                    }),
                    _ => false,
                };
                if hit {
                    found = true;
                    break 'bfs;
                }
            }
        }
        queue.clear();
        seen.clear();
        found
    }

    /// Moves the settling `diffClamp` nodes to `now`. True if one moved.
    fn run_snaps(&mut self, now: f64) -> bool {
        let mut moved = std::mem::take(&mut self.snap_moved);
        moved.clear();
        let before = self.snaps.len();
        let (index, slots) = (&self.index, &self.slots);
        self.snaps.retain(|&node| {
            let Some(&slot_idx) = index.get(&node) else {
                return false;
            };
            let Some(Slot {
                node: Node::DiffClamp {
                    state, snapping, ..
                },
                ..
            }) = slots[slot_idx as usize].as_ref()
            else {
                return false;
            };
            // Gone: its scroll view scrolled again.
            let Some(mut snap) = snapping.get() else {
                return false;
            };
            let start = *snap.start.get_or_insert(now);
            let p = ((now - start) / SNAP_SECONDS).clamp(0.0, 1.0) as f32;
            let out = snap.from + (snap.to - snap.from) * ease(Easing::EaseOut, p);
            state.set(Some((snap.input, out)));
            moved.push(slot_idx);
            snap.done = p >= 1.0;
            snapping.set(Some(snap));
            !snap.done
        });
        if self.snaps.len() != before {
            self.drivers_epoch += 1;
        }
        let changed = !moved.is_empty();
        for slot_idx in moved.drain(..) {
            self.mark_dirty_slot(slot_idx);
        }
        self.snap_moved = moved;
        changed
    }

    /// Advances all animations to `now` (seconds, monotonic). Completed
    /// animations are pushed to `finished`. Returns true if a value changed.
    pub fn tick(&mut self, now: f64, finished: &mut Vec<Finished>) -> bool {
        let mut changed = false;
        let mut i = 0;
        while i < self.animating.len() {
            let node = self.animating[i];
            let (moved, done) = self.step_node(node, now, finished);
            changed |= moved;
            if done {
                if let Some(&slot_idx) = self.index.get(&node)
                    && let Some(slot) = self.slots[slot_idx as usize].as_mut()
                {
                    slot.animating_pos = NONE_SLOT;
                }
                self.remove_animating_at(i);
            } else {
                i += 1;
            }
        }
        if !self.programs.is_empty() {
            changed |= self.run_programs(now, finished);
        }
        while let Some(node) = self.preserved_velocities.pop() {
            self.clear_idle_velocity(node);
        }
        if !self.snaps.is_empty() {
            changed |= self.run_snaps(now);
        }
        changed
    }

    /// [`Graph::tick`] for a display frame: an animation whose first step
    /// came long before this frame (the UI thread held right after it, as
    /// by mounting and laying out what the animation shows) counts from
    /// about this frame instead of having its beginning gone by unseen
    /// ([`first_frame_stall`](super::driver::first_frame_stall)). Ticks at
    /// a deadline while no frames are drawn use [`Graph::tick`]: they keep
    /// the real time, so animations end on time.
    pub fn tick_frame(&mut self, now: f64, finished: &mut Vec<Finished>) -> bool {
        for i in 0..self.animating.len() {
            let node = self.animating[i];
            if let Some(Node::Value {
                running: Some(r), ..
            }) = self.node_mut(node)
            {
                r.commit_first_frame(now);
            }
        }
        if !self.pending_first_frame.is_empty() {
            let mut pending = std::mem::take(&mut self.pending_first_frame);
            for (idx, seq) in pending.drain(..) {
                if self.programs.slot_seq(idx) != Some(seq) {
                    continue;
                }
                let Some(mut p) = self.programs.take_program(idx) else {
                    continue;
                };
                if let Some(first) = p.first_frame.take()
                    && let Some(by) = super::driver::first_frame_stall(first, now, p.frame_rate)
                {
                    p.at = p.at.map(|at| at + by);
                    p.root.shift(self, by);
                }
                self.programs.put_program(idx, p);
            }
            self.pending_first_frame = pending;
        }
        self.tick(now, finished)
    }

    /// Steps the animation of `node` to `now`: `(value changed, ended)`.
    /// Ends of composite steps go to `leaf_ends`, with their exact time.
    fn step_node(&mut self, node: NodeId, now: f64, finished: &mut Vec<Finished>) -> (bool, bool) {
        let Some(&slot_idx) = self.index.get(&node) else {
            return (false, true);
        };
        let Some(Node::Value {
            value,
            velocity,
            running: running @ Some(_),
            ..
        }) = self.slots[slot_idx as usize]
            .as_mut()
            .map(|slot| &mut slot.node)
        else {
            return (false, true);
        };
        let r = running.as_mut().expect("checked");
        let (v, vel, done) = r.step(now);
        let changed = v != *value;
        let bits_changed = v.to_bits() != value.to_bits();
        *value = v;
        *velocity = vel;
        if done {
            if r.id >= LEAF_IDS {
                self.leaf_ends.insert(r.id, (true, r.end_time(now)));
            } else {
                finished.push(Finished {
                    animation: r.id,
                    finished: true,
                    value: None,
                });
            }
            *running = None;
        }
        if bits_changed {
            self.mark_dirty_slot(slot_idx);
        }
        (changed, done)
    }

    /// Advances the composite animations; steps they start this frame are
    /// stepped to `now` at once. Returns true if a value changed.
    fn run_programs(&mut self, now: f64, finished: &mut Vec<Finished>) -> bool {
        let mut changed = false;
        self.advancing = true;
        for _ in 0..16 {
            self.route_leaf_ends(finished);
            let mut cur = self.programs.head;
            while cur != NONE_SLOT {
                let next = self.programs.next_of(cur);
                let Some(mut p) = self.programs.take_program(cur) else {
                    cur = next;
                    continue;
                };
                if p.at.is_none() {
                    p.first_frame = Some(now);
                    self.pending_first_frame.push((cur, p.seq));
                } else if p.first_frame.is_some_and(|first| now > first) {
                    p.first_frame = None;
                }
                let at = *p.at.get_or_insert(now);
                match p.root.advance(self, now, at, finished) {
                    Some((done, _)) => {
                        finished.push(Finished {
                            animation: p.id,
                            finished: done,
                            value: None,
                        });
                        self.unlink_program(cur, &p);
                    }
                    None => {
                        self.programs.put_program(cur, p);
                    }
                }
                cur = next;
            }
            let started = std::mem::take(&mut self.started);
            if started.is_empty() {
                break;
            }
            for node in started {
                let (moved, done) = self.step_node(node, now, finished);
                changed |= moved;
                if done {
                    self.remove_animating(node);
                }
            }
        }
        self.advancing = false;
        self.route_leaf_ends(finished);
        if self.programs.is_empty() {
            // Ends of steps no program waits for.
            self.leaf_ends.clear();
            self.pending_first_frame.clear();
        }
        changed
    }

    /// Evaluates any node.
    pub fn eval(&self, node: NodeId) -> AnimationValue {
        self.eval_depth(node, 0)
    }

    /// The value of `node` ([`Graph::eval_slot`]'s).
    fn eval_depth(&self, node: NodeId, depth: u32) -> AnimationValue {
        if depth > MAX_DEPTH {
            self.cut.set(true);
            return AnimationValue::Number(0.0);
        }
        match self.slot(node) {
            Some(slot) => self.eval_slot(slot, depth),
            None => AnimationValue::Number(0.0),
        }
    }

    /// The value of the node `input` reads ([`Graph::eval_slot`]'s).
    fn eval_input(&self, input: &Input, depth: u32) -> AnimationValue {
        if depth > MAX_DEPTH {
            self.cut.set(true);
            return AnimationValue::Number(0.0);
        }
        match self.find(input) {
            Some(slot) => self.eval_slot(slot, depth),
            None => AnimationValue::Number(0.0),
        }
    }

    /// The value of the node in `slot`, evaluated once until invalidated
    /// by a change to itself or an upstream input (unless a cycle cut it
    /// short).
    fn eval_slot(&self, slot: &Slot, depth: u32) -> AnimationValue {
        if !slot.dirty.get() {
            return slot.value.get();
        }
        let outer = self.cut.replace(false);
        let value = self.compute(&slot.node, depth);
        if !self.cut.get() {
            slot.value.set(value);
            slot.dirty.set(false);
        }
        self.cut.set(outer || self.cut.get());
        value
    }

    /// `node`'s value from its inputs' (`eval_input`'s).
    fn compute(&self, node: &Node, depth: u32) -> AnimationValue {
        match node {
            Node::Value { value, offset, .. } => AnimationValue::Number(*value + *offset),
            Node::Interpolate {
                input,
                input_range,
                output,
                extrapolate,
                easing,
                ascending,
            } => interpolate(
                self.eval_input(input, depth + 1).number(),
                input_range,
                output,
                *extrapolate,
                *easing,
                *ascending,
            ),
            Node::DiffClamp {
                input,
                min,
                max,
                state,
                snapping,
                ..
            } => {
                let x = self.eval_input(input, depth + 1).number();
                if let Some(mut snap) = snapping.get() {
                    if self.eval_depth(snap.source, depth + 1).number() != snap.at {
                        // Scrolled again: it follows the input from where
                        // the settling left it.
                        snapping.set(None);
                    } else {
                        // Its input moved with a snapping `diffClamp` it
                        // reads, which settles too: it settles on.
                        if let Some((_, out)) = state.get() {
                            state.set(Some((x, out)));
                        }
                        snap.input = x;
                        snapping.set((!snap.done).then_some(snap));
                    }
                }
                let (min, max) = self.bounds(min, max, depth);
                let out = match state.get() {
                    None => x.clamp(min, max),
                    Some((last, out)) => (out + x - last).clamp(min, max),
                };
                state.set(Some((x, out)));
                AnimationValue::Number(out)
            }
            Node::Math { op, a, b } => {
                let operand = |o: &Arg| match o {
                    Arg::Node(n) => self.eval_input(n, depth + 1).number(),
                    Arg::Const(c) => *c,
                };
                let (a, b) = (operand(a), operand(b));
                AnimationValue::Number(match op {
                    MathOp::Mod if b != 0.0 => ((a % b) + b) % b,
                    MathOp::Mod => 0.0,
                    MathOp::Add => a + b,
                    MathOp::Sub => a - b,
                    MathOp::Mul => a * b,
                    MathOp::Div if b != 0.0 => a / b,
                    MathOp::Div => 0.0,
                })
            }
        }
    }
}

/// How many outputs an interpolation has.
fn output_len(output: &Output) -> usize {
    match output {
        Output::Numbers(v) => v.len(),
        Output::Colors(v) => v.len(),
    }
}

/// `x` through breakpoints `input` to `output`; `ascending` when the
/// breakpoints ascend, so that the segment is found by bisection.
fn interpolate(
    x: f32,
    input: &[f32],
    output: &Output,
    (left, right): (Extrapolate, Extrapolate),
    easing: Easing,
    ascending: bool,
) -> AnimationValue {
    let n = input.len().min(output_len(output));
    if n == 0 {
        return AnimationValue::Number(x);
    }
    let (first, last) = (input[0], input[n - 1]);
    let extrapolate = if x < first { left } else { right };
    if n == 1 || (x < first || x > last) && extrapolate != Extrapolate::Extend {
        if extrapolate == Extrapolate::Identity && n > 1 {
            return AnimationValue::Number(x);
        }
        let i = if n == 1 || x < first { 0 } else { n - 1 };
        return match output {
            Output::Numbers(v) => AnimationValue::Number(v[i]),
            Output::Colors(v) => AnimationValue::Color(v[i]),
        };
    }
    // Segment containing x (or the edge segment when extending).
    // The first segment whose end is at or past `x`: by bisection where the
    // breakpoints ascend (the same one), else one by one.
    let seg = if ascending && !x.is_nan() {
        input[1..n].partition_point(|&v| v < x).min(n - 2)
    } else {
        input[..n]
            .windows(2)
            .position(|w| x <= w[1])
            .unwrap_or(n - 2)
    };
    let (a, b) = (input[seg], input[seg + 1]);
    let t = if b == a { 0.0 } else { (x - a) / (b - a) };
    // The curve applies within the range (extended segments stay linear).
    let t = if easing != Easing::Linear && (0.0..=1.0).contains(&t) {
        ease(easing, t)
    } else {
        t
    };
    match output {
        Output::Numbers(v) => AnimationValue::Number(v[seg] + (v[seg + 1] - v[seg]) * t),
        Output::Colors(v) => {
            AnimationValue::Color(lerp_color(v[seg], v[seg + 1], t.clamp(0.0, 1.0)))
        }
    }
}

fn lerp_color(a: u32, b: u32, t: f32) -> u32 {
    let mut out = 0u32;
    for shift in [24, 16, 8, 0] {
        let ca = ((a >> shift) & 0xff) as f32;
        let cb = ((b >> shift) & 0xff) as f32;
        out |= ((ca + (cb - ca) * t).round() as u32 & 0xff) << shift;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::{
        driver::CHECK_SECONDS,
        ops::{Driver, Easing},
    };

    /// [`super::interpolate`], its breakpoints' order found.
    fn interpolate(
        x: f32,
        input: &[f32],
        output: &Output,
        extrapolate: (Extrapolate, Extrapolate),
        easing: Easing,
    ) -> AnimationValue {
        let ascending = input.windows(2).all(|w| w[0] <= w[1]);
        super::interpolate(x, input, output, extrapolate, easing, ascending)
    }

    const CLAMP: (Extrapolate, Extrapolate) = (Extrapolate::Clamp, Extrapolate::Clamp);

    #[test]
    fn interpolation_and_extrapolation() {
        let out = Output::Numbers(vec![0.0, 10.0, 0.0]);
        let r = [0.0, 1.0, 2.0];
        assert_eq!(
            interpolate(0.5, &r, &out, CLAMP, Easing::Linear),
            AnimationValue::Number(5.0)
        );
        assert_eq!(
            interpolate(1.5, &r, &out, CLAMP, Easing::Linear),
            AnimationValue::Number(5.0)
        );
        assert_eq!(
            interpolate(3.0, &r, &out, CLAMP, Easing::Linear),
            AnimationValue::Number(0.0)
        );
        assert_eq!(
            interpolate(
                3.0,
                &r,
                &out,
                (Extrapolate::Extend, Extrapolate::Extend),
                Easing::Linear
            ),
            AnimationValue::Number(-10.0)
        );
        assert_eq!(
            interpolate(
                -1.0,
                &r,
                &out,
                (Extrapolate::Identity, Extrapolate::Identity),
                Easing::Linear
            ),
            AnimationValue::Number(-1.0)
        );
        let colors = Output::Colors(vec![0x0000_00ff, 0xff00_00ff]);
        assert_eq!(
            interpolate(0.5, &[0.0, 1.0], &colors, CLAMP, Easing::Linear),
            AnimationValue::Color(0x8000_00ff)
        );
    }

    /// A graph of value 1 and, from node 3 on, `ops` (each given its id).
    fn graph_of(value: f32, ops: impl IntoIterator<Item = AnimationOp>) -> Graph {
        let mut g = Graph::default();
        let mut finished = Vec::new();
        g.apply(AnimationOp::CreateValue { node: 1, value }, &mut finished);
        for op in ops {
            g.apply(op, &mut finished);
        }
        g
    }

    fn add(node: NodeId, a: NodeId, b: Operand) -> AnimationOp {
        AnimationOp::CreateMath {
            node,
            op: MathOp::Add,
            a: Operand::Node(a),
            b,
        }
    }

    /// A linear timing to `to` over a second, needing at most `hz`.
    fn capped(to: f32, hz: Option<f32>) -> Driver {
        Driver::Timing {
            to,
            duration_ms: 1000.0,
            easing: Easing::Linear,
            delay_ms: 0.0,
            frame_rate: hz,
        }
    }

    #[test]
    fn frame_rates_fold_to_the_highest() {
        let mut finished = Vec::new();
        let values = (1..=5).map(|node| AnimationOp::CreateValue { node, value: 0.0 });
        let mut g = graph_of(0.0, values);
        // Nothing runs: no rate asked for.
        assert_eq!(g.frame_rate(), None);
        let start = |g: &mut Graph, node, hz, finished: &mut Vec<Finished>| {
            g.apply(
                AnimationOp::Start {
                    node,
                    animation: node,
                    driver: capped(1.0, hz),
                },
                finished,
            )
        };
        start(&mut g, 1, Some(30.0), &mut finished);
        assert_eq!(g.frame_rate(), Some(30.0));
        start(&mut g, 2, Some(60.0), &mut finished);
        assert_eq!(g.frame_rate(), Some(60.0));
        // One without a rate: the screen's highest.
        start(&mut g, 3, None, &mut finished);
        assert_eq!(g.frame_rate(), None);
        g.apply(AnimationOp::Stop { node: 3 }, &mut finished);
        g.apply(AnimationOp::Stop { node: 2 }, &mut finished);
        assert_eq!(g.frame_rate(), Some(30.0));
        // Not a rate: the screen's highest.
        start(&mut g, 2, Some(0.0), &mut finished);
        assert_eq!(g.frame_rate(), None);
        g.apply(AnimationOp::Stop { node: 2 }, &mut finished);

        // A composite asks for its steps' highest, through its delays too.
        let run = |node, hz| Composite::Run {
            node,
            driver: capped(1.0, hz),
        };
        let spec = Composite::Loop {
            child: Box::new(Composite::Sequence(vec![
                run(4, Some(24.0)),
                Composite::Delay(500.0),
                run(5, Some(12.0)),
            ])),
            iterations: None,
            reset: true,
        };
        assert_eq!(spec.frame_rate(), Some(24.0));
        g.apply(AnimationOp::Stop { node: 1 }, &mut finished);
        g.apply(
            AnimationOp::StartComposite {
                animation: 9,
                key: 1,
                spec,
            },
            &mut finished,
        );
        assert_eq!(g.frame_rate(), Some(24.0));
        start(&mut g, 1, Some(30.0), &mut finished);
        assert_eq!(g.frame_rate(), Some(30.0));
        // A step without a rate makes the whole composite uncapped.
        let uncapped = Composite::Parallel {
            children: vec![run(4, Some(24.0)), run(5, None)],
            stop_together: true,
        };
        assert_eq!(uncapped.frame_rate(), None);
        assert_eq!(Composite::Delay(100.0).frame_rate(), None);
    }

    #[test]
    fn shared_inputs_follow_every_change() {
        // Three readers of one sum of the value: evaluated once for each
        // state of the graph, and again after each change.
        let mut g = graph_of(
            1.0,
            [
                add(3, 1, Operand::Node(1)),
                add(5, 3, Operand::Const(1.0)),
                add(7, 3, Operand::Const(2.0)),
                add(9, 5, Operand::Node(7)),
            ],
        );
        let mut finished = Vec::new();
        assert_eq!(g.eval(9), AnimationValue::Number(7.0));
        assert_eq!(g.eval(5), AnimationValue::Number(3.0));
        g.set(1, 2.0, &mut finished);
        assert_eq!(g.eval(9), AnimationValue::Number(11.0));
        g.apply(
            AnimationOp::Start {
                node: 1,
                driver: Driver::Timing {
                    to: 4.0,
                    duration_ms: 1000.0,
                    easing: Easing::Linear,
                    delay_ms: 0.0,
                    frame_rate: None,
                },
                animation: 1,
            },
            &mut finished,
        );
        g.tick(0.0, &mut finished);
        g.tick(0.5, &mut finished);
        assert_eq!(g.eval(3), AnimationValue::Number(6.0));
        assert_eq!(g.eval(9), AnimationValue::Number(15.0));
        // A node made after a value was read reads it anew.
        g.apply(add(11, 9, Operand::Const(1.0)), &mut finished);
        assert_eq!(g.eval(11), AnimationValue::Number(16.0));
    }

    #[test]
    fn a_node_past_the_depth_limit_keeps_its_value_when_read_nearer() {
        // A chain longer than `MAX_DEPTH`: its end stands for a cycle (0),
        // and the nodes it read on the way still give their values.
        let mut ops = Vec::new();
        for k in 0..80u32 {
            let input = if k == 0 { 1 } else { 1 + 2 * k };
            ops.push(add(3 + 2 * k, input, Operand::Const(0.0)));
        }
        let g = graph_of(5.0, ops);
        assert_eq!(g.eval(3 + 2 * 79), AnimationValue::Number(0.0));
        assert_eq!(g.eval(3 + 2 * 10), AnimationValue::Number(5.0));
        assert_eq!(g.eval(3 + 2 * 79), AnimationValue::Number(0.0));
    }

    #[test]
    fn storage_follows_the_live_nodes_not_every_id_ever_made() {
        // Ids are never reused: a long session makes and releases nodes
        // under ever larger ids while few live at once, one of them (the
        // value at 1) for the whole session.
        let mut g = graph_of(7.0, []);
        let mut f = Vec::new();
        let mut live = std::collections::VecDeque::new();
        let mut next: NodeId = 3;
        let mut peak = 0;
        for i in 0..50_000 {
            g.apply(
                AnimationOp::CreateValue {
                    node: next,
                    value: i as f32,
                },
                &mut f,
            );
            g.apply(add(next + 2, next, Operand::Node(1)), &mut f);
            assert_eq!(g.eval(next + 2), AnimationValue::Number(i as f32 + 7.0));
            live.push_back(next);
            next += 4;
            while live.len() > 8 {
                let old = live.pop_front().unwrap();
                g.apply(AnimationOp::Release { node: old + 2 }, &mut f);
                g.apply(AnimationOp::Release { node: old }, &mut f);
            }
            peak = peak.max(1 + 2 * live.len());
        }
        assert!(
            g.storage() <= 8 * peak,
            "{} slots for at most {peak} live nodes",
            g.storage()
        );
        assert_eq!(g.eval(1), AnimationValue::Number(7.0));
        // Released nodes are gone, a live one still reads its inputs.
        assert_eq!(g.value(3), None);
        let last = *live.back().unwrap();
        assert_eq!(g.eval(last + 2), AnimationValue::Number(49_999.0 + 7.0));
    }

    #[test]
    fn a_reader_of_a_released_node_does_not_read_the_node_made_after_it() {
        let mut g = graph_of(5.0, [add(3, 1, Operand::Const(1.0))]);
        let mut f = Vec::new();
        assert_eq!(g.eval(3), AnimationValue::Number(6.0));
        g.apply(AnimationOp::Release { node: 1 }, &mut f);
        // Made where the released one was.
        g.apply(
            AnimationOp::CreateValue {
                node: 5,
                value: 100.0,
            },
            &mut f,
        );
        assert_eq!(g.eval(3), AnimationValue::Number(1.0));
        assert_eq!(g.eval(5), AnimationValue::Number(100.0));
    }

    /// A frame of many readers of shared inputs, as a vector animation's
    /// canvases read its tracks: `cargo test --release -p nsh-core
    /// bench_eval -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn bench_eval_shared_inputs() {
        // A time warp of 64 eased segments summed as a balanced tree, read
        // by 2,000 interpolations of 50 breakpoints each.
        let mut ops = Vec::new();
        let mut parts = Vec::new();
        let mut next = 3;
        for s in 0..64 {
            let a = s as f32 / 64.0;
            ops.push(AnimationOp::CreateInterpolate {
                node: next,
                input: 1,
                input_range: vec![a, a + 1.0 / 64.0],
                output: Output::Numbers(vec![0.0, 1.0]),
                extrapolate_left: Extrapolate::Clamp,
                extrapolate_right: Extrapolate::Clamp,
                easing: Easing::EaseInOut,
            });
            parts.push(next);
            next += 2;
        }
        while parts.len() > 1 {
            let mut sums = Vec::new();
            for pair in parts.chunks(2) {
                match pair {
                    [a, b] => {
                        ops.push(add(next, *a, Operand::Node(*b)));
                        sums.push(next);
                        next += 2;
                    }
                    [a] => sums.push(*a),
                    _ => {}
                }
            }
            parts = sums;
        }
        let warp = parts[0];
        let readers: Vec<NodeId> = (0..2_000)
            .map(|r| {
                let node = next;
                next += 2;
                ops.push(AnimationOp::CreateInterpolate {
                    node,
                    input: warp,
                    input_range: (0..50).map(|i| i as f32 * 64.0 / 49.0).collect(),
                    output: Output::Numbers((0..50).map(|i| (i * r) as f32).collect()),
                    extrapolate_left: Extrapolate::Clamp,
                    extrapolate_right: Extrapolate::Clamp,
                    easing: Easing::Linear,
                });
                node
            })
            .collect();
        let mut g = graph_of(0.0, ops);
        let mut finished = Vec::new();
        let frames = 600;
        let start = std::time::Instant::now();
        let mut sum = 0.0;
        for f in 0..frames {
            g.set(1, f as f32 / frames as f32, &mut finished);
            for &r in &readers {
                sum += g.eval(r).number();
            }
        }
        println!(
            "{} readers of a shared warp: {:?} a frame ({sum})",
            readers.len(),
            start.elapsed() / frames
        );
    }

    #[test]
    fn bisection_finds_the_segment_a_scan_finds() {
        // Ascending breakpoints with jumps (equal neighbours), read at and
        // between each, past both ends and at no number, every way they
        // extrapolate.
        let input = [-3.0, -1.0, -1.0, 0.0, 0.5, 0.5, 0.5, 2.0, 7.0, 7.0];
        let output = Output::Numbers((0..input.len()).map(|i| (i * i) as f32).collect());
        let sides = [
            Extrapolate::Clamp,
            Extrapolate::Extend,
            Extrapolate::Identity,
        ];
        let mut xs: Vec<f32> = input.to_vec();
        xs.extend(input.windows(2).map(|w| (w[0] + w[1]) / 2.0));
        xs.extend([
            -10.0,
            10.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.0,
        ]);
        for left in sides {
            for right in sides {
                for &x in &xs {
                    for n in 2..=input.len() {
                        let (input, output) = (&input[..n], &output);
                        let [a, b] = [true, false].map(|ascending| {
                            super::interpolate(
                                x,
                                input,
                                output,
                                (left, right),
                                Easing::EaseInOut,
                                ascending,
                            )
                        });
                        assert!(
                            format!("{a:?}") == format!("{b:?}"),
                            "at {x} of {n}: {a:?} against {b:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn breakpoints_out_of_order_are_read_one_by_one() {
        let mut finished = Vec::new();
        let mut g = of_value(1.5);
        g.apply(
            AnimationOp::CreateInterpolate {
                node: 3,
                input: 1,
                input_range: vec![0.0, 2.0, 1.0, 3.0],
                output: Output::Numbers(vec![0.0, 20.0, 10.0, 30.0]),
                extrapolate_left: Extrapolate::Clamp,
                extrapolate_right: Extrapolate::Clamp,
                easing: Easing::Linear,
            },
            &mut finished,
        );
        // The first segment reaching 1.5 is 0..2, as before.
        assert_eq!(g.eval(3), AnimationValue::Number(15.0));
    }

    /// A graph of value 1 (`value`).
    fn of_value(value: f32) -> Graph {
        let mut g = Graph::default();
        g.apply(AnimationOp::CreateValue { node: 1, value }, &mut Vec::new());
        g
    }

    /// Interpolations of many breakpoints, as tracks of a long vector
    /// animation: `cargo test --release -p nsh-core bench_interpolate --
    /// --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn bench_interpolate_many_breakpoints() {
        let mut finished = Vec::new();
        let mut g = of_value(0.0);
        let n = 2_000;
        for k in 0..200u32 {
            g.apply(
                AnimationOp::CreateInterpolate {
                    node: 3 + 2 * k,
                    input: 1,
                    input_range: (0..n).map(|i| i as f32 / n as f32).collect(),
                    output: Output::Numbers(
                        (0..n).map(|i| ((i + k as usize) % 7) as f32).collect(),
                    ),
                    extrapolate_left: Extrapolate::Clamp,
                    extrapolate_right: Extrapolate::Clamp,
                    easing: Easing::Linear,
                },
                &mut finished,
            );
        }
        let frames = 600;
        let start = std::time::Instant::now();
        let mut sum = 0.0;
        for f in 0..frames {
            g.set(1, f as f32 / frames as f32, &mut finished);
            for k in 0..200 {
                sum += g.eval(3 + 2 * k).number();
            }
        }
        println!(
            "200 interpolations of {n} breakpoints: {:?} a frame ({sum})",
            start.elapsed() / frames
        );
    }

    #[test]
    fn an_interpolation_takes_other_outputs() {
        let mut g = Graph::default();
        let mut finished = Vec::new();
        g.apply(
            AnimationOp::CreateValue {
                node: 1,
                value: 1.0,
            },
            &mut finished,
        );
        g.apply(
            AnimationOp::CreateInterpolate {
                node: 2,
                input: 1,
                input_range: vec![0.0, 1.0],
                output: Output::Colors(vec![0x0000_00ff, 0xff00_00ff]),
                extrapolate_left: Extrapolate::Clamp,
                extrapolate_right: Extrapolate::Clamp,
                easing: Easing::Linear,
            },
            &mut finished,
        );
        g.apply(
            AnimationOp::SetOutput {
                node: 2,
                output: Output::Colors(vec![0x0000_00ff, 0x00ff_00ff]),
            },
            &mut finished,
        );
        assert_eq!(g.eval(2), AnimationValue::Color(0x00ff_00ff));
        // Another number of outputs than of inputs is refused.
        g.apply(
            AnimationOp::SetOutput {
                node: 2,
                output: Output::Colors(vec![0xffff_ffff]),
            },
            &mut finished,
        );
        assert_eq!(g.eval(2), AnimationValue::Color(0x00ff_00ff));
    }

    #[test]
    fn derived_nodes_follow_animated_values() {
        let mut g = Graph::default();
        let mut finished = Vec::new();
        g.apply(
            AnimationOp::CreateValue {
                node: 1,
                value: 0.0,
            },
            &mut finished,
        );
        g.apply(
            AnimationOp::CreateInterpolate {
                node: 2,
                input: 1,
                input_range: vec![0.0, 100.0],
                output: Output::Numbers(vec![1.0, 0.0]),
                extrapolate_left: Extrapolate::Clamp,
                extrapolate_right: Extrapolate::Clamp,
                easing: Easing::Linear,
            },
            &mut finished,
        );
        g.apply(
            AnimationOp::CreateMath {
                node: 3,
                op: MathOp::Mul,
                a: Operand::Node(1),
                b: Operand::Const(-1.0),
            },
            &mut finished,
        );
        g.apply(
            AnimationOp::Start {
                node: 1,
                animation: 7,
                driver: Driver::Timing {
                    to: 100.0,
                    duration_ms: 100.0,
                    easing: Easing::Linear,
                    delay_ms: 0.0,
                    frame_rate: None,
                },
            },
            &mut finished,
        );
        assert!(g.is_animating());
        g.tick(0.0, &mut finished);
        g.tick(0.05, &mut finished);
        assert!((g.eval(2).number() - 0.5).abs() < 1e-4);
        assert!((g.eval(3).number() + 50.0).abs() < 1e-3);
        g.tick(0.2, &mut finished);
        assert_eq!(
            finished,
            vec![Finished {
                animation: 7,
                finished: true,
                value: None,
            }]
        );
        assert!(!g.is_animating());
        assert_eq!(g.value(1), Some(100.0));
    }

    #[test]
    fn interrupting_reports_unfinished_and_keeps_velocity() {
        let mut g = Graph::default();
        let mut finished = Vec::new();
        g.apply(
            AnimationOp::CreateValue {
                node: 1,
                value: 0.0,
            },
            &mut finished,
        );
        let spring = |to| Driver::Spring {
            to,
            stiffness: 100.0,
            damping: 10.0,
            mass: 1.0,
            velocity: None,
            frame_rate: None,
        };
        g.apply(
            AnimationOp::Start {
                node: 1,
                animation: 1,
                driver: spring(100.0),
            },
            &mut finished,
        );
        g.tick(0.0, &mut finished);
        g.tick(0.1, &mut finished);
        g.apply(
            AnimationOp::Start {
                node: 1,
                animation: 2,
                driver: spring(0.0),
            },
            &mut finished,
        );
        assert_eq!(
            finished,
            vec![Finished {
                animation: 1,
                finished: false,
                value: None,
            }]
        );
        // A gesture takes over: stops the running animation.
        g.set(1, 42.0, &mut finished);
        assert_eq!(
            finished.last(),
            Some(&Finished {
                animation: 2,
                finished: false,
                value: None,
            })
        );
        assert_eq!(g.value(1), Some(42.0));
        assert!(!g.is_animating());
    }

    /// A spring given a new target on every frame (a value that follows
    /// the pointer, #632) still moves on each frame, as far as one that
    /// keeps its target.
    #[test]
    fn a_spring_retargeted_every_frame_keeps_moving() {
        let spring = |to| Driver::Spring {
            to,
            stiffness: 170.0,
            damping: 26.0,
            mass: 1.0,
            velocity: None,
            frame_rate: None,
        };
        let run = |retarget: bool| {
            let mut g = Graph::default();
            let mut finished = Vec::new();
            g.apply(
                AnimationOp::CreateValue {
                    node: 1,
                    value: 0.0,
                },
                &mut finished,
            );
            let mut trace = Vec::new();
            for frame in 0..10u32 {
                if frame == 0 || retarget {
                    g.apply(
                        AnimationOp::Start {
                            node: 1,
                            animation: frame + 1,
                            driver: spring(100.0),
                        },
                        &mut finished,
                    );
                }
                g.tick(f64::from(frame) / 60.0, &mut finished);
                trace.push(g.value(1).unwrap());
            }
            trace
        };
        let steady = run(false);
        let retargeted = run(true);
        for (frame, (a, b)) in steady.iter().zip(&retargeted).enumerate() {
            assert!(
                (a - b).abs() < 0.5,
                "frame {frame}: {steady:?} vs {retargeted:?}"
            );
        }
    }

    fn timing(to: f32, ms: f32) -> Driver {
        Driver::Timing {
            to,
            duration_ms: ms,
            easing: Easing::Linear,
            delay_ms: 0.0,
            frame_rate: None,
        }
    }

    fn values(g: &mut Graph, f: &mut Vec<Finished>, nodes: &[NodeId]) {
        for &node in nodes {
            g.apply(AnimationOp::CreateValue { node, value: 0.0 }, f);
        }
    }

    #[test]
    fn affine_updates_use_the_live_base_and_composite_resets_restore_it() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.set(1, 10.0, &mut f);
        g.apply(
            AnimationOp::Start {
                node: 1,
                animation: 7,
                driver: timing(30.0, 100.0),
            },
            &mut f,
        );
        g.tick(0.0, &mut f);
        g.tick(0.05, &mut f);
        assert_eq!(g.value(1), Some(20.0));
        let adjust = AnimationOp::Adjust {
            node: 1,
            factor: 2.0,
            offset: 1.0,
        };
        g.apply(adjust, &mut f);
        assert_eq!(g.value(1), Some(41.0));
        assert_eq!(f, vec![Finished::new(7, false)]);
        assert!(!g.is_animating());
        g.apply(
            AnimationOp::Adjust {
                node: 1,
                factor: 0.5,
                offset: -0.5,
            },
            &mut f,
        );
        assert_eq!(g.value(1), Some(20.0));
        g.apply(
            AnimationOp::SetOffset {
                node: 1,
                offset: 3.0,
            },
            &mut f,
        );
        g.apply(
            AnimationOp::Adjust {
                node: 1,
                factor: 2.0,
                offset: 1.0,
            },
            &mut f,
        );
        assert_eq!((g.value(1), g.eval(1).number()), (Some(41.0), 44.0));

        for (node, key) in [(1, 11), (2, 12)] {
            let start = AnimationOp::StartComposite {
                animation: key,
                key,
                spec: Composite::Run {
                    node,
                    driver: timing(100.0, 100.0),
                },
            };
            g.apply(start, &mut f);
        }
        g.set(1, 99.0, &mut f);
        g.apply(AnimationOp::ResetComposite { key: 11 }, &mut f);
        assert_eq!(g.value(1), Some(41.0));
    }

    /// Ticks at 60 Hz from `from` to `to` seconds.
    fn run(g: &mut Graph, f: &mut Vec<Finished>, from: f64, to: f64) {
        let mut t = from;
        while t <= to + 1e-9 {
            g.tick(t, f);
            t += 1.0 / 60.0;
        }
    }

    /// Ticks only at the graph's deadlines from `from` (a surface that
    /// draws no frames): the times it ticked at, and the animations that
    /// finished at each.
    fn run_to_deadlines(
        g: &mut Graph,
        f: &mut Vec<Finished>,
        from: f64,
    ) -> Vec<(f64, Vec<AnimationId>)> {
        let mut t = from;
        let mut ticks = Vec::new();
        for _ in 0..100 {
            let before = f.len();
            g.tick(t, f);
            ticks.push((
                t,
                f[before..]
                    .iter()
                    .filter(|e| e.finished)
                    .map(|e| e.animation)
                    .collect(),
            ));
            match g.deadline(t) {
                Some(next) => t = next.max(t),
                None => return ticks,
            }
        }
        panic!("deadlines did not come to an end: {ticks:?}");
    }

    #[test]
    fn drivers_epoch_changes_only_when_the_active_driver_set_changes() {
        let mut finished = Vec::new();
        let mut g = graph_of(0.0, []);
        let idle = g.drivers_epoch();
        g.apply(
            AnimationOp::Start {
                node: 1,
                animation: 1,
                driver: timing(1.0, 100.0),
            },
            &mut finished,
        );
        assert_eq!(g.drivers_epoch(), idle + 1);
        let running = g.drivers_epoch();
        g.tick(0.0, &mut finished);
        g.tick(0.016, &mut finished);
        g.tick_frame(0.032, &mut finished);
        assert_eq!(g.drivers_epoch(), running);
        g.tick(0.15, &mut finished);
        assert!(!g.is_animating());
        assert!(g.drivers_epoch() > running);

        // Composite programs count from their start to their stop; steady
        // ticks of the leaf they started do not rekey the cache.
        let before_program = g.drivers_epoch();
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: Composite::Run {
                    node: 1,
                    driver: timing(1.0, 100.0),
                },
            },
            &mut finished,
        );
        assert!(g.drivers_epoch() > before_program);
        g.tick(1.0, &mut finished);
        let program_running = g.drivers_epoch();
        g.tick(1.016, &mut finished);
        g.tick_frame(1.032, &mut finished);
        assert_eq!(g.drivers_epoch(), program_running);
        g.apply(AnimationOp::StopAnimation { animation: 2 }, &mut finished);
        assert!(g.drivers_epoch() > program_running);

        // Settling diffClamps are active drivers too: starting one bumps
        // the epoch, moving it does not, and settling it does.
        g.apply(
            AnimationOp::CreateDiffClamp {
                node: 2,
                input: 1,
                min: Operand::Const(0.0),
                max: Operand::Const(100.0),
                snap: true,
            },
            &mut finished,
        );
        let before_snap = g.drivers_epoch();
        g.set(1, 80.0, &mut finished);
        assert!(g.settle(1));
        assert!(g.drivers_epoch() > before_snap);
        let snapping = g.drivers_epoch();
        g.tick(2.0, &mut finished);
        g.tick(2.1, &mut finished);
        assert_eq!(g.drivers_epoch(), snapping);
        g.tick(2.25, &mut finished);
        assert!(g.drivers_epoch() > snapping);
    }

    #[test]
    fn animating_reachability_follows_live_and_pending_dependencies() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        // The interpolation's input is a forward reference: the edge waits
        // in `pending_dependents` until the input exists.
        g.apply(
            AnimationOp::CreateInterpolate {
                node: 2,
                input: 99,
                input_range: vec![0.0, 1.0],
                output: Output::Numbers(vec![0.0, 1.0]),
                extrapolate_left: Extrapolate::Clamp,
                extrapolate_right: Extrapolate::Clamp,
                easing: Easing::Linear,
            },
            &mut f,
        );
        assert!(!g.any_animating_reachable(&mut ReachScratch::default(), |_| true));
        // A composite counts its values even while it is still in a delay.
        g.apply(
            AnimationOp::StartComposite {
                animation: 1,
                key: 1,
                spec: Composite::Sequence(vec![
                    Composite::Delay(100.0),
                    Composite::Run {
                        node: 99,
                        driver: timing(1.0, 100.0),
                    },
                ]),
            },
            &mut f,
        );
        let mut visited = Vec::new();
        assert!(
            g.any_animating_reachable(&mut ReachScratch::default(), |node| {
                visited.push(node);
                node == 2
            })
        );
        assert_eq!(visited.last(), Some(&2));

        // Once the input exists the edge is live as well; the walk remains
        // cycle-safe and terminates.
        g.apply(
            AnimationOp::CreateValue {
                node: 99,
                value: 0.0,
            },
            &mut f,
        );
        let mut count = 0;
        assert!(
            g.any_animating_reachable(&mut ReachScratch::default(), |node| {
                count += 1;
                node == 2
            })
        );
        assert!(count <= 20);
    }

    #[test]
    fn reachability_follows_every_input_of_every_node_kind() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        let diff_clamp = |node, input, min, max| AnimationOp::CreateDiffClamp {
            node,
            input,
            min,
            max,
            snap: false,
        };
        let (read, one) = (Operand::Node(1), Operand::Const(1.0));
        for op in [
            AnimationOp::CreateInterpolate {
                node: 10,
                input: 1,
                input_range: vec![0.0, 1.0],
                output: Output::Numbers(vec![0.0, 1.0]),
                extrapolate_left: Extrapolate::Clamp,
                extrapolate_right: Extrapolate::Clamp,
                easing: Easing::Linear,
            },
            diff_clamp(11, 1, one, one),
            diff_clamp(12, 2, read, one),
            diff_clamp(13, 2, one, read),
            add(14, 1, one),
            add(15, 2, read),
            // Through another node.
            add(16, 13, one),
            // Not a reader.
            diff_clamp(17, 2, one, one),
        ] {
            g.apply(op, &mut f);
        }
        let mut reached = Vec::new();
        g.any_reachable([1], &mut ReachScratch::default(), |node| {
            reached.push(node);
            false
        });
        reached.sort_unstable();
        assert_eq!(reached, [1, 10, 11, 12, 13, 14, 15, 16]);
    }

    #[test]
    fn animating_reachability_covers_settling_snap_nodes() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1]);
        g.apply(
            AnimationOp::CreateDiffClamp {
                node: 2,
                input: 1,
                min: Operand::Const(0.0),
                max: Operand::Const(100.0),
                snap: true,
            },
            &mut f,
        );
        g.set(1, 80.0, &mut f);
        assert!(g.settle(1));
        assert!(g.is_animating());
        assert!(g.any_animating_reachable(&mut ReachScratch::default(), |node| node == 2));
    }

    #[test]
    fn deadlines_end_animations_on_time_without_frames() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2, 3]);
        g.apply(
            AnimationOp::Start {
                node: 1,
                animation: 1,
                driver: timing(100.0, 250.0),
            },
            &mut f,
        );
        g.apply(
            AnimationOp::StartComposite {
                animation: 5,
                key: 1,
                spec: Composite::Sequence(vec![
                    Composite::Run {
                        node: 2,
                        driver: timing(100.0, 100.0),
                    },
                    Composite::Delay(50.0),
                    Composite::Run {
                        node: 2,
                        driver: timing(0.0, 100.0),
                    },
                ]),
            },
            &mut f,
        );
        // A spinner: only frames move it, and it gives no deadline.
        g.apply(
            AnimationOp::StartComposite {
                animation: 7,
                key: 2,
                spec: Composite::Loop {
                    child: Box::new(Composite::Run {
                        node: 3,
                        driver: timing(360.0, 1000.0),
                    }),
                    iterations: None,
                    reset: true,
                },
            },
            &mut f,
        );
        // Not started: tick now, which starts them.
        assert_eq!(g.deadline(1000.0), Some(1000.0 + PAST_SECONDS));
        let ticks = run_to_deadlines(&mut g, &mut f, 1000.0);
        let ended = |id| {
            ticks
                .iter()
                .find(|(_, ids)| ids.contains(&id))
                .map(|(t, _)| t - 1000.0)
        };
        let near = |t: Option<f64>, want: f64| t.is_some_and(|t| (t - want).abs() < 0.01);
        assert!(near(ended(1), 0.25), "{ticks:?}");
        assert!(near(ended(5), 0.25), "{ticks:?}");
        // The start, the first step's end, the delay's, the last.
        assert!(ticks.len() <= 5, "{ticks:?}");
        assert_eq!(g.value(1), Some(100.0));
        assert_eq!(g.value(2), Some(0.0));
        assert!(ended(7).is_none());
        assert!(g.is_animating());
    }

    #[test]
    fn a_spring_is_checked_until_it_settles() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1]);
        g.apply(
            AnimationOp::Start {
                node: 1,
                animation: 1,
                driver: Driver::Spring {
                    to: 100.0,
                    stiffness: 100.0,
                    damping: 10.0,
                    mass: 1.0,
                    velocity: None,
                    frame_rate: None,
                },
            },
            &mut f,
        );
        let ticks = run_to_deadlines(&mut g, &mut f, 50.0);
        let (end, _) = ticks
            .iter()
            .find(|(_, ids)| ids.contains(&1))
            .expect("it settled");
        // Every check a tenth of a second apart.
        assert!(
            ticks
                .windows(2)
                .skip(1)
                .all(|w| (w[1].0 - w[0].0 - (CHECK_SECONDS + PAST_SECONDS)).abs() < 1e-9)
        );
        assert!(end - 50.0 < 3.0, "{ticks:?}");
        assert_eq!(g.value(1), Some(100.0));
        assert_eq!(g.deadline(*end), None);
    }

    #[test]
    fn sequences_run_step_after_step_without_gaps() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 5,
                key: 1,
                spec: Composite::Sequence(vec![
                    Composite::Run {
                        node: 1,
                        driver: timing(100.0, 100.0),
                    },
                    Composite::Delay(50.0),
                    Composite::Run {
                        node: 2,
                        driver: timing(10.0, 100.0),
                    },
                ]),
            },
            &mut f,
        );
        assert!(g.is_animating());
        run(&mut g, &mut f, 0.0, 0.12);
        assert_eq!(g.value(1), Some(100.0));
        assert_eq!(g.value(2), Some(0.0));
        // 100 ms run + 50 ms delay: the second run is halfway at 200 ms.
        g.tick(0.2, &mut f);
        let v = g.value(2).unwrap();
        assert!((4.0..6.0).contains(&v), "{v}");
        run(&mut g, &mut f, 0.2, 0.4);
        assert_eq!(g.value(2), Some(10.0));
        assert_eq!(
            f,
            vec![Finished {
                animation: 5,
                finished: true,
                value: None,
            }]
        );
        assert!(!g.is_animating());
    }

    #[test]
    fn parallel_groups_stop_together_when_interrupted() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 9,
                key: 1,
                spec: Composite::Parallel {
                    children: vec![
                        Composite::Run {
                            node: 1,
                            driver: timing(100.0, 1000.0),
                        },
                        Composite::Run {
                            node: 2,
                            driver: timing(100.0, 1000.0),
                        },
                    ],
                    stop_together: true,
                },
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.1);
        // A gesture takes node 1: the group ends, node 2 stops too.
        g.set(1, 0.0, &mut f);
        assert!(f.is_empty(), "step ends are not reported to JS: {f:?}");
        g.tick(0.12, &mut f);
        assert_eq!(
            f,
            vec![Finished {
                animation: 9,
                finished: false,
                value: None,
            }]
        );
        let stopped = g.value(2).unwrap();
        g.tick(0.5, &mut f);
        assert_eq!(g.value(2), Some(stopped));
        assert!(!g.is_animating());
    }

    #[test]
    fn a_reset_keeps_the_end_of_the_leaf_it_replaced() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2, 3]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 8,
                key: 1,
                spec: Composite::Run {
                    node: 1,
                    driver: timing(100.0, 1000.0),
                },
            },
            &mut f,
        );
        g.tick(0.0, &mut f);
        // The sequence replaces 8's leaf beside a resetting loop. The
        // reset routes that interruption while programs are advancing.
        g.apply(
            AnimationOp::StartComposite {
                animation: 9,
                key: 2,
                spec: Composite::Parallel {
                    children: vec![
                        Composite::Sequence(vec![
                            Composite::Run {
                                node: 2,
                                driver: timing(1.0, 0.0),
                            },
                            Composite::Run {
                                node: 1,
                                driver: timing(50.0, 100.0),
                            },
                        ]),
                        Composite::Loop {
                            child: Box::new(Composite::Run {
                                node: 3,
                                driver: timing(1.0, 0.0),
                            }),
                            iterations: Some(2),
                            reset: true,
                        },
                    ],
                    stop_together: false,
                },
            },
            &mut f,
        );
        g.tick(0.05, &mut f);
        assert_eq!(f, vec![Finished::new(8, false)]);
        run(&mut g, &mut f, 0.05, 0.3);
        assert_eq!(g.value(1), Some(50.0));
        assert_eq!(f, vec![Finished::new(8, false), Finished::new(9, true)]);
        assert!(!g.is_animating());
    }

    /// A loop of parameters out of range warns once, when it starts, not on
    /// each of its passes (up to 16 a frame for passes of no duration:
    /// `run_programs` routes each pass's end in a round of its own).
    #[test]
    fn a_loop_out_of_range_warns_once() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1]);
        let warnings = || crate::animation::driver::WARNINGS.with(|n| n.get());
        let before = warnings();
        g.apply(
            AnimationOp::StartComposite {
                animation: 3,
                key: 1,
                spec: Composite::Loop {
                    child: Box::new(Composite::Run {
                        node: 1,
                        driver: timing(1.0, f32::NAN),
                    }),
                    iterations: None,
                    reset: false,
                },
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.5);
        assert_eq!(warnings() - before, 1);
        assert_eq!(g.value(1), Some(1.0));
    }

    /// A NaN delay (`at + NaN` never came) is none.
    #[test]
    fn a_nan_delay_is_none() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 3,
                key: 1,
                spec: Composite::Sequence(vec![
                    Composite::Delay(f32::NAN),
                    Composite::Run {
                        node: 1,
                        driver: timing(10.0, 100.0),
                    },
                ]),
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.3);
        assert_eq!(g.value(1), Some(10.0));
        assert_eq!(
            f,
            vec![Finished {
                animation: 3,
                finished: true,
                value: None,
            }]
        );
    }

    #[test]
    fn loops_reset_and_count() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 3,
                key: 1,
                spec: Composite::Loop {
                    child: Box::new(Composite::Run {
                        node: 1,
                        driver: timing(10.0, 100.0),
                    }),
                    iterations: Some(3),
                    reset: true,
                },
            },
            &mut f,
        );
        g.tick(0.0, &mut f);
        g.tick(0.15, &mut f);
        // The second run started over from 0.
        let v = g.value(1).unwrap();
        assert!(v < 10.0, "{v}");
        run(&mut g, &mut f, 0.15, 0.5);
        assert_eq!(g.value(1), Some(10.0));
        assert_eq!(
            f,
            vec![Finished {
                animation: 3,
                finished: true,
                value: None,
            }]
        );

        // Forever, until stopped.
        f.clear();
        g.apply(
            AnimationOp::StartComposite {
                animation: 4,
                key: 2,
                spec: Composite::Loop {
                    child: Box::new(Composite::Run {
                        node: 1,
                        driver: timing(20.0, 100.0),
                    }),
                    iterations: None,
                    reset: true,
                },
            },
            &mut f,
        );
        run(&mut g, &mut f, 1.0, 3.0);
        assert!(f.is_empty());
        g.apply(AnimationOp::StopAnimation { animation: 4 }, &mut f);
        assert_eq!(
            f,
            vec![Finished {
                animation: 4,
                finished: false,
                value: None,
            }]
        );
        assert!(!g.is_animating());
        // Back to where the forever loop started (10).
        g.set(1, 7.0, &mut f);
        g.apply(AnimationOp::ResetComposite { key: 2 }, &mut f);
        assert_eq!(g.value(1), Some(10.0));
    }

    #[test]
    fn endless_loops_do_not_finish() {
        let forever = |node, ms| Composite::Loop {
            child: Box::new(Composite::Run {
                node,
                driver: timing(360.0, ms),
            }),
            iterations: None,
            reset: true,
        };
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2, 3, 4]);
        // A spinner alone animates, and never finishes.
        g.apply(
            AnimationOp::StartComposite {
                animation: 1,
                key: 1,
                spec: forever(1, 900.0),
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.1);
        assert!(g.is_animating() && !g.is_finishing());
        // An animation of JS's beside it finishes.
        g.apply(
            AnimationOp::Start {
                node: 2,
                animation: 2,
                driver: timing(1.0, 200.0),
            },
            &mut f,
        );
        assert!(g.is_finishing());
        run(&mut g, &mut f, 0.1, 0.4);
        assert!(g.is_animating() && !g.is_finishing());
        // An entrance before a loop finishes, then the loop runs on; so
        // does the part of a parallel that ends, beside one that loops.
        for (animation, spec) in [
            (
                3,
                Composite::Sequence(vec![
                    Composite::Run {
                        node: 3,
                        driver: timing(1.0, 200.0),
                    },
                    forever(3, 500.0),
                ]),
            ),
            (
                4,
                Composite::Parallel {
                    children: vec![
                        forever(4, 500.0),
                        Composite::Run {
                            node: 3,
                            driver: timing(0.0, 200.0),
                        },
                    ],
                    stop_together: true,
                },
            ),
        ] {
            g.apply(
                AnimationOp::StartComposite {
                    animation,
                    key: animation,
                    spec,
                },
                &mut f,
            );
            run(&mut g, &mut f, 1.0, 1.1);
            assert!(g.is_finishing());
            run(&mut g, &mut f, 1.1, 1.4);
            assert!(g.is_animating() && !g.is_finishing());
            g.apply(AnimationOp::StopAnimation { animation }, &mut f);
        }
    }

    #[test]
    fn diff_clamp_and_modulo() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1]);
        g.apply(
            AnimationOp::CreateDiffClamp {
                node: 2,
                input: 1,
                min: Operand::Const(0.0),
                max: Operand::Const(50.0),
                snap: false,
            },
            &mut f,
        );
        g.apply(
            AnimationOp::CreateMath {
                node: 3,
                op: MathOp::Mod,
                a: Operand::Node(1),
                b: Operand::Const(360.0),
            },
            &mut f,
        );
        let mut at = |g: &mut Graph, v: f32| {
            g.set(1, v, &mut f);
            g.eval(2).number()
        };
        assert_eq!(at(&mut g, 0.0), 0.0);
        assert_eq!(at(&mut g, 30.0), 30.0);
        assert_eq!(at(&mut g, 200.0), 50.0);
        // Scrolling back by 20 shows 20 of it again.
        assert_eq!(at(&mut g, 180.0), 30.0);
        assert_eq!(at(&mut g, 0.0), 0.0);
        g.set(1, -30.0, &mut f);
        assert_eq!(g.eval(3).number(), 330.0);
    }

    /// A bound that is no number does not limit a `diffClamp`, a constant or
    /// a node, and one that snaps does not settle at it.
    #[test]
    fn a_diff_clamp_bound_that_is_no_number_does_not_limit() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        let nan = Operand::Const(f32::NAN);
        let ten = Operand::Const(10.0);
        for (node, min, max, snap) in [
            (10, nan, ten, false),
            (11, ten, nan, false),
            (12, nan, nan, false),
            (13, Operand::Node(2), ten, false),
            (14, nan, ten, true),
        ] {
            let input = 1;
            g.apply(
                AnimationOp::CreateDiffClamp {
                    node,
                    input,
                    min,
                    max,
                    snap,
                },
                &mut f,
            );
        }
        g.set(2, f32::NAN, &mut f);
        for (value, out) in [
            (0.0, [0.0, 10.0, 0.0, 0.0]),
            (50.0, [10.0, 60.0, 50.0, 10.0]),
            (-50.0, [-90.0, 10.0, -50.0, -90.0]),
        ] {
            g.set(1, value, &mut f);
            for (node, out) in (10..).zip(out) {
                assert_eq!(g.eval(node).number(), out, "{node} at {value}");
            }
        }
        assert!(!g.settle(1));
    }

    /// A `diffClamp` whose bounds are nodes clamps at their current values
    /// and moves back right away when its input reverses at a bound
    /// (#2033: a drag range that shrinks while dragging).
    #[test]
    fn diff_clamp_follows_dynamic_bounds() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        // 1: the drag, 2: min, 3: max.
        values(&mut g, &mut f, &[1, 2, 3]);
        g.set(3, 100.0, &mut f);
        g.apply(
            AnimationOp::CreateDiffClamp {
                node: 4,
                input: 1,
                min: Operand::Node(2),
                max: Operand::Node(3),
                snap: false,
            },
            &mut f,
        );
        let drag = |g: &mut Graph, f: &mut Vec<Finished>, v: f32| {
            g.set(1, v, f);
            g.eval(4).number()
        };
        assert_eq!(drag(&mut g, &mut f, 80.0), 80.0);
        // The range shrinks to 0..=60 while dragging: it clamps at once.
        g.set(3, 60.0, &mut f);
        assert_eq!(g.eval(4).number(), 60.0);
        assert_eq!(drag(&mut g, &mut f, 120.0), 60.0);
        // Dragging back moves back right away, by the drag's change.
        assert_eq!(drag(&mut g, &mut f, 110.0), 50.0);
        // A lower bound that rises clamps too.
        g.set(2, 55.0, &mut f);
        assert_eq!(g.eval(4).number(), 55.0);
        // An upper bound below the lower one is the lower one.
        g.set(3, 10.0, &mut f);
        assert_eq!(drag(&mut g, &mut f, 200.0), 55.0);
    }

    /// A snapping `diffClamp` of value 1 in `0..=50` (node 2).
    fn snapping(g: &mut Graph, f: &mut Vec<Finished>) {
        values(g, f, &[1]);
        g.apply(
            AnimationOp::CreateDiffClamp {
                node: 2,
                input: 1,
                min: Operand::Const(0.0),
                max: Operand::Const(50.0),
                snap: true,
            },
            f,
        );
    }

    /// Scrolls value 1 to each of `offsets`, as frames of a scroll.
    fn scroll(g: &mut Graph, f: &mut Vec<Finished>, offsets: &[f32]) {
        for &o in offsets {
            g.set(1, o, f);
            g.eval(2);
        }
    }

    #[test]
    fn a_snapping_diff_clamp_settles_at_the_nearer_bound() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        snapping(&mut g, &mut f);
        // Down 200, back up 10: 40 of 50 hidden, nearer to hidden.
        scroll(&mut g, &mut f, &[0.0, 200.0, 190.0]);
        assert_eq!(g.eval(2).number(), 40.0);
        assert!(g.settle(1));
        assert!(g.is_animating());
        g.tick(1.0, &mut f);
        assert_eq!(g.eval(2).number(), 40.0);
        g.tick(1.1, &mut f);
        let mid = g.eval(2).number();
        assert!(mid > 40.0 && mid < 50.0, "{mid}");
        g.tick(1.2, &mut f);
        assert_eq!(g.eval(2).number(), 50.0);
        assert!(!g.is_animating());
        // Back up 30 from there: 20 hidden, nearer to shown.
        scroll(&mut g, &mut f, &[160.0]);
        assert_eq!(g.eval(2).number(), 20.0);
        assert!(g.settle(1));
        run(&mut g, &mut f, 2.0, 2.3);
        assert_eq!(g.eval(2).number(), 0.0);
        // It follows the scrolling from where it settled.
        scroll(&mut g, &mut f, &[170.0]);
        assert_eq!(g.eval(2).number(), 10.0);
    }

    #[test]
    fn a_snapping_diff_clamp_hides_only_once_its_input_reached_max() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        snapping(&mut g, &mut f);
        // A page scrolled 40 of a 50 bar: hiding it would leave a gap.
        scroll(&mut g, &mut f, &[0.0, 40.0]);
        assert!(g.settle(1));
        run(&mut g, &mut f, 1.0, 1.3);
        assert_eq!(g.eval(2).number(), 0.0);
    }

    #[test]
    fn scrolling_again_ends_the_settling_where_it_is() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        snapping(&mut g, &mut f);
        scroll(&mut g, &mut f, &[0.0, 200.0, 190.0]);
        g.settle(1);
        g.tick(1.0, &mut f);
        g.tick(1.1, &mut f);
        let at = g.eval(2).number();
        // The finger moves the page down 5 before it ended.
        scroll(&mut g, &mut f, &[195.0]);
        assert_eq!(g.eval(2).number(), (at + 5.0).min(50.0));
        g.tick(1.15, &mut f);
        assert!(!g.is_animating());
        assert_eq!(g.eval(2).number(), (at + 5.0).min(50.0));
    }

    #[test]
    fn a_snapping_diff_clamp_of_a_snapping_one_settles_too() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        snapping(&mut g, &mut f);
        // One of the first, in `0..=100`.
        g.apply(
            AnimationOp::CreateDiffClamp {
                node: 3,
                input: 2,
                min: Operand::Const(0.0),
                max: Operand::Const(100.0),
                snap: true,
            },
            &mut f,
        );
        let at = |g: &Graph| (g.eval(2).number(), g.eval(3).number());
        for o in [0.0, 200.0, 190.0] {
            g.set(1, o, &mut f);
            g.eval(3);
        }
        assert_eq!(at(&g), (40.0, 40.0));
        // The first hides, past half; the second, short of half, shows.
        assert!(g.settle(1));
        g.tick(1.0, &mut f);
        assert_eq!(at(&g), (40.0, 40.0));
        g.tick(1.1, &mut f);
        let (first, second) = at(&g);
        assert!(first > 40.0 && first < 50.0, "{first}");
        assert!(second > 0.0 && second < 40.0, "{second}");
        g.tick(1.2, &mut f);
        assert_eq!(at(&g), (50.0, 0.0));
        assert!(!g.is_animating());
        // Both follow the scrolling from there.
        g.set(1, 180.0, &mut f);
        assert_eq!(at(&g), (40.0, 0.0));
        g.set(1, 185.0, &mut f);
        assert_eq!(at(&g), (45.0, 5.0));

        // The second stays at its lower bound while the first hides.
        g.set(1, 180.0, &mut f);
        assert_eq!(at(&g), (40.0, 0.0));
        assert!(g.settle(1));
        for now in [2.0, 2.1, 2.3] {
            g.tick(now, &mut f);
            assert_eq!(g.eval(3).number(), 0.0);
        }
        assert_eq!(at(&g), (50.0, 0.0));
        assert!(!g.is_animating());
        g.set(1, 170.0, &mut f);
        assert_eq!(at(&g), (40.0, 0.0));
        g.set(1, 175.0, &mut f);
        assert_eq!(at(&g), (45.0, 5.0));
    }

    #[test]
    fn a_bound_diff_clamp_holds_while_its_input_settles_regardless_of_node_order() {
        for (first, second) in [(2, 3), (3, 2)] {
            let mut g = Graph::default();
            let mut f = Vec::new();
            values(&mut g, &mut f, &[1]);
            for (node, input, max) in [(first, 1, 50.0), (second, first, 10.0)] {
                g.apply(
                    AnimationOp::CreateDiffClamp {
                        node,
                        input,
                        min: Operand::Const(0.0),
                        max: Operand::Const(max),
                        snap: true,
                    },
                    &mut f,
                );
            }
            for y in [0.0, 40.0] {
                g.set(1, y, &mut f);
                g.eval(second);
            }
            assert_eq!(g.eval(second).number(), 10.0);
            assert!(g.settle(1));
            for now in [1.0, 1.1, 1.3] {
                g.tick(now, &mut f);
                assert_eq!(g.eval(second).number(), 10.0);
            }
            assert_eq!(g.eval(first).number(), 0.0);
            assert!(!g.is_animating());
            assert!(!g.settle(1));
            g.set(1, 35.0, &mut f);
            assert_eq!(g.eval(second).number(), 10.0);
            g.set(1, 45.0, &mut f);
            assert_eq!(g.eval(second).number(), 10.0);
            g.set(1, 40.0, &mut f);
            assert_eq!(g.eval(second).number(), 5.0);
        }
    }

    #[test]
    fn only_snapping_diff_clamps_of_the_scroll_value_settle() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        snapping(&mut g, &mut f);
        values(&mut g, &mut f, &[3]);
        // A plain one of the same value, a snapping one through a product.
        g.apply(
            AnimationOp::CreateDiffClamp {
                node: 4,
                input: 1,
                min: Operand::Const(0.0),
                max: Operand::Const(50.0),
                snap: false,
            },
            &mut f,
        );
        g.apply(
            AnimationOp::CreateMath {
                node: 5,
                op: MathOp::Mul,
                a: Operand::Node(1),
                b: Operand::Const(2.0),
            },
            &mut f,
        );
        g.apply(
            AnimationOp::CreateDiffClamp {
                node: 6,
                input: 5,
                min: Operand::Const(0.0),
                max: Operand::Const(50.0),
                snap: true,
            },
            &mut f,
        );
        for o in [0.0, 200.0, 190.0] {
            g.set(1, o, &mut f);
            for n in [2, 4, 6] {
                g.eval(n);
            }
        }
        // Another value's end settles nothing.
        assert!(!g.settle(3));
        assert!(g.settle(1));
        run(&mut g, &mut f, 1.0, 1.3);
        assert_eq!(g.eval(2).number(), 50.0);
        assert_eq!(g.eval(4).number(), 40.0);
        // Through the product too: 30 of 50 hidden (twice the 10 scrolled
        // back), nearer to hidden.
        assert_eq!(g.eval(6).number(), 50.0);
        // At a bound, nothing moves.
        assert!(!g.settle(1));
    }

    fn snap_clamp(node: NodeId, input: NodeId, max: f32) -> AnimationOp {
        AnimationOp::CreateDiffClamp {
            node,
            input,
            min: Operand::Const(0.0),
            max: Operand::Const(max),
            snap: true,
        }
    }

    fn settling_with_capped() -> (Graph, Vec<Finished>) {
        let mut g = Graph::default();
        let mut f = Vec::new();
        snapping(&mut g, &mut f);
        values(&mut g, &mut f, &[10]);
        g.apply(
            AnimationOp::Start {
                node: 10,
                animation: 1,
                driver: capped(1.0, Some(30.0)),
            },
            &mut f,
        );
        scroll(&mut g, &mut f, &[0.0, 200.0, 190.0]);
        assert!(g.settle(1));
        (g, f)
    }

    #[test]
    fn overwriting_an_active_snap_clears_its_driver_state() {
        let (mut g, mut f) = settling_with_capped();
        let mut scratch = ReachScratch::default();
        assert!(g.is_animating() && g.is_finishing());
        assert_eq!(g.frame_rate(), None);
        assert!(g.deadline(1.0).is_some());
        assert!(g.any_animating_reachable(&mut scratch, |n| n == 2));

        let epoch = g.drivers_epoch();
        g.apply(snap_clamp(2, 1, 50.0), &mut f);
        assert!(g.drivers_epoch() > epoch);
        assert_eq!(g.frame_rate(), Some(30.0));
        assert!(!g.any_animating_reachable(&mut scratch, |n| n == 2));
        g.apply(AnimationOp::Stop { node: 10 }, &mut f);
        assert!(!g.is_animating() && !g.is_finishing());
        assert_eq!(g.deadline(1.0), None);

        // Overwriting an active snap must not leave a zombie entry that makes
        // `settle`'s `hold_bounds` pass register a bound dependent.
        g.apply(snap_clamp(4, 1, 50.0), &mut f);
        for o in [0.0, 200.0, 190.0] {
            g.set(1, o, &mut f);
            let _ = (g.eval(2), g.eval(4));
        }
        assert!(g.settle(1));
        g.apply(add(2, 1, Operand::Const(0.0)), &mut f);
        g.apply(snap_clamp(3, 2, 10.0), &mut f);
        assert_eq!(g.eval(3).number(), 10.0);
        assert!(g.settle(1));
        assert!(!g.any_animating_reachable(&mut scratch, |n| n == 3));
        assert!(g.any_animating_reachable(&mut scratch, |n| n == 4));
    }

    #[test]
    fn releasing_an_active_snap_clears_its_driver_state() {
        let (mut g, mut f) = settling_with_capped();
        let mut scratch = ReachScratch::default();
        g.apply(add(3, 2, Operand::Const(1.0)), &mut f);
        assert_eq!(g.frame_rate(), None);

        let epoch = g.drivers_epoch();
        g.apply(AnimationOp::Release { node: 2 }, &mut f);
        assert!(g.drivers_epoch() > epoch);
        assert_eq!(g.frame_rate(), Some(30.0));
        assert!(!g.any_animating_reachable(&mut scratch, |n| n == 2 || n == 3));
        g.apply(AnimationOp::Stop { node: 10 }, &mut f);
        assert!(!g.is_animating() && !g.is_finishing());
        assert_eq!(g.deadline(1.0), None);
        assert!(!g.settle(1) && !g.tick(1.0, &mut f));
    }

    #[test]
    fn depends_is_depth_bounded_and_ignores_diff_clamp_bounds() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 100]);
        for k in 1..=(MAX_DEPTH + 2) {
            g.apply(add(1 + k, k, Operand::Const(0.0)), &mut f);
        }
        assert!(g.depends(1, 1) && g.depends(999, 999));
        assert!(g.depends(1 + MAX_DEPTH + 1, 1));
        assert!(!g.depends(1 + MAX_DEPTH + 2, 1));

        g.apply(
            AnimationOp::CreateDiffClamp {
                node: 101,
                input: 100,
                min: Operand::Node(1),
                max: Operand::Node(1),
                snap: true,
            },
            &mut f,
        );
        assert!(!g.depends(101, 1) && g.depends(101, 100));

        g.apply(add(200, 200, Operand::Const(0.0)), &mut f);
        g.apply(add(201, 202, Operand::Const(0.0)), &mut f);
        g.apply(add(202, 201, Operand::Const(0.0)), &mut f);
        assert!(!g.depends(200, 1) && !g.depends(201, 1) && g.depends(201, 202));
    }

    #[test]
    fn settling_a_deep_math_diamond_is_linear() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        let mut prev = 1;
        for layer in 0..63u32 {
            let id = 10 + layer;
            g.apply(add(id, prev, Operand::Node(prev)), &mut f);
            prev = id;
        }
        g.apply(snap_clamp(100, prev, 50.0), &mut f);
        let scale = 2.0f32.powi(-63);
        for o in [0.0, 200.0 * scale, 190.0 * scale] {
            g.set(1, o, &mut f);
            g.eval(100);
        }
        assert_eq!(g.eval(100).number(), 40.0);
        assert!(!g.settle(2));
        assert!(g.settle(1));
        run(&mut g, &mut f, 1.0, 1.3);
        assert_eq!(g.eval(100).number(), 50.0);
        assert!(!g.is_animating());
    }

    #[test]
    fn removing_one_active_snap_keeps_other_snaps_and_clamps() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        let mut scratch = ReachScratch::default();
        values(&mut g, &mut f, &[1]);
        for node in [2, 3, 4] {
            g.apply(snap_clamp(node, 1, 50.0), &mut f);
        }
        for o in [0.0, 200.0, 190.0] {
            g.set(1, o, &mut f);
            for node in [2, 3, 4] {
                g.eval(node);
            }
        }
        assert!(g.settle(1));
        let epoch = g.drivers_epoch();
        g.apply(AnimationOp::Release { node: 2 }, &mut f);
        g.apply(add(3, 1, Operand::Const(0.0)), &mut f);
        assert!(g.drivers_epoch() >= epoch + 2);
        assert!(g.is_animating() && g.is_finishing() && g.deadline(1.0).is_some());
        assert!(!g.any_animating_reachable(&mut scratch, |n| n == 2 || n == 3));
        assert!(g.any_animating_reachable(&mut scratch, |n| n == 4));

        run(&mut g, &mut f, 1.0, 1.3);
        assert_eq!(g.eval(4).number(), 50.0);
        assert!(!g.is_animating());
        g.set(1, 160.0, &mut f);
        assert_eq!(g.eval(4).number(), 20.0);
        assert!(g.settle(1));
        run(&mut g, &mut f, 2.0, 2.3);
        assert_eq!(g.eval(4).number(), 0.0);
    }

    #[test]
    fn interpolation_sides_and_easing() {
        let out = Output::Numbers(vec![0.0, 100.0]);
        let r = [0.0, 1.0];
        let both = |l, r_| (l, r_);
        assert_eq!(
            interpolate(
                -1.0,
                &r,
                &out,
                both(Extrapolate::Clamp, Extrapolate::Extend),
                Easing::Linear
            ),
            AnimationValue::Number(0.0)
        );
        assert_eq!(
            interpolate(
                2.0,
                &r,
                &out,
                both(Extrapolate::Clamp, Extrapolate::Extend),
                Easing::Linear
            ),
            AnimationValue::Number(200.0)
        );
        let eased = interpolate(
            0.5,
            &r,
            &out,
            both(Extrapolate::Clamp, Extrapolate::Clamp),
            Easing::Curve(
                crate::animation::ops::Curve::Quad,
                crate::animation::ops::EaseMode::In,
            ),
        );
        assert_eq!(eased, AnimationValue::Number(25.0));
    }

    #[test]
    fn cycles_do_not_overflow() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        g.apply(
            AnimationOp::CreateMath {
                node: 1,
                op: MathOp::Add,
                a: Operand::Node(1),
                b: Operand::Const(1.0),
            },
            &mut f,
        );
        let _ = g.eval(1);
    }

    #[test]
    fn offsets_and_reads() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1]);
        g.set(1, 10.0, &mut f);
        g.apply(
            AnimationOp::SetOffset {
                node: 1,
                offset: 5.0,
            },
            &mut f,
        );
        assert_eq!(g.eval(1).number(), 15.0);
        assert_eq!(g.value(1), Some(10.0));
        // A drag starting from 0, on top of where the value was.
        g.apply(AnimationOp::ExtractOffset { node: 1 }, &mut f);
        assert_eq!((g.value(1), g.eval(1).number()), (Some(0.0), 15.0));
        g.set(1, 3.0, &mut f);
        g.apply(AnimationOp::FlattenOffset { node: 1 }, &mut f);
        assert_eq!((g.value(1), g.eval(1).number()), (Some(18.0), 18.0));
        g.apply(
            AnimationOp::CreateMath {
                node: 2,
                op: MathOp::Mul,
                a: Operand::Node(1),
                b: Operand::Const(2.0),
            },
            &mut f,
        );
        g.apply(
            AnimationOp::Read {
                node: 2,
                request: 40,
            },
            &mut f,
        );
        assert_eq!(
            f,
            [Finished {
                animation: 40,
                finished: true,
                value: Some(36.0),
            }]
        );
    }

    #[test]
    fn loops_end_when_their_values_are_released() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        for (animation, key, node, spec) in [
            // A loop that is animating its value when it goes.
            (
                3,
                1,
                1,
                Composite::Run {
                    node: 1,
                    driver: timing(10.0, 100.0),
                },
            ),
            // One waiting in a delay when it goes.
            (
                5,
                2,
                2,
                Composite::Sequence(vec![
                    Composite::Delay(100.0),
                    Composite::Run {
                        node: 2,
                        driver: timing(10.0, 100.0),
                    },
                ]),
            ),
        ] {
            g.apply(
                AnimationOp::StartComposite {
                    animation,
                    key,
                    spec: Composite::Loop {
                        child: Box::new(spec),
                        iterations: None,
                        reset: true,
                    },
                },
                &mut f,
            );
            run(&mut g, &mut f, 0.0, 0.5);
            assert!(f.is_empty() && g.is_animating());
            g.apply(AnimationOp::ReleaseComposite { key }, &mut f);
            g.apply(AnimationOp::Release { node }, &mut f);
            run(&mut g, &mut f, 0.5, 1.0);
            assert_eq!(f, [Finished::new(animation, false)]);
            assert!(!g.is_animating());
            f.clear();
        }
    }

    #[test]
    fn pending_composite_cancelled_by_stop_set_start_and_overlapping_composite() {
        let motion_enter = |node| Composite::Parallel {
            children: vec![
                Composite::Sequence(vec![
                    Composite::Run {
                        node,
                        driver: timing(0.0, 0.0),
                    },
                    Composite::Run {
                        node,
                        driver: timing(1.0, 200.0),
                    },
                ]),
                Composite::Sequence(vec![
                    Composite::Run {
                        node: node + 1,
                        driver: timing(6.0, 0.0),
                    },
                    Composite::Run {
                        node: node + 1,
                        driver: timing(0.0, 200.0),
                    },
                ]),
            ],
            stop_together: true,
        };

        // 1. Stop before the first tick cancels the composite immediately.
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: motion_enter(1),
            },
            &mut f,
        );
        g.apply(AnimationOp::Stop { node: 1 }, &mut f);
        assert_eq!(f, [Finished::new(2, false)]);
        assert!(!g.is_animating());
        f.clear();
        run(&mut g, &mut f, 0.0, 0.3);
        assert!(f.is_empty());
        assert_eq!(g.value(1), Some(0.0));
        assert_eq!(g.value(2), Some(0.0));

        // 2. Starting a single-value animation before the first tick (with or without Stop)
        // cancels the pending composite so it cannot overwrite the new animation on tick.
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.set(1, 1.0, &mut f);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: motion_enter(1),
            },
            &mut f,
        );
        g.apply(
            AnimationOp::Start {
                node: 1,
                animation: 4,
                driver: timing(0.0, 150.0),
            },
            &mut f,
        );
        assert_eq!(f, [Finished::new(2, false)]);
        f.clear();
        run(&mut g, &mut f, 0.0, 0.3);
        assert_eq!(f, [Finished::new(4, true)]);
        assert_eq!(g.value(1), Some(0.0));
        assert!(!g.is_animating());

        // 3. Set before the first tick cancels the pending composite and keeps the set value.
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: motion_enter(1),
            },
            &mut f,
        );
        g.apply(
            AnimationOp::Set {
                node: 1,
                value: 0.5,
            },
            &mut f,
        );
        assert_eq!(f, [Finished::new(2, false)]);
        assert!(!g.is_animating());
        f.clear();
        run(&mut g, &mut f, 0.0, 0.3);
        assert!(f.is_empty());
        assert_eq!(g.value(1), Some(0.5));

        // 4. Overlapping StartComposite before the first tick cancels the older composite,
        // while a disjoint composite on another channel coexists cleanly.
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2, 3]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: motion_enter(1),
            },
            &mut f,
        );
        g.apply(
            AnimationOp::StartComposite {
                animation: 4,
                key: 4,
                spec: Composite::Run {
                    node: 3,
                    driver: timing(90.0, 100.0),
                },
            },
            &mut f,
        );
        assert!(f.is_empty(), "disjoint composite should not cancel node 1");
        g.apply(
            AnimationOp::StartComposite {
                animation: 6,
                key: 6,
                spec: Composite::Run {
                    node: 1,
                    driver: timing(0.25, 100.0),
                },
            },
            &mut f,
        );
        assert_eq!(f, [Finished::new(2, false)]);
        f.clear();
        run(&mut g, &mut f, 0.0, 0.25);
        assert_eq!(f.len(), 2);
        assert!(f.contains(&Finished::new(4, true)));
        assert!(f.contains(&Finished::new(6, true)));
        assert_eq!(g.value(1), Some(0.25));
        assert_eq!(g.value(3), Some(90.0));
        assert!(!g.is_animating());
    }

    #[test]
    fn delayed_and_trailing_hold_composites_cancel_when_their_nodes_are_taken_over() {
        // Delayed entrance (jump to 0, wait 100ms, animate 0 -> 1 over 150ms),
        // interrupted during the delay by StartComposite on the same node.
        let delayed = |node| {
            Composite::Sequence(vec![
                Composite::Run {
                    node,
                    driver: timing(0.0, 0.0),
                },
                Composite::Delay(100.0),
                Composite::Run {
                    node,
                    driver: timing(1.0, 150.0),
                },
            ])
        };

        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: delayed(1),
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.04);
        assert!(f.is_empty() && g.is_animating());

        // Start an immediate replacement during the 100ms delay: the delayed program must
        // cancel immediately and never wake up at 100ms to overwrite the replacement.
        g.apply(
            AnimationOp::Start {
                node: 1,
                animation: 4,
                driver: timing(0.5, 200.0),
            },
            &mut f,
        );
        assert_eq!(f, [Finished::new(2, false)]);
        f.clear();
        run(&mut g, &mut f, 0.04, 0.35);
        assert_eq!(f, [Finished::new(4, true)]);
        assert_eq!(g.value(1), Some(0.5));
        assert!(!g.is_animating());

        // Trailing hold (keyframes ending before offset 1): stopping the node during the
        // trailing Delay cancels the sequence immediately.
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 6,
                key: 6,
                spec: Composite::Sequence(vec![
                    Composite::Run {
                        node: 1,
                        driver: timing(1.0, 100.0),
                    },
                    Composite::Delay(100.0),
                ]),
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.14);
        assert!(f.is_empty() && g.is_animating());
        g.apply(AnimationOp::Stop { node: 1 }, &mut f);
        assert_eq!(f, [Finished::new(6, false)]);
        assert!(!g.is_animating());
    }

    #[test]
    fn parallel_stop_together_false_only_cancels_the_interrupted_pending_branch() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: Composite::Parallel {
                    children: vec![
                        Composite::Sequence(vec![
                            Composite::Delay(100.0),
                            Composite::Run {
                                node: 1,
                                driver: timing(10.0, 100.0),
                            },
                        ]),
                        Composite::Run {
                            node: 2,
                            driver: timing(20.0, 150.0),
                        },
                    ],
                    stop_together: false,
                },
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.04);
        // Stop node 1 while its branch is delayed; node 2 must still finish.
        g.apply(AnimationOp::Stop { node: 1 }, &mut f);
        assert!(f.is_empty() && g.is_animating());
        run(&mut g, &mut f, 0.04, 0.3);
        assert_eq!(f, [Finished::new(2, false)]);
        assert_eq!(g.value(1), Some(0.0));
        assert_eq!(g.value(2), Some(20.0));
        assert!(!g.is_animating());
    }

    #[test]
    fn replacing_running_composite_with_spring_composite_preserves_velocity() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: Composite::Run {
                    node: 1,
                    driver: timing(100.0, 200.0),
                },
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.1);
        let at_switch = g.value(1).unwrap();
        // Node 1 is moving positively (~500 u/s). A spring targeting the current value
        // overshoots above `at_switch` only if it inherited that positive velocity.
        g.apply(
            AnimationOp::StartComposite {
                animation: 4,
                key: 4,
                spec: Composite::Run {
                    node: 1,
                    driver: Driver::Spring {
                        to: at_switch,
                        stiffness: 100.0,
                        damping: 10.0,
                        mass: 1.0,
                        velocity: None,
                        frame_rate: None,
                    },
                },
            },
            &mut f,
        );
        g.tick(0.116, &mut f);
        g.tick(0.15, &mut f);
        assert!(
            g.value(1).unwrap() > at_switch + 1.0,
            "spring should inherit running composite velocity (at_switch={at_switch}, got={:?})",
            g.value(1)
        );
    }

    fn spring(to: f32) -> Driver {
        Driver::Spring {
            to,
            stiffness: 100.0,
            damping: 10.0,
            mass: 1.0,
            velocity: None,
            frame_rate: None,
        }
    }

    #[test]
    fn stopping_delayed_parallel_branch_in_loop_lets_surviving_branch_finish() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: Composite::Loop {
                    child: Box::new(Composite::Parallel {
                        children: vec![
                            Composite::Sequence(vec![
                                Composite::Delay(100.0),
                                Composite::Run {
                                    node: 1,
                                    driver: timing(10.0, 100.0),
                                },
                            ]),
                            Composite::Run {
                                node: 2,
                                driver: timing(20.0, 150.0),
                            },
                        ],
                        stop_together: false,
                    }),
                    iterations: Some(3),
                    reset: true,
                },
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.04);
        // Stop node 1 while its branch is delayed; node 2 must still finish,
        // even if a second Stop hits node 1 while node 2 is draining.
        g.apply(AnimationOp::Stop { node: 1 }, &mut f);
        assert!(f.is_empty() && g.is_animating());
        g.apply(AnimationOp::Stop { node: 1 }, &mut f);
        assert!(f.is_empty() && g.is_animating());
        run(&mut g, &mut f, 0.04, 0.4);
        assert_eq!(f, [Finished::new(2, false)]);
        assert_eq!(g.value(1), Some(0.0));
        assert_eq!(g.value(2), Some(20.0));
        assert!(!g.is_animating());
    }

    #[test]
    fn stopping_delayed_parallel_branch_in_sequence_lets_surviving_branch_finish() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2, 3]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: Composite::Sequence(vec![
                    Composite::Parallel {
                        children: vec![
                            Composite::Sequence(vec![
                                Composite::Delay(100.0),
                                Composite::Run {
                                    node: 1,
                                    driver: timing(10.0, 100.0),
                                },
                            ]),
                            Composite::Run {
                                node: 2,
                                driver: timing(20.0, 150.0),
                            },
                        ],
                        stop_together: false,
                    },
                    Composite::Run {
                        node: 1,
                        driver: timing(30.0, 100.0),
                    },
                    Composite::Run {
                        node: 3,
                        driver: timing(40.0, 100.0),
                    },
                ]),
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.04);
        // Stop node 1 while delayed; later steps targeting 1 and 3 must not
        // kill surviving branch 2, nor run after branch 2 finishes.
        g.apply(AnimationOp::Stop { node: 1 }, &mut f);
        assert!(f.is_empty() && g.is_animating());
        g.apply(AnimationOp::Stop { node: 1 }, &mut f);
        assert!(f.is_empty() && g.is_animating());
        g.apply(AnimationOp::Stop { node: 3 }, &mut f);
        assert!(f.is_empty() && g.is_animating());
        run(&mut g, &mut f, 0.04, 0.5);
        assert_eq!(f, [Finished::new(2, false)]);
        assert_eq!(g.value(1), Some(0.0));
        assert_eq!(g.value(2), Some(20.0));
        assert_eq!(g.value(3), Some(0.0));
        assert!(!g.is_animating());
    }

    #[test]
    fn replacing_multi_node_composite_with_spring_preserves_active_channel_velocity() {
        // Case 1: Parallel(stop_together: true) where node 1 is in a trailing
        // delay and node 2 is actively springing.
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: Composite::Parallel {
                    children: vec![
                        Composite::Sequence(vec![
                            Composite::Run {
                                node: 1,
                                driver: timing(10.0, 50.0),
                            },
                            Composite::Delay(300.0),
                        ]),
                        Composite::Run {
                            node: 2,
                            driver: spring(100.0),
                        },
                    ],
                    stop_together: true,
                },
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.1);
        let at_switch = g.value(2).unwrap();
        assert!(at_switch > 10.0 && at_switch < 90.0);
        // Replace both channels immediately; node 2's spring targets `at_switch`
        // and overshoots only if it inherits the active spring's velocity.
        g.apply(
            AnimationOp::StartComposite {
                animation: 4,
                key: 4,
                spec: Composite::Parallel {
                    children: vec![
                        Composite::Run {
                            node: 1,
                            driver: timing(0.0, 100.0),
                        },
                        Composite::Run {
                            node: 2,
                            driver: spring(at_switch),
                        },
                    ],
                    stop_together: true,
                },
            },
            &mut f,
        );
        assert_eq!(f, [Finished::new(2, false)]);
        g.tick(0.116, &mut f);
        g.tick(0.16, &mut f);
        assert!(
            g.value(2).unwrap() > at_switch + 1.0,
            "spring should inherit active sibling velocity (at_switch={at_switch}, got={:?})",
            g.value(2)
        );

        // Case 2: Sequence([Run(2, spring), Run(1, timing)]) cancelled via
        // later step on node 1 while node 2 is actively springing.
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 6,
                key: 6,
                spec: Composite::Sequence(vec![
                    Composite::Run {
                        node: 2,
                        driver: spring(100.0),
                    },
                    Composite::Run {
                        node: 1,
                        driver: timing(10.0, 100.0),
                    },
                ]),
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.1);
        let at_switch = g.value(2).unwrap();
        g.apply(
            AnimationOp::StartComposite {
                animation: 8,
                key: 8,
                spec: Composite::Parallel {
                    children: vec![
                        Composite::Run {
                            node: 1,
                            driver: timing(0.0, 100.0),
                        },
                        Composite::Run {
                            node: 2,
                            driver: spring(at_switch),
                        },
                    ],
                    stop_together: true,
                },
            },
            &mut f,
        );
        assert_eq!(f, [Finished::new(6, false)]);
        g.tick(0.116, &mut f);
        g.tick(0.16, &mut f);
        assert!(
            g.value(2).unwrap() > at_switch + 1.0,
            "spring should inherit sequence's active velocity (at_switch={at_switch}, got={:?})",
            g.value(2)
        );
    }

    #[test]
    fn delayed_composite_replacement_does_not_preserve_stale_velocity() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: Composite::Parallel {
                    children: vec![
                        Composite::Sequence(vec![
                            Composite::Run {
                                node: 1,
                                driver: timing(10.0, 50.0),
                            },
                            Composite::Delay(300.0),
                        ]),
                        Composite::Run {
                            node: 2,
                            driver: spring(100.0),
                        },
                    ],
                    stop_together: true,
                },
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.1);
        let at_switch = g.value(2).unwrap();
        // Replacement delays node 2 by 100ms, so node 2 must start from rest.
        g.apply(
            AnimationOp::StartComposite {
                animation: 4,
                key: 4,
                spec: Composite::Parallel {
                    children: vec![
                        Composite::Run {
                            node: 1,
                            driver: timing(0.0, 100.0),
                        },
                        Composite::Sequence(vec![
                            Composite::Delay(100.0),
                            Composite::Run {
                                node: 2,
                                driver: spring(at_switch),
                            },
                        ]),
                    ],
                    stop_together: true,
                },
            },
            &mut f,
        );
        assert_eq!(f, [Finished::new(2, false)]);
        f.clear();
        run(&mut g, &mut f, 0.116, 0.3);
        assert!(
            (g.value(2).unwrap() - at_switch).abs() < 1e-3,
            "delayed spring should start from rest (at_switch={at_switch}, got={:?})",
            g.value(2)
        );
    }

    #[test]
    fn cancelling_queued_replacement_clears_preserved_velocity() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: Composite::Parallel {
                    children: vec![
                        Composite::Sequence(vec![
                            Composite::Run {
                                node: 1,
                                driver: timing(10.0, 50.0),
                            },
                            Composite::Delay(300.0),
                        ]),
                        Composite::Run {
                            node: 2,
                            driver: spring(100.0),
                        },
                    ],
                    stop_together: true,
                },
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.1);
        let at_switch = g.value(2).unwrap();
        // Queue an immediate replacement that preserves node 2's velocity...
        g.apply(
            AnimationOp::StartComposite {
                animation: 4,
                key: 4,
                spec: Composite::Parallel {
                    children: vec![
                        Composite::Run {
                            node: 1,
                            driver: timing(0.0, 100.0),
                        },
                        Composite::Run {
                            node: 2,
                            driver: spring(at_switch),
                        },
                    ],
                    stop_together: true,
                },
            },
            &mut f,
        );
        // ...then cancel it before its first tick.
        g.apply(AnimationOp::StopAnimation { animation: 4 }, &mut f);
        assert_eq!(f, [Finished::new(2, false), Finished::new(4, false)]);
        f.clear();
        // A later spring on node 2 must start from rest, not stale velocity.
        g.apply(
            AnimationOp::Start {
                node: 2,
                animation: 6,
                driver: spring(at_switch),
            },
            &mut f,
        );
        g.tick(0.2, &mut f);
        g.tick(0.25, &mut f);
        assert!(
            (g.value(2).unwrap() - at_switch).abs() < 1e-3,
            "cancelled queued replacement should clear idle velocity (at_switch={at_switch}, got={:?})",
            g.value(2)
        );
    }

    #[test]
    fn stopping_zero_duration_sequence_head_clears_later_preserved_velocity() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: Composite::Parallel {
                    children: vec![
                        Composite::Sequence(vec![
                            Composite::Run {
                                node: 1,
                                driver: timing(10.0, 50.0),
                            },
                            Composite::Delay(300.0),
                        ]),
                        Composite::Run {
                            node: 2,
                            driver: spring(100.0),
                        },
                    ],
                    stop_together: true,
                },
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.1);
        let at_switch = g.value(2).unwrap();
        // Queue a Sequence whose 0ms head finishes immediately so node 2's
        // velocity is preserved for step 2...
        g.apply(
            AnimationOp::StartComposite {
                animation: 4,
                key: 4,
                spec: Composite::Sequence(vec![
                    Composite::Run {
                        node: 1,
                        driver: timing(0.0, 0.0),
                    },
                    Composite::Run {
                        node: 2,
                        driver: spring(at_switch),
                    },
                ]),
            },
            &mut f,
        );
        // ...then stop node 1 before the first tick, cancelling the whole sequence.
        g.apply(AnimationOp::Stop { node: 1 }, &mut f);
        assert_eq!(f, [Finished::new(2, false), Finished::new(4, false)]);
        f.clear();
        // An unrelated later spring on node 2 must start from rest.
        g.apply(
            AnimationOp::Start {
                node: 2,
                animation: 6,
                driver: spring(at_switch),
            },
            &mut f,
        );
        g.tick(0.2, &mut f);
        g.tick(0.25, &mut f);
        assert!(
            (g.value(2).unwrap() - at_switch).abs() < 1e-3,
            "stopping sequence head should clear preserved velocity on later steps (at_switch={at_switch}, got={:?})",
            g.value(2)
        );
    }

    #[test]
    fn draining_unbounded_loop_reports_finite_deadline() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: Composite::Loop {
                    child: Box::new(Composite::Parallel {
                        children: vec![
                            Composite::Sequence(vec![
                                Composite::Delay(100.0),
                                Composite::Run {
                                    node: 1,
                                    driver: timing(10.0, 100.0),
                                },
                            ]),
                            Composite::Run {
                                node: 2,
                                driver: timing(20.0, 150.0),
                            },
                        ],
                        stop_together: false,
                    }),
                    iterations: None,
                    reset: true,
                },
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.04);
        assert!(!g.is_finishing());
        assert_eq!(g.deadline(0.04), None);

        // Cancelling node 1's delayed branch leaves only the finite survivor on
        // node 2, so the unbounded loop will now terminate and must expose a
        // finite completion deadline (e.g. for hidden-window deadline ticks).
        g.apply(AnimationOp::Stop { node: 1 }, &mut f);
        assert!(f.is_empty() && g.is_animating());
        assert!(g.is_finishing());
        let deadline = g
            .deadline(0.04)
            .expect("draining unbounded loop must expose a finite deadline");
        assert!(deadline > 0.04 && deadline < 0.2);

        g.tick(deadline, &mut f);
        assert_eq!(f, [Finished::new(2, false)]);
        assert_eq!(g.value(1), Some(0.0));
        assert_eq!(g.value(2), Some(20.0));
        assert!(!g.is_animating());
        assert!(!g.is_finishing());
        assert_eq!(g.deadline(deadline), None);
    }

    #[test]
    fn advancing_failed_sequence_clears_preserved_tail_velocity() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1, 2]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 2,
                key: 2,
                spec: Composite::Parallel {
                    children: vec![
                        Composite::Sequence(vec![
                            Composite::Run {
                                node: 1,
                                driver: timing(10.0, 50.0),
                            },
                            Composite::Delay(300.0),
                        ]),
                        Composite::Run {
                            node: 2,
                            driver: spring(100.0),
                        },
                    ],
                    stop_together: true,
                },
            },
            &mut f,
        );
        run(&mut g, &mut f, 0.0, 0.1);
        let at_switch = g.value(2).unwrap();

        // 17 zero-duration runs on node 1 exceed run_programs's 16-pass limit
        // on the first tick, so node 2's spring has not started yet when node 1
        // is released between ticks.
        let mut steps = Vec::with_capacity(18);
        for _ in 0..17 {
            steps.push(Composite::Run {
                node: 1,
                driver: timing(0.0, 0.0),
            });
        }
        steps.push(Composite::Run {
            node: 2,
            driver: spring(at_switch),
        });
        g.apply(
            AnimationOp::StartComposite {
                animation: 4,
                key: 4,
                spec: Composite::Sequence(steps),
            },
            &mut f,
        );
        assert_eq!(f, [Finished::new(2, false)]);
        f.clear();

        g.tick(0.116, &mut f);
        // Release node 1 between ticks; the next tick fails advancing step 17
        // and drops the sequence without ever starting node 2's spring.
        g.apply(AnimationOp::Release { node: 1 }, &mut f);
        g.tick(0.132, &mut f);
        assert_eq!(f, [Finished::new(4, false)]);
        f.clear();

        // An unrelated later spring on node 2 must start from rest.
        g.apply(
            AnimationOp::Start {
                node: 2,
                animation: 6,
                driver: spring(at_switch),
            },
            &mut f,
        );
        g.tick(0.2, &mut f);
        g.tick(0.25, &mut f);
        assert!(
            (g.value(2).unwrap() - at_switch).abs() < 1e-3,
            "failed sequence advance should clear preserved tail velocity (at_switch={at_switch}, got={:?})",
            g.value(2)
        );
    }

    /// A graph with value 1 running a linear timing to 100 over 300 ms,
    /// stepped first by a display frame at 1 s.
    fn started_at_one_second() -> (Graph, Vec<Finished>) {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1]);
        g.apply(
            AnimationOp::Start {
                node: 1,
                animation: 1,
                driver: timing(100.0, 300.0),
            },
            &mut f,
        );
        g.tick_frame(1.0, &mut f);
        assert_eq!(g.value(1), Some(0.0));
        (g, f)
    }

    #[test]
    fn a_frame_held_after_the_first_step_does_not_skip_the_start() {
        // The UI thread is held 200 ms after the first step (what the
        // change that started it mounts and lays out).
        let (mut g, mut f) = started_at_one_second();
        g.tick_frame(1.2, &mut f);
        // It counts from about this frame: one frame in, not 200 ms.
        let one_frame = 100.0 / 300.0 * (1000.0 / 60.0);
        assert!(
            (g.value(1).unwrap() - one_frame).abs() < 0.1,
            "{:?}",
            g.value(1)
        );
        // Only the first frame counts again: a later held frame skips.
        g.tick_frame(1.4, &mut f);
        let later = one_frame + 100.0 / 300.0 * 200.0;
        assert!(
            (g.value(1).unwrap() - later).abs() < 0.1,
            "{:?}",
            g.value(1)
        );
        // It ends 300 ms after the frame it counts from.
        let from = 1.2 - 1.0 / 60.0;
        g.tick_frame(from + 0.3 - 1e-4, &mut f);
        assert!(f.iter().all(|e| e.animation != 1));
        g.tick_frame(from + 0.3 + 1e-6, &mut f);
        assert!(f.iter().any(|e| e.animation == 1 && e.finished));
    }

    #[test]
    fn a_deadline_after_the_first_step_keeps_the_real_time() {
        // No frame is drawn (a hidden window): the deadline's tick is real
        // time, and the frames after it are past the first.
        let (mut g, mut f) = started_at_one_second();
        g.tick(1.2, &mut f);
        assert!(
            (g.value(1).unwrap() - 200.0 / 3.0).abs() < 0.1,
            "{:?}",
            g.value(1)
        );
        g.tick_frame(1.25, &mut f);
        assert!(
            (g.value(1).unwrap() - 250.0 / 3.0).abs() < 0.1,
            "{:?}",
            g.value(1)
        );
    }

    #[test]
    fn frames_at_the_display_pace_keep_the_start() {
        let (mut g, mut f) = started_at_one_second();
        // A frame or two late (40 ms) is not a held first frame.
        g.tick_frame(1.04, &mut f);
        assert!((g.value(1).unwrap() - 100.0 / 300.0 * 40.0).abs() < 0.1);
        // An animation capped at 10 Hz steps every 100 ms by design.
        values(&mut g, &mut f, &[2]);
        g.apply(
            AnimationOp::Start {
                node: 2,
                animation: 2,
                driver: Driver::Timing {
                    to: 100.0,
                    duration_ms: 1000.0,
                    easing: Easing::Linear,
                    delay_ms: 0.0,
                    frame_rate: Some(10.0),
                },
            },
            &mut f,
        );
        g.tick_frame(2.0, &mut f);
        g.tick_frame(2.1, &mut f);
        assert!((g.value(2).unwrap() - 10.0).abs() < 0.1, "{:?}", g.value(2));
    }

    #[test]
    fn a_held_first_frame_moves_a_composite_and_its_steps_together() {
        let mut g = Graph::default();
        let mut f = Vec::new();
        values(&mut g, &mut f, &[1]);
        g.apply(
            AnimationOp::StartComposite {
                animation: 5,
                key: 1,
                spec: Composite::Sequence(vec![
                    Composite::Delay(100.0),
                    Composite::Run {
                        node: 1,
                        driver: timing(100.0, 100.0),
                    },
                ]),
            },
            &mut f,
        );
        g.tick_frame(1.0, &mut f);
        // Held 300 ms: past the delay and the whole run, counted from the
        // first step. It counts from about this frame instead.
        g.tick_frame(1.3, &mut f);
        assert_eq!(g.value(1), Some(0.0), "still in the delay");
        assert!(f.iter().all(|e| e.animation != 5));
        // The delay ends 100 ms after the frame it counts from, then the run
        // takes 100 ms.
        let from = 1.3 - 1.0 / 60.0;
        g.tick_frame(from + 0.15, &mut f);
        assert!((g.value(1).unwrap() - 50.0).abs() < 0.5, "{:?}", g.value(1));
        g.tick_frame(from + 0.2 + 1e-6, &mut f);
        assert!(f.iter().any(|e| e.animation == 5 && e.finished));
    }

    fn anim_bits_eq(a: AnimationValue, b: AnimationValue) -> bool {
        match (a, b) {
            (AnimationValue::Number(x), AnimationValue::Number(y)) => x.to_bits() == y.to_bits(),
            (AnimationValue::Color(x), AnimationValue::Color(y)) => x == y,
            _ => false,
        }
    }

    /// Evaluates `nodes` on a cloned copy whose every slot is forced dirty,
    /// verifying bit-exact equivalence with incremental dirty propagation.
    fn assert_matches_full_eval(g: &Graph, nodes: &[NodeId]) {
        let full = g.clone();
        for slot in full.slots.iter().flatten() {
            slot.dirty.set(true);
        }
        for &node in nodes {
            let inc = g.eval(node);
            let brute = full.eval(node);
            assert!(
                anim_bits_eq(inc, brute),
                "node {node}: dirty eval {inc:?} != brute-force {brute:?}"
            );
        }
    }

    #[test]
    fn dirty_propagation_matches_full_evaluation_across_drivers_and_ops() {
        let mut g = Graph::default();
        let mut f = Vec::new();

        // Active subgraph A: timing (1) -> interpolate (10) -> math (11) -> color interpolate (12)
        // Active subgraph B: spring (2) -> math with A (13)
        // Active subgraph C: decay (3) -> diffClamp with dynamic max (4 -> 14)
        // Idle subgraph D: value (5) -> interpolate (20) -> math (21)
        let setup = [
            AnimationOp::CreateValue {
                node: 1,
                value: 0.0,
            },
            AnimationOp::CreateValue {
                node: 2,
                value: 0.0,
            },
            AnimationOp::CreateValue {
                node: 3,
                value: 0.0,
            },
            AnimationOp::CreateValue {
                node: 4,
                value: 40.0,
            },
            AnimationOp::CreateValue {
                node: 5,
                value: 7.0,
            },
            AnimationOp::CreateInterpolate {
                node: 10,
                input: 1,
                input_range: vec![0.0, 1.0],
                output: Output::Numbers(vec![0.0, 100.0]),
                extrapolate_left: Extrapolate::Clamp,
                extrapolate_right: Extrapolate::Clamp,
                easing: Easing::EaseInOut,
            },
            AnimationOp::CreateMath {
                node: 11,
                op: MathOp::Mul,
                a: Operand::Node(10),
                b: Operand::Const(0.5),
            },
            AnimationOp::CreateInterpolate {
                node: 12,
                input: 11,
                input_range: vec![0.0, 50.0],
                output: Output::Colors(vec![0x0000_00ff, 0xff80_40ff]),
                extrapolate_left: Extrapolate::Clamp,
                extrapolate_right: Extrapolate::Clamp,
                easing: Easing::Linear,
            },
            AnimationOp::CreateMath {
                node: 13,
                op: MathOp::Add,
                a: Operand::Node(2),
                b: Operand::Node(11),
            },
            AnimationOp::CreateDiffClamp {
                node: 14,
                input: 3,
                min: Operand::Const(0.0),
                max: Operand::Node(4),
                snap: false,
            },
            AnimationOp::CreateInterpolate {
                node: 20,
                input: 5,
                input_range: vec![0.0, 10.0],
                output: Output::Numbers(vec![0.0, 200.0]),
                extrapolate_left: Extrapolate::Extend,
                extrapolate_right: Extrapolate::Extend,
                easing: Easing::Linear,
            },
            AnimationOp::CreateMath {
                node: 21,
                op: MathOp::Add,
                a: Operand::Node(20),
                b: Operand::Const(3.0),
            },
        ];
        for op in setup {
            g.apply(op, &mut f);
        }

        let all = [1, 2, 3, 4, 5, 10, 11, 12, 13, 14, 20, 21];
        assert_matches_full_eval(&g, &all);

        // Start timing on 1, spring on 2, decay on 3.
        g.apply(
            AnimationOp::Start {
                node: 1,
                animation: 1,
                driver: Driver::Timing {
                    to: 1.0,
                    duration_ms: 500.0,
                    easing: Easing::EaseOut,
                    delay_ms: 0.0,
                    frame_rate: None,
                },
            },
            &mut f,
        );
        g.apply(
            AnimationOp::Start {
                node: 2,
                animation: 2,
                driver: Driver::Spring {
                    to: 50.0,
                    stiffness: 180.0,
                    damping: 18.0,
                    mass: 1.0,
                    velocity: Some(10.0),
                    frame_rate: None,
                },
            },
            &mut f,
        );
        g.apply(
            AnimationOp::Start {
                node: 3,
                animation: 3,
                driver: Driver::Decay {
                    velocity: Some(400.0),
                    deceleration: 0.995,
                    clamp: Some((0.0, 120.0)),
                    bounce: 0.3,
                    frame_rate: None,
                },
            },
            &mut f,
        );

        for step in 0..40 {
            let t = step as f64 / 60.0;
            g.tick(t, &mut f);
            // Idle subgraph D must stay clean across active ticks.
            assert!(!g.slot(5).unwrap().dirty.get());
            assert!(!g.slot(20).unwrap().dirty.get());
            assert!(!g.slot(21).unwrap().dirty.get());
            assert_matches_full_eval(&g, &all);
        }

        // Dynamic max bound change invalidates diffClamp (14) without touching D.
        g.set(4, 25.0, &mut f);
        assert!(g.slot(14).unwrap().dirty.get());
        assert!(!g.slot(21).unwrap().dirty.get());
        assert_matches_full_eval(&g, &all);

        // Offset ops and SetOutput propagate to dependents only.
        g.apply(
            AnimationOp::SetOffset {
                node: 1,
                offset: 0.25,
            },
            &mut f,
        );
        assert!(g.slot(12).unwrap().dirty.get());
        assert!(!g.slot(21).unwrap().dirty.get());
        assert_matches_full_eval(&g, &all);

        g.apply(AnimationOp::FlattenOffset { node: 1 }, &mut f);
        assert_matches_full_eval(&g, &all);

        g.apply(AnimationOp::ExtractOffset { node: 1 }, &mut f);
        assert_matches_full_eval(&g, &all);

        g.apply(
            AnimationOp::SetOutput {
                node: 10,
                output: Output::Numbers(vec![10.0, 90.0]),
            },
            &mut f,
        );
        assert!(g.slot(10).unwrap().dirty.get());
        assert!(g.slot(13).unwrap().dirty.get());
        assert!(!g.slot(21).unwrap().dirty.get());
        assert_matches_full_eval(&g, &all);
    }

    #[test]
    fn forward_references_overwrites_cycles_and_releases_maintain_reverse_edges() {
        let mut g = Graph::default();
        let mut f = Vec::new();

        // Forward reference: derived node 3 created before input node 1.
        g.apply(add(3, 1, Operand::Const(2.0)), &mut f);
        g.apply(add(5, 3, Operand::Const(10.0)), &mut f);
        assert_eq!(g.eval(5), AnimationValue::Number(12.0));
        assert!(!g.slot(5).unwrap().dirty.get());

        // Creating node 1 later connects pending edge and dirties 3 and 5.
        g.apply(
            AnimationOp::CreateValue {
                node: 1,
                value: 4.0,
            },
            &mut f,
        );
        assert!(g.slot(3).unwrap().dirty.get());
        assert!(g.slot(5).unwrap().dirty.get());
        assert_eq!(g.eval(5), AnimationValue::Number(16.0));

        // Releasing node 1 dirties surviving dependents (now read 0).
        g.apply(AnimationOp::Release { node: 1 }, &mut f);
        assert!(g.slot(3).unwrap().dirty.get());
        assert!(g.slot(5).unwrap().dirty.get());
        assert_eq!(g.eval(5), AnimationValue::Number(12.0));

        // Re-creating node 1 reconnects pending dependents cleanly.
        g.apply(
            AnimationOp::CreateValue {
                node: 1,
                value: 9.0,
            },
            &mut f,
        );
        assert_eq!(g.eval(5), AnimationValue::Number(21.0));

        // Overwriting node 3 to read a new node 7 detaches edge from 1.
        g.apply(
            AnimationOp::CreateValue {
                node: 7,
                value: 100.0,
            },
            &mut f,
        );
        g.apply(add(3, 7, Operand::Const(1.0)), &mut f);
        assert_eq!(g.eval(5), AnimationValue::Number(111.0));
        // Updating old input 1 must no longer dirty 3 or 5.
        g.set(1, 50.0, &mut f);
        assert!(!g.slot(3).unwrap().dirty.get());
        assert!(!g.slot(5).unwrap().dirty.get());

        // Cycles terminate without hanging (returning at MAX_DEPTH) and never
        // cache cut values.
        g.apply(add(30, 31, Operand::Const(1.0)), &mut f);
        g.apply(add(31, 30, Operand::Const(1.0)), &mut f);
        assert_eq!(g.eval(30), AnimationValue::Number((MAX_DEPTH + 1) as f32));
        assert!(g.slot(30).unwrap().dirty.get());

        // Self-reference terminates cleanly without caching cut values.
        g.apply(add(40, 40, Operand::Const(1.0)), &mut f);
        assert_eq!(g.eval(40), AnimationValue::Number((MAX_DEPTH + 1) as f32));
        assert!(g.slot(40).unwrap().dirty.get());

        // Releasing all readers clears pending edges with no leaks.
        for n in [5, 3, 7, 1, 30, 31, 40] {
            g.apply(AnimationOp::Release { node: n }, &mut f);
        }
        assert!(g.pending_dependents.is_empty());
    }

    #[test]
    fn tracked_dirty_nodes_deduplicate_and_drain_only_affected_subgraph() {
        let mut g = Graph::new_tracked();
        let mut f = Vec::new();
        g.apply(
            AnimationOp::CreateValue {
                node: 1,
                value: 1.0,
            },
            &mut f,
        );
        g.apply(add(2, 1, Operand::Const(1.0)), &mut f);
        g.apply(add(3, 1, Operand::Const(2.0)), &mut f);
        g.apply(add(4, 2, Operand::Node(3)), &mut f);
        g.apply(
            AnimationOp::CreateValue {
                node: 10,
                value: 5.0,
            },
            &mut f,
        );
        g.apply(add(11, 10, Operand::Const(1.0)), &mut f);

        let mut dirty = Vec::new();
        g.drain_dirty(&mut dirty);
        dirty.sort_unstable();
        assert_eq!(dirty, vec![1, 2, 3, 4, 10, 11]);
        assert_eq!(g.eval(4), AnimationValue::Number(5.0));
        assert_eq!(g.eval(11), AnimationValue::Number(6.0));

        // Multiple mutations to node 1 before draining emit each node in A once.
        g.set(1, 2.0, &mut f);
        g.set(1, 3.0, &mut f);
        dirty.clear();
        g.drain_dirty(&mut dirty);
        dirty.sort_unstable();
        assert_eq!(dirty, vec![1, 2, 3, 4]);

        // Unchanged set emits nothing.
        g.set(1, 3.0, &mut f);
        dirty.clear();
        g.drain_dirty(&mut dirty);
        assert!(dirty.is_empty());
    }

    #[test]
    fn indexed_programs_preserve_order_cleanup_and_large_node_dedup() {
        let mut g = Graph::new_tracked();
        let mut f = Vec::new();
        // > 16 nodes to exercise the FxHashSet deduplication branch in `Composite::nodes`.
        let mut children = Vec::new();
        for n in 1..=24u32 {
            g.apply(
                AnimationOp::CreateValue {
                    node: n,
                    value: 0.0,
                },
                &mut f,
            );
            children.push(Composite::Run {
                node: n,
                driver: Driver::Timing {
                    to: 1.0,
                    duration_ms: 200.0,
                    easing: Easing::Linear,
                    delay_ms: 0.0,
                    frame_rate: None,
                },
            });
        }
        // Repeat earlier nodes to verify first-seen deduplication order.
        children.push(Composite::Run {
            node: 5,
            driver: Driver::Timing {
                to: 2.0,
                duration_ms: 100.0,
                easing: Easing::Linear,
                delay_ms: 0.0,
                frame_rate: None,
            },
        });
        let spec = Composite::Sequence(children);
        let mut nodes = Vec::new();
        spec.nodes(&mut nodes);
        assert_eq!(nodes, (1..=24u32).collect::<Vec<_>>());

        // Start two programs sharing the same key on distinct nodes and reset by key.
        g.apply(
            AnimationOp::StartComposite {
                animation: 10,
                key: 77,
                spec: Composite::Sequence(vec![
                    Composite::Delay(100.0),
                    Composite::Run {
                        node: 1,
                        driver: Driver::Timing {
                            to: 10.0,
                            duration_ms: 100.0,
                            easing: Easing::Linear,
                            delay_ms: 0.0,
                            frame_rate: None,
                        },
                    },
                ]),
            },
            &mut f,
        );
        g.apply(
            AnimationOp::StartComposite {
                animation: 11,
                key: 77,
                spec: Composite::Sequence(vec![
                    Composite::Delay(100.0),
                    Composite::Run {
                        node: 2,
                        driver: Driver::Timing {
                            to: 20.0,
                            duration_ms: 100.0,
                            easing: Easing::Linear,
                            delay_ms: 0.0,
                            frame_rate: None,
                        },
                    },
                ]),
            },
            &mut f,
        );
        g.apply(AnimationOp::ResetComposite { key: 77 }, &mut f);
        let ids: Vec<_> = f.iter().map(|x| (x.animation, x.finished)).collect();
        assert_eq!(ids, vec![(10, false), (11, false)]);
        assert!(g.programs.is_empty());
        assert!(g.programs.by_id.is_empty());
        assert!(g.programs.by_key.is_empty());
        assert!(g.programs.by_node.is_empty());

        // Overwriting an animating value node cleans up its `animating` entry cleanly.
        f.clear();
        g.apply(
            AnimationOp::Start {
                node: 3,
                animation: 20,
                driver: Driver::Timing {
                    to: 5.0,
                    duration_ms: 500.0,
                    easing: Easing::Linear,
                    delay_ms: 0.0,
                    frame_rate: None,
                },
            },
            &mut f,
        );
        assert!(g.is_animating());
        g.apply(
            AnimationOp::CreateValue {
                node: 3,
                value: 1.0,
            },
            &mut f,
        );
        assert!(!g.is_animating());

        // `settle` returns false when no snapping diffClamps exist, and cleans up on release.
        assert!(!g.settle(1));
        g.apply(
            AnimationOp::CreateDiffClamp {
                node: 100,
                input: 1,
                min: Operand::Const(0.0),
                max: Operand::Const(50.0),
                snap: true,
            },
            &mut f,
        );
        assert_eq!(g.snap_clamps, vec![100]);
        g.apply(AnimationOp::Release { node: 100 }, &mut f);
        assert!(g.snap_clamps.is_empty());
        assert!(!g.settle(1));
    }

    /// 1,000 idle animation chains + 1 active driver ticked for 1,000 frames:
    /// `cargo test --release -p nsh-core bench_animation_dirty_eval -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn bench_animation_dirty_eval() {
        use crate::{
            MountItem,
            animation::{AnimationProp, Animator},
        };

        let idle_chains = 1_000u32;
        let mut a = Animator::default();
        let mut next = 1u32;
        let mut build_chain =
            |a: &mut Animator, view_id: u32, start_val: f32| -> (NodeId, NodeId) {
                let root = next;
                let interp1 = next + 1;
                let scaled = next + 2;
                let out = next + 3;
                next += 4;
                a.apply(&MountItem::Animation(AnimationOp::CreateValue {
                    node: root,
                    value: start_val,
                }));
                a.apply(&MountItem::Animation(AnimationOp::CreateInterpolate {
                    node: interp1,
                    input: root,
                    input_range: vec![0.0, 0.5, 1.0],
                    output: Output::Numbers(vec![0.0, 50.0, 100.0]),
                    extrapolate_left: Extrapolate::Clamp,
                    extrapolate_right: Extrapolate::Clamp,
                    easing: Easing::EaseInOut,
                }));
                a.apply(&MountItem::Animation(AnimationOp::CreateMath {
                    node: scaled,
                    op: MathOp::Mul,
                    a: Operand::Node(interp1),
                    b: Operand::Const(0.01),
                }));
                a.apply(&MountItem::Animation(AnimationOp::CreateInterpolate {
                    node: out,
                    input: scaled,
                    input_range: vec![0.0, 1.0],
                    output: Output::Numbers(vec![0.2, 1.0]),
                    extrapolate_left: Extrapolate::Clamp,
                    extrapolate_right: Extrapolate::Clamp,
                    easing: Easing::Linear,
                }));
                a.apply(&MountItem::AnimationBindings {
                    id: view_id,
                    bindings: vec![(AnimationProp::Opacity, out)],
                });
                (root, out)
            };

        for i in 0..idle_chains {
            build_chain(&mut a, i + 1, 0.5);
        }
        let (active_root, _active_out) = build_chain(&mut a, idle_chains + 1, 0.0);

        // Initial write flushes all 1,001 newly bound views.
        let mut init_writes = 0usize;
        a.write_dirty(Some, |_, _, _| init_writes += 1);
        assert_eq!(init_writes, idle_chains as usize + 1);

        a.apply(&MountItem::Animation(AnimationOp::Start {
            node: active_root,
            animation: 1,
            driver: Driver::Timing {
                to: 1.0,
                duration_ms: 20_000.0,
                easing: Easing::Linear,
                delay_ms: 0.0,
                frame_rate: None,
            },
        }));

        let frames = 1_000u32;
        let start = std::time::Instant::now();
        let mut total_writes = 0usize;
        let mut checksum = 0.0f32;
        for f in 0..frames {
            a.tick(f as f64 / 60.0);
            a.write_dirty(Some, |_id, values, _| {
                total_writes += 1;
                checksum += values.opacity.unwrap_or(0.0);
            });
        }
        let elapsed = start.elapsed();
        println!(
            "bench_animation_dirty_eval: {} idle chains + 1 active x {} frames = {:?} ({:?}/frame, {} writes, checksum={checksum})",
            idle_chains,
            frames,
            elapsed,
            elapsed / frames,
            total_writes,
        );
        // Frame 0 starts at 0.0 (unchanged), frames 1..1000 move only the 1 active view.
        assert!(total_writes <= frames as usize);
    }

    /// 1,000 active composite motions (`Parallel` of `Sequence([Delay, Timing])`) +
    /// 1,000 frames of 120 Hz scroll `set()` + stopping/releasing all composites:
    /// `cargo test --release -p nsh-core bench_composite_interrupt_pending -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn bench_composite_interrupt_pending() {
        let count = 1_000u32;
        let scroll_node = 1u32;
        let mut g = Graph::new_tracked();
        let mut f = Vec::new();
        g.apply(
            AnimationOp::CreateValue {
                node: scroll_node,
                value: 0.0,
            },
            &mut f,
        );
        let mut next_node = 10u32;
        let mut composites = Vec::with_capacity(count as usize);
        for i in 0..count {
            let n0 = next_node;
            let n1 = next_node + 1;
            let n2 = next_node + 2;
            next_node += 3;
            for n in [n0, n1, n2] {
                g.apply(
                    AnimationOp::CreateValue {
                        node: n,
                        value: 0.0,
                    },
                    &mut f,
                );
            }
            let driver = Driver::Timing {
                to: 1.0,
                duration_ms: 400.0,
                easing: Easing::EaseOut,
                delay_ms: 0.0,
                frame_rate: None,
            };
            let spec = Composite::Parallel {
                children: vec![
                    Composite::Sequence(vec![
                        Composite::Delay(50.0 + (i % 20) as f32 * 10.0),
                        Composite::Run { node: n0, driver },
                    ]),
                    Composite::Sequence(vec![
                        Composite::Delay(50.0 + (i % 20) as f32 * 10.0),
                        Composite::Run { node: n1, driver },
                    ]),
                    Composite::Sequence(vec![
                        Composite::Delay(50.0 + (i % 20) as f32 * 10.0),
                        Composite::Run { node: n2, driver },
                    ]),
                ],
                stop_together: true,
            };
            composites.push((i + 1, i + 1, spec));
        }

        // Phase 1: Start 1,000 staggered composite motions.
        let t0 = std::time::Instant::now();
        for (anim_id, key, spec) in &composites {
            g.apply(
                AnimationOp::StartComposite {
                    animation: *anim_id,
                    key: *key,
                    spec: spec.clone(),
                },
                &mut f,
            );
        }
        let start_elapsed = t0.elapsed();

        // Advance one frame so delays are armed.
        g.tick(0.0, &mut f);

        // Phase 2: 1,000 scroll `set()` updates while 1,000 composites are pending/running.
        let scroll_frames = 1_000u32;
        let t1 = std::time::Instant::now();
        for frame in 1..=scroll_frames {
            g.set(scroll_node, frame as f32 * 4.0, &mut f);
        }
        let scroll_elapsed = t1.elapsed();

        // Phase 3: Stop and release all 1,000 composites.
        let t2 = std::time::Instant::now();
        for (anim_id, key, _) in &composites {
            g.apply(
                AnimationOp::StopAnimation {
                    animation: *anim_id,
                },
                &mut f,
            );
            g.apply(AnimationOp::ReleaseComposite { key: *key }, &mut f);
        }
        let stop_elapsed = t2.elapsed();

        println!(
            "bench_composite_interrupt_pending ({count} composites): start={start_elapsed:?}, scroll_1000={scroll_elapsed:?} ({:?}/frame), stop_release={stop_elapsed:?}, total={:?}",
            scroll_elapsed / scroll_frames,
            start_elapsed + scroll_elapsed + stop_elapsed,
        );
        assert_eq!(f.len(), count as usize);
    }

    /// 1,000 parallel composite leaves starting and completing on the same frame:
    /// `cargo test --release -p nsh-core bench_composite_parallel_leaf_ends -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn bench_composite_parallel_leaf_ends() {
        let leaves = 1_000u32;
        let mut g = Graph::new_tracked();
        let mut f = Vec::new();
        let mut children = Vec::with_capacity(leaves as usize);
        for i in 1..=leaves {
            g.apply(
                AnimationOp::CreateValue {
                    node: i,
                    value: 0.0,
                },
                &mut f,
            );
            children.push(Composite::Run {
                node: i,
                driver: Driver::Timing {
                    to: 1.0,
                    duration_ms: 100.0,
                    easing: Easing::Linear,
                    delay_ms: 0.0,
                    frame_rate: None,
                },
            });
        }
        let spec = Composite::Parallel {
            children,
            stop_together: true,
        };

        let rounds = 20u32;
        let t0 = std::time::Instant::now();
        for r in 0..rounds {
            f.clear();
            g.apply(
                AnimationOp::StartComposite {
                    animation: r + 1,
                    key: 1,
                    spec: spec.clone(),
                },
                &mut f,
            );
            let base = r as f64;
            g.tick(base, &mut f);
            g.tick(base + 0.05, &mut f);
            g.tick(base + 0.2, &mut f);
            assert_eq!(f.len(), 1);
            assert!(f[0].finished);
        }
        let elapsed = t0.elapsed();
        println!(
            "bench_composite_parallel_leaf_ends ({leaves} leaves x {rounds} rounds): {elapsed:?} ({:?}/round)",
            elapsed / rounds,
        );
    }
}
