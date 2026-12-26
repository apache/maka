//! The reactive graph JS runs on: the generic graph of
//! [`nsh_core::reactive`] with QuickJS values and functions, and the JS
//! objects and natives over it.
//!
//! Reading a signal or a memo is a call of a native callable object (a few
//! nanoseconds, cheaper than calling a JS function); writing one marks its
//! dependants and runs the effects in Rust; only the user's closures run in
//! the interpreter. The scheduling is Solid 1.9's (`nsh_core::reactive`),
//! which the runtime and apps rely on.
//!
//! Lifetimes: a signal lives as long as its JS object (the object's GC mark
//! reports the value, so cycles through it are collected); memos and
//! effects belong to the owner they were made under and are disposed with
//! it; a memo's object keeps reading its last value after that. A memo a hot
//! update parked ([`crate::hot::park_on_rerun`]) lives as long as its object,
//! as a signal does. Nothing here holds a Rust reference across a call into
//! JS (which may re-enter) or across freeing a JS value (which may finalize a
//! signal or memo object, whose finalizer updates the graph): the graph is
//! reached through the context's opaque pointer, every access is short, and
//! values leave their node before they are freed.

use std::{
    cell::Cell,
    ffi::{CStr, c_int, c_void},
    ptr,
    rc::Rc,
};

#[cfg(test)]
use nsh_core::reactive::UNOWNED;
use nsh_core::reactive::{self as r, Equals, Kind};
#[cfg(test)]
use rquickjs::Ctx;
use rquickjs::qjs;

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;

/// The graph's host: QuickJS values, functions as computations, equality
/// functions and cleanups, reached through the context's state.
#[derive(Clone, Copy)]
pub(crate) struct Js {
    cx: *mut JsContext,
    state: *mut crate::state::State,
}

impl Js {
    /// Resolve the context's state once per graph operation. The state stays
    /// in its box until uninstall, even across reentrant calls into JS.
    #[inline]
    pub(crate) fn new(cx: *mut JsContext) -> Self {
        Self {
            cx,
            state: crate::state::state(cx),
        }
    }
}

/// The graph JS runs on.
pub(crate) type Graph = r::Graph<Js>;

/// What the JS host keeps in the graph.
pub(crate) struct JsData {
    cx: *mut JsContext,
    classes: Classes,
    /// The first exception of a round, thrown when the round ends.
    error: Option<JsValue>,
    /// The context key of error boundaries (`ErrorBoundary`): its value is
    /// the boundary's signal of the error it shows (owned).
    boundary_key: JsValue,
    /// The context key of loading boundaries (`Loading`): its value is the
    /// boundary's signal counting the first loads it waits for (owned).
    loading_key: JsValue,
    /// Exceptions error boundaries caught, with the boundary's signal
    /// (owned): delivered once no computation runs ([`finish`]), as a
    /// boundary shows its fallback by running again.
    caught: Vec<(JsValue, JsValue)>,
    /// How many computations run now (nested).
    running: u32,
    /// The trampoline listeners run through and its native end (owned),
    /// made on the first event ([`call_listener`]).
    listener_call: Option<(JsValue, JsValue)>,
    /// The batches of the listeners running now, innermost last.
    listener_batches: Vec<(bool, bool)>,
    /// Maps a script location to the app's sources (`bundle.js:3:5` →
    /// `App.tsx:12:5`), for the write sites of debug warnings.
    #[cfg(debug_assertions)]
    pub(crate) source_mapper: Option<SourceMapper>,
}

#[cfg(debug_assertions)]
/// Maps a script location to the app's sources.
pub(crate) type SourceMapper = std::rc::Rc<dyn Fn(&str) -> String>;

/// A context value set by a provider.
pub(crate) struct JsFrame {
    key: JsValue,
    value: JsValue,
    cx: *mut JsContext,
}

impl Drop for JsFrame {
    fn drop(&mut self) {
        // SAFETY: frames only live in a graph, which is torn down before
        // its context.
        unsafe {
            qjs::JS_FreeValue(self.cx, self.key);
            qjs::JS_FreeValue(self.cx, self.value);
        }
    }
}

// SAFETY: the graph is reached through the context's state, and the
// generic graph and the natives here take only short borrows of it.
unsafe impl r::Host for Js {
    type Value = JsValue;
    type Func = JsValue;
    type Equals = JsValue;
    type Cleanup = JsValue;
    type Context = JsFrame;
    type Data = JsData;

    #[inline]
    unsafe fn graph<'a>(self) -> &'a mut Graph {
        // SAFETY: as the caller promises; a projection of the state's field.
        unsafe { &mut (*self.state).graph }
    }

    #[inline]
    fn empty() -> JsValue {
        UNDEFINED
    }

    #[inline]
    fn dup(self, v: &JsValue) -> JsValue {
        // SAFETY: a live value.
        unsafe { qjs::JS_DupValue(self.cx, *v) }
    }

    #[inline]
    fn free(self, v: JsValue) {
        // SAFETY: an owned value.
        unsafe { qjs::JS_FreeValue(self.cx, v) }
    }

    #[inline]
    fn dup_func(self, f: &JsValue) -> JsValue {
        self.dup(f)
    }

    #[inline]
    fn free_func(self, f: JsValue) {
        self.free(f)
    }

    fn dup_equals(self, e: &JsValue) -> JsValue {
        self.dup(e)
    }

    fn free_equals(self, e: JsValue) {
        self.free(e)
    }

    fn call(self, f: &JsValue, prev: JsValue) -> Option<JsValue> {
        let cx = self.cx;
        // Capture the calling computation's identity before `JS_Call` so an
        // exception still routes to its live error boundary even if a
        // re-entrant rerun downgraded the current owner to `DISPOSED`.
        let owner = owner_handle(cx);
        let mut args = [prev];
        // SAFETY: short borrows of the graph around the call.
        unsafe { self.graph() }.data.running += 1;
        // SAFETY: `f` and `args` are live values; the call may re-enter the
        // graph, which holds no reference here.
        let r = unsafe { qjs::JS_Call(cx, *f, UNDEFINED, 1, args.as_mut_ptr()) };
        unsafe { self.graph() }.data.running -= 1;
        self.free(args[0]);
        // SAFETY: inline tag check.
        if unsafe { qjs::JS_IsException(r) } {
            fail_running(cx, owner);
            None
        } else {
            Some(r)
        }
    }

    #[inline]
    fn same(self, a: &JsValue, b: &JsValue) -> bool {
        // SAFETY: live values; strict equality runs no JS.
        unsafe { qjs::JS_IsStrictEqual(self.cx, *a, *b) }
    }

    #[inline]
    fn truthy(self, v: &JsValue) -> bool {
        // SAFETY: a live value; truthiness runs no JS.
        unsafe { qjs::JS_ToBool(self.cx, *v) == 1 }
    }

    fn custom_changed(self, e: &JsValue, prev: JsValue, next: &JsValue) -> bool {
        let mut args = [prev, self.dup(next)];
        let r = call(self.cx, *e, &mut args);
        self.free(args[0]);
        self.free(args[1]);
        match r {
            Ok(same) => {
                let changed = !self.truthy(&same);
                self.free(same);
                changed
            }
            // A comparison that throws counts as a change.
            Err(()) => true,
        }
    }

    fn run_cleanup(self, f: JsValue) {
        if let Ok(r) = call(self.cx, f, &mut []) {
            self.free(r);
        }
        self.free(f);
    }

    fn free_cleanup(self, f: JsValue) {
        self.free(f);
    }

    fn runaway(self) {
        let message = c"potential infinite loop: an effect keeps changing what it reads";
        // SAFETY: a new error object; a short borrow of the graph.
        unsafe {
            let error = qjs::JS_NewError(self.cx);
            let bytes = message.to_bytes();
            let text = qjs::JS_NewStringLen(self.cx, bytes.as_ptr().cast(), bytes.len() as _);
            qjs::JS_SetPropertyStr(self.cx, error, c"message".as_ptr(), text);
            let g = self.graph();
            if g.data.error.is_none() {
                g.data.error = Some(error);
            } else {
                qjs::JS_FreeValue(self.cx, error);
            }
        }
    }

    #[cfg(debug_assertions)]
    fn write_site(self) -> Option<String> {
        // SAFETY: a new error object, read and freed here.
        let stack = unsafe {
            let error = qjs::JS_NewError(self.cx);
            let stack = qjs::JS_GetPropertyStr(self.cx, error, c"stack".as_ptr());
            qjs::JS_FreeValue(self.cx, error);
            let text = crate::web::js::opt_string(self.cx, stack).ok().flatten();
            qjs::JS_FreeValue(self.cx, stack);
            text
        }?;
        let site = first_frame(&stack)?;
        // SAFETY: a short borrow of the graph; the mapper runs no JS.
        let mapper = unsafe { self.graph() }.data.source_mapper.clone();
        Some(match mapper {
            Some(map) => map(&site),
            None => site,
        })
    }
}

#[cfg(debug_assertions)]
/// The first frame of a JS `stack` (`at f (App.tsx:3:5)` → `f (App.tsx:3:5)`).
fn first_frame(stack: &str) -> Option<String> {
    stack
        .lines()
        .map(str::trim)
        .find(|line| {
            !line.is_empty()
                && !line.contains("<native>")
                && !line.ends_with("(native)")
                && !line.contains("(<nsh:")
        })
        .map(|line| line.strip_prefix("at ").unwrap_or(line).to_owned())
}

/// The class ids of the graph's JS objects.
#[derive(Clone, Copy)]
struct Classes {
    signal: qjs::JSClassID,
    setter: qjs::JSClassID,
    memo: qjs::JSClassID,
    resource: qjs::JSClassID,
}

/// The graph of `cx`.
///
/// # Safety
///
/// `cx` has a state ([`crate::state::install`]), and the caller holds no
/// other reference to the graph.
#[inline]
pub(crate) unsafe fn graph<'a>(cx: *mut JsContext) -> &'a mut Graph {
    // SAFETY: as the caller promises.
    unsafe { r::Host::graph(Js::new(cx)) }
}

/// The graph of runtime `rt` (finalizers, GC marks), unless it is being
/// torn down.
fn graph_of_runtime<'a>(rt: *mut qjs::JSRuntime) -> Option<&'a mut Graph> {
    // SAFETY: a registered state is live; finalizers and marks run during
    // GC, when natives hold no reference to the graph.
    crate::state::of_runtime(rt).map(|p| unsafe { &mut (*p).graph })
}

/// Packs a node id and its generation into an opaque pointer (never null:
/// generations start at 1).
#[cfg(target_pointer_width = "64")]
fn pack(id: u32, generation: u32) -> *mut c_void {
    (((generation as u64) << 32) | id as u64) as usize as *mut c_void
}

#[cfg(target_pointer_width = "64")]
fn unpack(p: *mut c_void) -> (u32, u32) {
    let v = p as usize as u64;
    (v as u32, (v >> 32) as u32)
}

/// The bits of a generation an opaque pointer keeps.
#[cfg(target_pointer_width = "64")]
const GENERATION_MASK: u32 = u32::MAX;

/// 32-bit pointers (WebAssembly) hold 20 bits of id and the low 11 bits of
/// the generation, under a set top bit (never null). Stale handles are
/// still caught unless a node was reused a multiple of 2048 times.
#[cfg(target_pointer_width = "32")]
const GENERATION_MASK: u32 = 0x7ff;

#[cfg(target_pointer_width = "32")]
fn pack(id: u32, generation: u32) -> *mut c_void {
    debug_assert!(id < 1 << 20, "node ids fit in 20 bits");
    ((1 << 31) | ((generation & GENERATION_MASK) << 20) | (id & 0xf_ffff)) as usize as *mut c_void
}

#[cfg(target_pointer_width = "32")]
fn unpack(p: *mut c_void) -> (u32, u32) {
    let v = p as usize as u32;
    (v & 0xf_ffff, (v >> 20) & GENERATION_MASK)
}

/// An exception of a JS call: kept as the round's error (the first wins).
fn take_exception(cx: *mut JsContext) {
    // SAFETY: an exception is pending.
    let exception = unsafe { qjs::JS_GetException(cx) };
    keep_error(cx, exception);
}

/// Keeps `exception` (owned) as the round's error, unless one is kept. An
/// interrupt replaces an app's error: it ends the round.
fn keep_error(cx: *mut JsContext, exception: JsValue) {
    // SAFETY: no other reference to the graph is live here.
    let g = unsafe { graph(cx) };
    let dropped = match g.data.error {
        Some(kept) if is_interrupt(kept) || !is_interrupt(exception) => Some(exception),
        _ => g.data.error.replace(exception),
    };
    if let Some(dropped) = dropped {
        // SAFETY: ours.
        unsafe { qjs::JS_FreeValue(cx, dropped) };
    }
}

/// Whether `exception` (borrowed) is the runtime stopping the script (over
/// its budget, or its engine closing). `catch` never sees one, so an error
/// boundary does not either: its fallback would run in the call being
/// stopped, and show an app that closes as one that crashed.
fn is_interrupt(exception: JsValue) -> bool {
    // SAFETY: a flag check of a live value.
    unsafe { qjs::JS_IsUncatchableError(exception) }
}

/// Error boundary `boundary` (its signal, owned) caught `exception`
/// (owned): it shows it once no computation runs. The first a boundary
/// catches wins: the fallback replaces what failed after.
fn catch(cx: *mut JsContext, boundary: JsValue, exception: JsValue) {
    // SAFETY: a short borrow; strict equality runs no JS.
    let g = unsafe { graph(cx) };
    let known = g
        .data
        .caught
        .iter()
        .any(|&(b, _)| unsafe { qjs::JS_IsStrictEqual(cx, b, boundary) });
    if known {
        // SAFETY: ours.
        unsafe {
            qjs::JS_FreeValue(cx, boundary);
            qjs::JS_FreeValue(cx, exception);
        }
    } else {
        g.data.caught.push((boundary, exception));
    }
}

/// The error boundary (its signal, owned) of what owner `owner` (from
/// [`owner_handle`]) runs, if it is still live and under one.
pub(crate) fn boundary_of(cx: *mut JsContext, (owner, generation): (u32, u32)) -> Option<JsValue> {
    // SAFETY: short borrows.
    let g = unsafe { graph(cx) };
    if !g.is_live_owner(owner) || !g.live(owner, generation, u32::MAX) {
        return None;
    }
    let key = g.data.boundary_key;
    find(cx, g.context_of(owner), key)
}

/// The current owner and its generation, for [`boundary_of`] later
/// (`NONE` without one).
pub(crate) fn owner_handle(cx: *mut JsContext) -> (u32, u32) {
    // SAFETY: a short borrow.
    let g = unsafe { graph(cx) };
    let owner = g.owner();
    if g.is_live_owner(owner) {
        (owner, g.generation(owner))
    } else {
        (r::NONE, 0)
    }
}

/// No owner ([`live_owner`] of a gone one).
pub(crate) const NONE_OWNER: u32 = r::NONE;

/// Owner `owner` (from [`owner_handle`]) if it is still live, else
/// [`NONE_OWNER`].
pub(crate) fn live_owner(cx: *mut JsContext, (owner, generation): (u32, u32)) -> u32 {
    // SAFETY: a short borrow.
    let g = unsafe { graph(cx) };
    if g.is_live_owner(owner) && g.live(owner, generation, u32::MAX) {
        owner
    } else {
        r::NONE
    }
}

/// Hands the pending exception to the error boundary of owner `owner`
/// (from [`owner_handle`]): whether one caught it (else it stays pending).
/// A listener's failure goes there, as one of a computation does; an
/// interrupt ([`is_interrupt`]) stays pending.
pub(crate) fn catch_pending(cx: *mut JsContext, owner: (u32, u32)) -> bool {
    let Some(boundary) = boundary_of(cx, owner) else {
        return false;
    };
    // SAFETY: an exception is pending.
    let exception = unsafe { qjs::JS_GetException(cx) };
    if is_interrupt(exception) {
        // SAFETY: the boundary is ours; the throw takes the exception back.
        unsafe {
            qjs::JS_FreeValue(cx, boundary);
            qjs::JS_Throw(cx, exception);
        }
        return false;
    }
    catch(cx, boundary, exception);
    let r = finish(cx, UNDEFINED);
    // SAFETY: inline tag check; what the delivery threw stays pending.
    !unsafe { qjs::JS_IsException(r) }
}

/// Hands the pending exception of the computation `owner` (from
/// [`owner_handle`]) runs to the error boundary above it, or keeps it as the
/// round's error, as a computation that fails does, for one that goes on.
/// An interrupt ([`is_interrupt`]) is always the round's.
pub(crate) fn fail_running(cx: *mut JsContext, owner: (u32, u32)) {
    // SAFETY: an exception is pending.
    let exception = unsafe { qjs::JS_GetException(cx) };
    if is_interrupt(exception) {
        keep_error(cx, exception);
        return;
    }
    match boundary_of(cx, owner) {
        Some(boundary) => catch(cx, boundary, exception),
        None => keep_error(cx, exception),
    }
}

/// The context key of error boundaries (borrowed).
pub(crate) fn boundary_key(cx: *mut JsContext) -> JsValue {
    unsafe { graph(cx) }.data.boundary_key
}

/// The context key of `Loading` boundaries (borrowed).
pub(crate) fn loading_key(cx: *mut JsContext) -> JsValue {
    unsafe { graph(cx) }.data.loading_key
}

/// Shows what error boundaries caught: each boundary's signal is set to
/// `[error]`, which runs it again (its fallback may fail in turn, for the
/// boundary above).
fn deliver_caught(cx: *mut JsContext) {
    loop {
        // SAFETY: a short borrow.
        let caught = std::mem::take(&mut unsafe { graph(cx) }.data.caught);
        if caught.is_empty() {
            return;
        }
        for (boundary, error) in caught {
            let mut items = [error];
            // SAFETY: the array takes the error.
            let wrapped = unsafe { qjs::JS_NewArrayFrom(cx, 1, items.as_mut_ptr()) };
            set_signal(cx, boundary, wrapped);
            // SAFETY: ours.
            unsafe { qjs::JS_FreeValue(cx, boundary) };
        }
    }
}

/// Calls `f` with `args`, keeping an exception as the round's error.
/// `Err` when it threw.
fn call(cx: *mut JsContext, f: JsValue, args: &mut [JsValue]) -> Result<JsValue, ()> {
    // SAFETY: `f` and `args` are live values; the call may re-enter the
    // graph, which holds no reference here.
    let r = unsafe { qjs::JS_Call(cx, f, UNDEFINED, args.len() as c_int, args.as_mut_ptr()) };
    // SAFETY: inline tag check.
    if unsafe { qjs::JS_IsException(r) } {
        take_exception(cx);
        Err(())
    } else {
        Ok(r)
    }
}

// --- The JS objects -------------------------------------------------------

/// The node a signal / setter / memo object names, if it is still live.
unsafe fn node_of(cx: *mut JsContext, obj: JsValue, class: qjs::JSClassID) -> Option<u32> {
    // SAFETY: an object of `class` holds a packed handle.
    let p = unsafe { qjs::JS_GetOpaque(obj, class) };
    if p.is_null() {
        return None;
    }
    let (id, generation) = unpack(p);
    unsafe { graph(cx) }
        .live(id, generation, GENERATION_MASK)
        .then_some(id)
}

unsafe extern "C" fn signal_call(
    cx: *mut JsContext,
    func: JsValue,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _flags: c_int,
) -> JsValue {
    let classes = unsafe { graph(cx) }.data.classes;
    let id =
        unsafe { node_of(cx, func, classes.signal).or_else(|| node_of(cx, func, classes.memo)) };
    match id {
        Some(id) => {
            let value = r::read(Js::new(cx), id);
            finish(cx, value)
        }
        None => UNDEFINED,
    }
}

unsafe extern "C" fn setter_call(
    cx: *mut JsContext,
    func: JsValue,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _flags: c_int,
) -> JsValue {
    let class = unsafe { graph(cx) }.data.classes.setter;
    let Some(id) = (unsafe { node_of(cx, func, class) }) else {
        return UNDEFINED;
    };
    let mut value = if argc > 0 {
        unsafe { qjs::JS_DupValue(cx, *argv) }
    } else {
        UNDEFINED
    };
    // An updater gets the previous value.
    if unsafe { qjs::JS_IsFunction(cx, value) } {
        let generation = unsafe { graph(cx) }.generation(id);
        let prev = unsafe { qjs::JS_DupValue(cx, *graph(cx).value(id)) };
        let mut args = [prev];
        let r = unsafe { qjs::JS_Call(cx, value, UNDEFINED, 1, args.as_mut_ptr()) };
        unsafe {
            qjs::JS_FreeValue(cx, args[0]);
            qjs::JS_FreeValue(cx, value);
        }
        if unsafe { qjs::JS_IsException(r) } {
            return r;
        }
        // The updater may have dropped the signal; another node may have its
        // slot by now.
        if !unsafe { graph(cx) }.live(id, generation, u32::MAX) {
            return finish(cx, r);
        }
        value = r;
    }
    let returned = unsafe { qjs::JS_DupValue(cx, value) };
    r::write(Js::new(cx), id, value);
    finish(cx, returned)
}

/// Returns `value`, or throws the error a round kept.
fn finish(cx: *mut JsContext, value: JsValue) -> JsValue {
    // SAFETY: short borrow.
    let g = unsafe { graph(cx) };
    if g.in_round() {
        // Still in a round: its end throws.
        return value;
    }
    g.reset_runs();
    if g.data.running == 0 && !g.data.caught.is_empty() {
        deliver_caught(cx);
    }
    // SAFETY: short borrow.
    let g = unsafe { graph(cx) };
    match g.data.error.take() {
        Some(error) => unsafe {
            qjs::JS_FreeValue(cx, value);
            qjs::JS_Throw(cx, error)
        },
        None => value,
    }
}

unsafe extern "C" fn finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    let Some(g) = graph_of_runtime(rt) else {
        return;
    };
    let class = unsafe { qjs::JS_GetClassID(obj) };
    if class == g.data.classes.setter {
        return;
    }
    let p = unsafe { qjs::JS_GetOpaque(obj, class) };
    if p.is_null() {
        return;
    }
    let (id, generation) = unpack(p);
    if !g.live(id, generation, GENERATION_MASK) {
        return;
    }
    let cx = g.data.cx;
    // Freed now, as QuickJS's cycle collection expects of finalizers.
    if let Some(held) = g.drop_handle(id) {
        held.free(Js::new(cx));
    }
}

unsafe extern "C" fn gc_mark(rt: *mut qjs::JSRuntime, obj: JsValue, mark: qjs::JS_MarkFunc) {
    let Some(g) = graph_of_runtime(rt) else {
        return;
    };
    let class = unsafe { qjs::JS_GetClassID(obj) };
    let p = unsafe { qjs::JS_GetOpaque(obj, class) };
    if p.is_null() {
        return;
    }
    let (id, generation) = unpack(p);
    // Only what the object owns: the value of a live memo is its node's,
    // which its owner keeps after the object goes. Marked as the object's,
    // a cycle through the object would free it under the graph.
    if g.live(id, generation, GENERATION_MASK) && g.held_by_handle(id) {
        unsafe { qjs::JS_MarkValue(rt, *g.value(id), mark) };
        for f in [g.custom_equals(id), g.func(id)].into_iter().flatten() {
            unsafe { qjs::JS_MarkValue(rt, *f, mark) };
        }
    }
}

/// A new object of `class` naming node `id`.
fn object(cx: *mut JsContext, class: qjs::JSClassID, id: u32) -> JsValue {
    // SAFETY: a registered class; the opaque is a packed handle.
    unsafe {
        let generation = graph(cx).generation(id);
        let obj = qjs::JS_NewObjectClass(cx, class);
        if qjs::JS_IsException(obj) {
            // Out of memory: no handle will ever finalize, so what the
            // handle would own goes now (as `finalize` does).
            if let Some(held) = graph(cx).drop_handle(id) {
                held.free(Js::new(cx));
            }
            return obj;
        }
        qjs::JS_SetOpaque(obj, pack(id, generation));
        obj
    }
}

// --- Natives --------------------------------------------------------------

pub(crate) fn arg(argc: c_int, argv: *mut JsValue, i: usize) -> JsValue {
    if (i as c_int) < argc {
        // SAFETY: QuickJS passes `argc` values.
        unsafe { *argv.add(i) }
    } else {
        UNDEFINED
    }
}

/// `equals` of an options object.
fn equals_option(cx: *mut JsContext, options: JsValue) -> Equals<JsValue> {
    // SAFETY: reading a property of a live value.
    unsafe {
        if !qjs::JS_IsObject(options) {
            return Equals::Default;
        }
        let e = qjs::JS_GetPropertyStr(cx, options, c"equals".as_ptr());
        if qjs::JS_IsFunction(cx, e) {
            Equals::Custom(e)
        } else {
            let never = qjs::JS_IsBool(e) && !qjs::JS_VALUE_GET_BOOL(e);
            qjs::JS_FreeValue(cx, e);
            if never {
                Equals::Never
            } else {
                Equals::Default
            }
        }
    }
}

pub(crate) type Native =
    unsafe extern "C" fn(*mut JsContext, JsValue, c_int, *mut JsValue) -> JsValue;

/// A new signal node holding `value` (borrowed), with `options`' equality.
fn new_signal_node(cx: *mut JsContext, value: JsValue, options: JsValue) -> u32 {
    let value = unsafe { qjs::JS_DupValue(cx, value) };
    let equals = equals_option(cx, options);
    unsafe { graph(cx) }.signal(value, equals)
}

/// `createSignal(value, options)`: `[read, write]`.
#[cfg(test)]
unsafe extern "C" fn create_signal(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let id = new_signal_node(cx, arg(argc, argv, 0), arg(argc, argv, 1));
    let classes = unsafe { graph(cx) }.data.classes;
    let mut pair = [
        object(cx, classes.signal, id),
        object(cx, classes.setter, id),
    ];
    unsafe { qjs::JS_NewArrayFrom(cx, 2, pair.as_mut_ptr()) }
}

/// `createMemo(fn, value, options)`.
unsafe extern "C" fn create_memo(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let (func, value) = unsafe {
        (
            qjs::JS_DupValue(cx, arg(argc, argv, 0)),
            qjs::JS_DupValue(cx, arg(argc, argv, 1)),
        )
    };
    let equals = equals_option(cx, arg(argc, argv, 2));
    let id = r::memo(Js::new(cx), func, value, equals, true);
    let class = unsafe { graph(cx) }.data.classes.memo;
    let obj = object(cx, class, id);
    park_on_rerun(cx, obj, None);
    finish(cx, obj)
}

fn create_effect(cx: *mut JsContext, argc: c_int, argv: *mut JsValue, kind: Kind) -> JsValue {
    let (func, value) = unsafe {
        (
            qjs::JS_DupValue(cx, arg(argc, argv, 0)),
            qjs::JS_DupValue(cx, arg(argc, argv, 1)),
        )
    };
    r::effect(Js::new(cx), kind, func, value);
    finish(cx, UNDEFINED)
}

/// `createRenderEffect(fn, value)`.
#[cfg(test)]
unsafe extern "C" fn create_render_effect(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    create_effect(cx, argc, argv, Kind::Effect)
}

/// `createEffect(fn, value)`.
unsafe extern "C" fn create_user_effect(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    create_effect(cx, argc, argv, Kind::UserEffect)
}

/// The owner a handle names (`getOwner()`'s value), `UNOWNED` for others.
#[cfg(test)]
fn owner_of(cx: *mut JsContext, handle: JsValue) -> Option<u32> {
    // SAFETY: inline tag checks.
    unsafe {
        if qjs::JS_IsUndefined(handle) {
            return None;
        }
        let mut v = 0f64;
        if !qjs::JS_IsNumber(handle) || qjs::JS_ToFloat64(cx, &mut v, handle) != 0 {
            return Some(UNOWNED);
        }
        let bits = v as u64;
        let (id, generation) = (bits as u32, (bits >> 32) as u32);
        let g = graph(cx);
        Some(if g.live(id, generation, u32::MAX) && !g.disposed(id) {
            id
        } else {
            UNOWNED
        })
    }
}

#[cfg(test)]
unsafe extern "C" fn dispose_root(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    let handle = unsafe { *data };
    if let Some(id) = owner_of(cx, handle).filter(|&id| id != UNOWNED) {
        // Untracked: disposing reads nothing.
        r::dispose_owner(Js::new(cx), id);
    }
    finish(cx, UNDEFINED)
}

/// `createRoot(fn, owner)`: `fn(dispose)` (a root without the parameter
/// is never disposed and owns nothing).
#[cfg(test)]
unsafe extern "C" fn create_root(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let func = arg(argc, argv, 0);
    let detached = owner_of(cx, arg(argc, argv, 1));
    let mut length = 0i32;
    unsafe {
        let l = qjs::JS_GetPropertyStr(cx, func, c"length".as_ptr());
        qjs::JS_ToInt32(cx, &mut length, l);
        qjs::JS_FreeValue(cx, l);
    }
    let (root, args) = if length == 0 {
        (UNOWNED, Vec::new())
    } else {
        let g = unsafe { graph(cx) };
        let previous = detached.map(|owner| g.set_owner(owner));
        let id = g.root();
        if let Some(previous) = previous {
            g.set_owner(previous);
        }
        let mut data = [handle_value(cx, id)];
        let dispose =
            unsafe { qjs::JS_NewCFunctionData(cx, Some(dispose_root), 0, 0, 1, data.as_mut_ptr()) };
        (id, vec![dispose])
    };
    let mut args = args;
    let func = unsafe { qjs::JS_DupValue(cx, func) };
    let result = r::with_owner(Js::new(cx), root, || call(cx, func, &mut args));
    unsafe {
        qjs::JS_FreeValue(cx, func);
        for a in args {
            qjs::JS_FreeValue(cx, a);
        }
    }
    finish(cx, result.unwrap_or(UNDEFINED))
}

/// An owner handle: a number packing the node and its generation.
#[cfg(test)]
fn handle_value(cx: *mut JsContext, id: u32) -> JsValue {
    let generation = unsafe { graph(cx) }.generation(id);
    qjs::JS_NewFloat64((((generation as u64) << 32) | id as u64) as f64)
}

/// `untrack(fn)`.
pub(crate) unsafe extern "C" fn untrack(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    r::untracked(Js::new(cx), || unsafe {
        qjs::JS_Call(cx, arg(argc, argv, 0), UNDEFINED, 0, ptr::null_mut())
    })
}

/// `batch(fn)`.
pub(crate) unsafe extern "C" fn batch(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let func = unsafe { qjs::JS_DupValue(cx, arg(argc, argv, 0)) };
    let r = r::batch(Js::new(cx), || call(cx, func, &mut []));
    unsafe { qjs::JS_FreeValue(cx, func) };
    finish(cx, r.unwrap_or(UNDEFINED))
}

/// `onCleanup(fn)`: runs before the owner runs again or is disposed.
pub(crate) unsafe extern "C" fn on_cleanup(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let f = arg(argc, argv, 0);
    let owned = unsafe { qjs::JS_DupValue(cx, f) };
    if let Err(owned) = unsafe { graph(cx) }.on_cleanup(owned) {
        unsafe { qjs::JS_FreeValue(cx, owned) };
    }
    unsafe { qjs::JS_DupValue(cx, f) }
}

/// `getOwner()`: a handle, or `undefined`.
#[cfg(test)]
unsafe extern "C" fn get_owner(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    let g = unsafe { graph(cx) };
    if g.has_owner() {
        handle_value(cx, g.owner())
    } else {
        UNDEFINED
    }
}

/// `runWithOwner(owner, fn)`.
#[cfg(test)]
unsafe extern "C" fn run_with_owner(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let owner = owner_of(cx, arg(argc, argv, 0)).unwrap_or(UNOWNED);
    let func = unsafe { qjs::JS_DupValue(cx, arg(argc, argv, 1)) };
    let r = r::with_owner(Js::new(cx), owner, || call(cx, func, &mut []));
    unsafe { qjs::JS_FreeValue(cx, func) };
    finish(cx, r.unwrap_or(UNDEFINED))
}

/// `setContext(key, value)`: the current owner and what is made under it
/// from now on see `value` for `key`.
unsafe extern "C" fn set_context(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let frame = unsafe {
        JsFrame {
            key: qjs::JS_DupValue(cx, arg(argc, argv, 0)),
            value: qjs::JS_DupValue(cx, arg(argc, argv, 1)),
            cx,
        }
    };
    // The frame replaced (or the new one, without an owner) is dropped
    // once the graph is no longer borrowed.
    let replaced = unsafe { graph(cx) }.provide(frame);
    drop(replaced);
    UNDEFINED
}

/// The value of `key` in the current owner's context (owned), if set.
pub(crate) fn lookup(cx: *mut JsContext, key: JsValue) -> Option<JsValue> {
    find(cx, unsafe { graph(cx) }.context(), key)
}

/// The value of `key` in `frame` or a frame it shadows (owned), if set.
fn find(
    cx: *mut JsContext,
    mut frame: Option<std::rc::Rc<r::Frame<Js>>>,
    key: JsValue,
) -> Option<JsValue> {
    while let Some(f) = frame {
        if unsafe { qjs::JS_IsStrictEqual(cx, f.data.key, key) } {
            return Some(unsafe { qjs::JS_DupValue(cx, f.data.value) });
        }
        frame = f.parent.clone();
    }
    None
}

/// `useContext(key)`: the nearest value set for `key`, or `undefined`.
#[cfg(test)]
unsafe extern "C" fn use_context(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    lookup(cx, arg(argc, argv, 0)).unwrap_or(UNDEFINED)
}

/// A graph for context `raw`, with its classes registered.
pub(crate) fn new_graph(raw: *mut JsContext) -> rquickjs::Result<Graph> {
    // SAFETY: registering classes on the context's runtime.
    unsafe {
        let rt = qjs::JS_GetRuntime(raw);
        let function_proto = qjs::JS_GetFunctionProto(raw);
        let class = |name: &'static CStr, call: qjs::JSClassCall, mark: bool, proto: JsValue| {
            let mut id: qjs::JSClassID = 0;
            qjs::JS_NewClassID(rt, &mut id);
            let def = qjs::JSClassDef {
                class_name: name.as_ptr(),
                finalizer: Some(finalize),
                gc_mark: if mark { Some(gc_mark) } else { None },
                call,
                exotic: ptr::null_mut(),
            };
            if qjs::JS_NewClass(rt, id, &def) < 0 {
                qjs::JS_FreeValue(raw, proto);
                return Err(rquickjs::Error::Allocation);
            }
            // Calls of their objects are function calls (`typeof` is
            // "function"); `proto` is taken.
            qjs::JS_SetClassProto(raw, id, proto);
            Ok(id)
        };
        // A signal's methods: `count.set(1)`, `count.update(n => n + 1)`.
        // Getters, so that each signal has its own, bound to it: passed on
        // their own (`onChange={count.set}`) they still write `count`.
        let signal_proto = qjs::JS_NewObjectProto(raw, function_proto);
        if qjs::JS_IsException(signal_proto) {
            qjs::JS_FreeValue(raw, function_proto);
            return Err(rquickjs::Error::Exception);
        }
        for (name, getter) in [
            (c"set", signal_set_getter as Native),
            (c"update", signal_update_getter as Native),
        ] {
            let get = new_function(raw, name, getter, 0);
            if qjs::JS_IsException(get) {
                qjs::JS_FreeValue(raw, signal_proto);
                qjs::JS_FreeValue(raw, function_proto);
                return Err(rquickjs::Error::Exception);
            }
            let atom = qjs::JS_NewAtom(raw, name.as_ptr());
            if atom == qjs::JS_ATOM_NULL {
                qjs::JS_FreeValue(raw, get);
                qjs::JS_FreeValue(raw, signal_proto);
                qjs::JS_FreeValue(raw, function_proto);
                return Err(rquickjs::Error::Exception);
            }
            let r = qjs::JS_DefinePropertyGetSet(
                raw,
                signal_proto,
                atom,
                get,
                UNDEFINED,
                qjs::JS_PROP_CONFIGURABLE as c_int,
            );
            qjs::JS_FreeAtom(raw, atom);
            if r < 0 {
                qjs::JS_FreeValue(raw, signal_proto);
                qjs::JS_FreeValue(raw, function_proto);
                return Err(rquickjs::Error::Exception);
            }
        }
        let classes = (|| -> rquickjs::Result<Classes> {
            Ok(Classes {
                signal: class(c"Signal", Some(signal_call), true, signal_proto)?,
                setter: class(
                    c"SignalSetter",
                    Some(setter_call),
                    false,
                    qjs::JS_DupValue(raw, function_proto),
                )?,
                memo: class(
                    c"Memo",
                    Some(signal_call),
                    true,
                    qjs::JS_DupValue(raw, function_proto),
                )?,
                resource: crate::resource::register(raw)?,
            })
        })();
        qjs::JS_FreeValue(raw, function_proto);
        let classes = classes?;
        let boundary_key = qjs::JS_NewObject(raw);
        if qjs::JS_IsException(boundary_key) {
            return Err(rquickjs::Error::Exception);
        }
        let loading_key = qjs::JS_NewObject(raw);
        if qjs::JS_IsException(loading_key) {
            qjs::JS_FreeValue(raw, boundary_key);
            return Err(rquickjs::Error::Exception);
        }
        Ok(Graph::new(JsData {
            cx: raw,
            classes,
            error: None,
            boundary_key,
            loading_key,
            caught: Vec::new(),
            running: 0,
            listener_call: None,
            listener_batches: Vec::new(),
            #[cfg(debug_assertions)]
            source_mapper: None,
        }))
    }
}

/// Frees every JS value the graph holds (the state is unregistered:
/// finalizers that run meanwhile leave the graph alone).
pub(crate) fn free_all(graph: &mut Graph, raw: *mut JsContext) {
    // The context's state is already null. Teardown only releases values
    // through the context and never calls Host::graph.
    graph.free_all(Js::new(raw));
    if let Some(e) = graph.data.error.take() {
        // SAFETY: the graph's own value; no JS runs from here on.
        unsafe { qjs::JS_FreeValue(raw, e) };
    }
    if let Some((call, end)) = graph.data.listener_call.take() {
        // SAFETY: the graph's own values.
        unsafe {
            qjs::JS_FreeValue(raw, call);
            qjs::JS_FreeValue(raw, end);
        }
    }
    for (boundary, error) in std::mem::take(&mut graph.data.caught) {
        // SAFETY: the graph's own values.
        unsafe {
            qjs::JS_FreeValue(raw, boundary);
            qjs::JS_FreeValue(raw, error);
        }
    }
    for key in [
        std::mem::replace(&mut graph.data.boundary_key, UNDEFINED),
        std::mem::replace(&mut graph.data.loading_key, UNDEFINED),
    ] {
        // SAFETY: the graph's own value.
        unsafe { qjs::JS_FreeValue(raw, key) };
    }
}

/// A native function named `name`.
pub(crate) fn new_function(cx: *mut JsContext, name: &CStr, f: Native, length: c_int) -> JsValue {
    // SAFETY: a plain C function.
    unsafe {
        qjs::JS_NewCFunction2(
            cx,
            Some(f),
            name.as_ptr(),
            length,
            qjs::JSCFunctionEnum_JS_CFUNC_generic,
            0,
        )
    }
}

/// The graph's primitives as `globalThis.__nsh_reactive`, for tests that
/// drive owners and roots directly.
#[cfg(test)]
pub(crate) fn install_globals(cx: &Ctx<'_>) {
    let raw = cx.as_raw().as_ptr();
    // SAFETY: natives on the global object.
    unsafe {
        let obj = qjs::JS_NewObject(raw);
        let natives: [(&CStr, Native, c_int); 13] = [
            (c"createSignal", create_signal, 2),
            (c"createMemo", create_memo, 3),
            (c"createRenderEffect", create_render_effect, 2),
            (c"createEffect", create_user_effect, 2),
            (c"createRoot", create_root, 2),
            (c"untrack", untrack, 1),
            (c"batch", batch, 1),
            (c"onCleanup", on_cleanup, 1),
            (c"getOwner", get_owner, 0),
            (c"runWithOwner", run_with_owner, 2),
            (c"setContext", set_context, 2),
            (c"useContext", use_context, 1),
            (c"isAccessor", is_accessor, 1),
        ];
        for (name, f, length) in natives {
            let func = new_function(raw, name, f, length);
            qjs::JS_SetPropertyStr(raw, obj, name.as_ptr(), func);
        }
        let global = qjs::JS_GetGlobalObject(raw);
        qjs::JS_SetPropertyStr(raw, global, c"__nsh_reactive".as_ptr(), obj);
        qjs::JS_FreeValue(raw, global);
    }
}

/// `isAccessor(value)`: whether `value` is a signal or memo object.
#[cfg(test)]
unsafe extern "C" fn is_accessor(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let v = arg(argc, argv, 0);
    let classes = unsafe { graph(cx) }.data.classes;
    let class = unsafe { qjs::JS_GetClassID(v) };
    let yes = class == classes.signal || class == classes.memo;
    if yes { qjs::JS_TRUE } else { qjs::JS_FALSE }
}

// --- `nsh`'s API ------------------------------------------------------------

/// `signal(value, options)`: a signal object, read by calling it.
pub(crate) unsafe extern "C" fn signal(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let id = new_signal_node(cx, arg(argc, argv, 0), arg(argc, argv, 1));
    let class = unsafe { graph(cx) }.data.classes.signal;
    object(cx, class, id)
}

/// A signal object holding `value` (taken) for a value Rust owns
/// (`JsHost::new_signal`), and its handle for [`write_live`], which does
/// not keep it.
pub(crate) fn rust_signal(cx: *mut JsContext, value: JsValue) -> (JsValue, (u32, u32)) {
    let g = unsafe { graph(cx) };
    let id = g.signal(value, Equals::Default);
    let class = g.data.classes.signal;
    let obj = object(cx, class, id);
    // As the object's opaque has it.
    let handle = unpack(unsafe { qjs::JS_GetOpaque(obj, class) });
    (obj, handle)
}

/// Writes `value` (borrowed) to the signal `handle` names, if JS still has
/// it: whether it did; `Err` when an effect it ran threw.
pub(crate) fn write_live(
    cx: *mut JsContext,
    (id, generation): (u32, u32),
    value: JsValue,
) -> Result<bool, ()> {
    if !unsafe { graph(cx) }.live(id, generation, GENERATION_MASK) {
        return Ok(false);
    }
    let value = unsafe { qjs::JS_DupValue(cx, value) };
    r::write(Js::new(cx), id, value);
    let r = finish(cx, UNDEFINED);
    if unsafe { qjs::JS_IsException(r) } {
        Err(())
    } else {
        Ok(true)
    }
}

/// Whether `v` (borrowed) is a signal object (`signal()`), and whether
/// it is a memo's (`memo()`, read-only).
pub(crate) fn signal_kind(cx: *mut JsContext, v: JsValue) -> (bool, bool) {
    let classes = unsafe { graph(cx) }.data.classes;
    // SAFETY: reads the class of a live value.
    let class = unsafe { qjs::JS_GetClassID(v) };
    (class == classes.signal, class == classes.memo)
}

/// `signal.set` and `signal.update`: methods of a signal of their own,
/// bound to it (cached on the signal on first use). They hold the node's
/// handle, not the signal, so they keep nothing alive and write nothing
/// once the signal is gone. Read off anything but a signal (the
/// prototype), they are the unbound methods, which throw.
fn bound_method(cx: *mut JsContext, this: JsValue, name: &CStr, update: bool) -> JsValue {
    let class = unsafe { graph(cx) }.data.classes.signal;
    let Some(id) = (unsafe { node_of(cx, this, class) }) else {
        let f: Native = if update { signal_update } else { signal_set };
        return new_function(cx, name, f, 1);
    };
    let generation = unsafe { graph(cx) }.generation(id);
    // SAFETY: plain values as the function's data; `this` is a live signal.
    unsafe {
        let mut data = [
            qjs::JS_NewFloat64(id.into()),
            qjs::JS_NewFloat64(generation.into()),
        ];
        let func = qjs::JS_NewCFunctionData(
            cx,
            Some(bound_call),
            1,
            update as c_int,
            2,
            data.as_mut_ptr(),
        );
        qjs::JS_DefinePropertyValueStr(
            cx,
            func,
            c"name".as_ptr(),
            qjs::JS_NewStringLen(cx, name.as_ptr(), name.count_bytes() as _),
            qjs::JS_PROP_CONFIGURABLE as c_int,
        );
        qjs::JS_DefinePropertyValueStr(
            cx,
            this,
            name.as_ptr(),
            qjs::JS_DupValue(cx, func),
            qjs::JS_PROP_CONFIGURABLE as c_int,
        );
        func
    }
}

unsafe extern "C" fn signal_set_getter(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    bound_method(cx, this, c"set", false)
}

unsafe extern "C" fn signal_update_getter(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    bound_method(cx, this, c"update", true)
}

/// A bound `set` (`magic` 0) or `update` (1); `data` is the node's id and
/// generation.
unsafe extern "C" fn bound_call(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    let (mut id, mut generation) = (0.0, 0.0);
    // SAFETY: the two numbers `bound_method` gave.
    unsafe {
        qjs::JS_ToFloat64(cx, &mut id, *data);
        qjs::JS_ToFloat64(cx, &mut generation, *data.add(1));
    }
    let (id, generation) = (id as u32, generation as u32);
    if !unsafe { graph(cx) }.live(id, generation, u32::MAX) {
        return UNDEFINED;
    }
    if magic == 0 {
        write_value(cx, id, arg(argc, argv, 0))
    } else {
        update_value(cx, id, arg(argc, argv, 0))
    }
}

/// The signal `this` names, or a thrown `TypeError`.
fn this_signal(cx: *mut JsContext, this: JsValue) -> Result<u32, JsValue> {
    let class = unsafe { graph(cx) }.data.classes.signal;
    match unsafe { node_of(cx, this, class) } {
        Some(id) => Ok(id),
        // SAFETY: throwing on a live context.
        None => Err(unsafe { qjs::JS_ThrowTypeError(cx, c"not a live signal".as_ptr()) }),
    }
}

/// `signal.set(value)`, unbound.
unsafe extern "C" fn signal_set(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    match this_signal(cx, this) {
        Ok(id) => write_value(cx, id, arg(argc, argv, 0)),
        Err(e) => e,
    }
}

/// `signal.update(fn)`, unbound.
unsafe extern "C" fn signal_update(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    match this_signal(cx, this) {
        Ok(id) => update_value(cx, id, arg(argc, argv, 0)),
        Err(e) => e,
    }
}

/// Sets signal `id` to `value` (borrowed).
fn write_value(cx: *mut JsContext, id: u32, value: JsValue) -> JsValue {
    let value = unsafe { qjs::JS_DupValue(cx, value) };
    r::write(Js::new(cx), id, value);
    finish(cx, UNDEFINED)
}

/// Sets signal `id` to `f(current value)`.
fn update_value(cx: *mut JsContext, id: u32, f: JsValue) -> JsValue {
    let generation = unsafe { graph(cx) }.generation(id);
    let prev = unsafe { qjs::JS_DupValue(cx, *graph(cx).value(id)) };
    let mut args = [prev];
    // SAFETY: a live value; the graph is not borrowed across the call.
    let next = unsafe { qjs::JS_Call(cx, f, UNDEFINED, 1, args.as_mut_ptr()) };
    unsafe { qjs::JS_FreeValue(cx, args[0]) };
    if unsafe { qjs::JS_IsException(next) } {
        return next;
    }
    // As in `setter_call`: `f` may have dropped the signal.
    if unsafe { graph(cx) }.live(id, generation, u32::MAX) {
        r::write(Js::new(cx), id, next);
    } else {
        // SAFETY: the owned result, written nowhere.
        unsafe { qjs::JS_FreeValue(cx, next) };
    }
    finish(cx, UNDEFINED)
}

/// `computed(fn, options)`: a memo object, read by calling it. An `async`
/// `fn` makes a resource instead (`crate::resource::async_computed`): its
/// value loads, the latest run counting.
pub(crate) unsafe extern "C" fn computed(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    if crate::resource::is_async_function(cx, arg(argc, argv, 0)) {
        return crate::resource::async_computed(cx, arg(argc, argv, 0), arg(argc, argv, 1));
    }
    let mut args = [arg(argc, argv, 0), UNDEFINED, arg(argc, argv, 1)];
    // SAFETY: borrowed arguments, as `createMemo` takes them.
    unsafe { create_memo(cx, UNDEFINED, 3, args.as_mut_ptr()) }
}

/// `effect(fn)`: runs `fn` after rendering, and again when what it read
/// changes.
pub(crate) unsafe extern "C" fn effect(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let mut data = [arg(argc, argv, 0)];
    // SAFETY: the function keeps a dup of `fn`; the effect a dup of it.
    unsafe {
        let run = qjs::JS_NewCFunctionData(cx, Some(effect_run), 0, 0, 1, data.as_mut_ptr());
        let mut args = [run];
        let r = if at_top_level(cx) {
            // It would outlive the module's next hot run. A root of its own
            // goes when the module runs again.
            let (root, r) = with_root(cx, || {
                create_user_effect(cx, UNDEFINED, 1, args.as_mut_ptr())
            });
            undo_on_rerun(cx, root);
            r
        } else {
            create_user_effect(cx, UNDEFINED, 1, args.as_mut_ptr())
        };
        qjs::JS_FreeValue(cx, run);
        r
    }
}

/// Whether a module's top-level code runs now, in a development bundle:
/// what it makes has no owner to go with.
pub(crate) fn at_top_level(cx: *mut JsContext) -> bool {
    !has_owner(cx) && crate::hot::running(cx)
}

/// Memo object `memo` (borrowed) was just made: at a module's top level, it
/// is parked once the module ran again and nothing follows it
/// ([`crate::hot::park_on_rerun`]), and root `loads` disposed.
pub(crate) fn park_on_rerun(cx: *mut JsContext, memo: JsValue, loads: Option<Rc<Cell<u32>>>) {
    if !at_top_level(cx) {
        return;
    }
    // SAFETY: short borrows.
    let class = unsafe { graph(cx) }.data.classes.memo;
    if let Some(id) = unsafe { node_of(cx, memo, class) } {
        let generation = unsafe { graph(cx) }.generation(id);
        let memo = crate::hot::Memo {
            id,
            generation,
            loads,
        };
        crate::hot::park_on_rerun(cx, memo);
    }
}

/// Parks `memo` if nothing follows it ([`r::park`]); whether it did.
pub(crate) fn park(cx: *mut JsContext, memo: &crate::hot::Memo) -> bool {
    let parked = is_live(cx, memo) && r::park(Js::new(cx), memo.id);
    if parked && let Some(root) = &memo.loads {
        dispose_owner(cx, root.get());
    }
    parked
}

/// Whether `memo` still names its node.
pub(crate) fn is_live(cx: *mut JsContext, memo: &crate::hot::Memo) -> bool {
    // SAFETY: a short borrow.
    unsafe { graph(cx) }.live(memo.id, memo.generation, u32::MAX)
}

/// Disposes root `root` when the module running now runs again.
fn undo_on_rerun(cx: *mut JsContext, root: u32) {
    use crate::web::js;
    let dispose = js::closure(cx, Vec::new(), move |cx, _, _| {
        dispose_owner(cx, root);
        Ok(js::V::undefined())
    });
    match dispose {
        Ok(f) => crate::hot::undo_on_rerun(cx, f),
        Err(js::Throw) => {
            // SAFETY: drops the pending error: the effect just lives on.
            unsafe { qjs::JS_FreeValue(cx, qjs::JS_GetException(cx)) };
        }
    }
}

/// A run of an `effect(fn)`: a function `fn` returns is its cleanup, as
/// `cleanup(f)` in it would be (React's habit): it runs before the effect
/// runs again or goes away. Anything else returned (an async effect's
/// promise) is dropped.
unsafe extern "C" fn effect_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`effect`); the result is owned.
    unsafe {
        let r = qjs::JS_Call(cx, *data, UNDEFINED, 0, ptr::null_mut());
        if qjs::JS_IsException(r) {
            return r;
        }
        if qjs::JS_IsFunction(cx, r) {
            // The effect is the running owner.
            add_cleanup(cx, r);
        } else {
            qjs::JS_FreeValue(cx, r);
        }
    }
    UNDEFINED
}

// --- For the renderer -------------------------------------------------------

/// `linkedSignal(fn)`, made when `nsh` is imported: a signal whose value is
/// `fn()`, computed again when what `fn` reads changes, that can also be
/// set here; a value set holds until the source changes again (a new run
/// of `fn`, even one giving an equal value). Built on `signal` and
/// `computed`, so it reads and writes as they do (writes visible on return).
///
/// The script behind it is compiled on the first call, not at import:
/// most imports of `nsh` never call `linkedSignal`, and compiling it took
/// about 40 µs of every first frame.
pub(crate) fn linked_signal_export(cx: *mut JsContext) -> JsValue {
    // SAFETY: one data value (an object caching the compiled function).
    unsafe {
        let cache = qjs::JS_NewObject(cx);
        if qjs::JS_IsException(cache) {
            return cache;
        }
        let mut data = [cache];
        let f = qjs::JS_NewCFunctionData(cx, Some(linked_signal_call), 2, 0, 1, data.as_mut_ptr());
        qjs::JS_FreeValue(cx, cache);
        f
    }
}

unsafe extern "C" fn linked_signal_call(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: `data` holds the cache object; values made are freed.
    unsafe {
        let mut f = qjs::JS_GetPropertyStr(cx, *data, c"f".as_ptr());
        if qjs::JS_IsException(f) {
            return f;
        }
        if !qjs::JS_IsFunction(cx, f) {
            qjs::JS_FreeValue(cx, f);
            f = compile_linked_signal(cx);
            if qjs::JS_IsException(f) {
                return f;
            }
            qjs::JS_SetPropertyStr(cx, *data, c"f".as_ptr(), qjs::JS_DupValue(cx, f));
        }
        let r = qjs::JS_Call(cx, f, this, argc, argv);
        qjs::JS_FreeValue(cx, f);
        r
    }
}

fn compile_linked_signal(cx: *mut JsContext) -> JsValue {
    const SOURCE: &str = "(signal, computed, untracked) => function linkedSignal(fn, options) {\n\
        if (typeof fn !== 'function') throw new TypeError('linkedSignal: fn is not a function');\n\
        let runs = 0;\n\
        const source = computed(() => ({ value: fn(), run: ++runs }));\n\
        const local = signal(undefined, { equals: false });\n\
        const value = computed(() => { const s = source(); const l = local(); return l !== undefined && l.run === s.run ? l.value : s.value; }, options);\n\
        const read = () => value();\n\
        const set = (next) => { local.set({ value: next, run: untracked(source).run }); };\n\
        Object.defineProperties(read, {\n\
          set: { value: set },\n\
          update: { value: (f) => set(f(untracked(value))) },\n\
        });\n\
        return read;\n\
      }\0";
    // SAFETY: a NUL-terminated script evaluated in the context; what is
    // made is freed or returned.
    unsafe {
        let make = qjs::JS_Eval(
            cx,
            SOURCE.as_ptr().cast(),
            (SOURCE.len() - 1) as _,
            c"<nsh:linkedSignal>".as_ptr(),
            qjs::JS_EVAL_TYPE_GLOBAL as c_int,
        );
        if qjs::JS_IsException(make) {
            return make;
        }
        let mut args = [
            new_function(cx, c"signal", signal, 2),
            new_function(cx, c"computed", computed, 2),
            new_function(cx, c"untracked", untrack, 1),
        ];
        let f = qjs::JS_Call(cx, make, UNDEFINED, 3, args.as_mut_ptr());
        for v in args {
            qjs::JS_FreeValue(cx, v);
        }
        qjs::JS_FreeValue(cx, make);
        f
    }
}

/// Makes a render effect running `func` (owned) under the current owner,
/// runs it, and returns the value of that first run (owned).
pub(crate) fn render_effect(cx: *mut JsContext, func: JsValue) -> JsValue {
    let id = render_effect_node(cx, func);
    // SAFETY: a dup of the node's value (a disposed node holds undefined).
    unsafe { qjs::JS_DupValue(cx, *graph(cx).value(id)) }
}

/// [`render_effect`], returning its node.
pub(crate) fn render_effect_node(cx: *mut JsContext, func: JsValue) -> u32 {
    r::effect(Js::new(cx), Kind::Effect, func, UNDEFINED)
}

/// Makes a user effect (`createEffect`) running `func` (owned) under the
/// current owner, after the render; `func` gets the value its last run
/// returned (`undefined` at first).
pub(crate) fn user_effect(cx: *mut JsContext, func: JsValue) {
    r::effect(Js::new(cx), Kind::UserEffect, func, UNDEFINED);
}

/// A new signal object holding `value` (borrowed).
pub(crate) fn new_signal(cx: *mut JsContext, value: JsValue) -> JsValue {
    let mut args = [value];
    // SAFETY: borrowed arguments, as `signal` takes them.
    unsafe { signal(cx, UNDEFINED, 1, args.as_mut_ptr()) }
}

/// The class of resource objects (`crate::resource`).
pub(crate) fn resource_class(cx: *mut JsContext) -> qjs::JSClassID {
    unsafe { graph(cx) }.data.classes.resource
}

/// Registers `f` (owned) to run before the current owner runs again or is
/// disposed (freed at once with no owner).
pub(crate) fn add_cleanup(cx: *mut JsContext, f: JsValue) {
    if let Err(f) = unsafe { graph(cx) }.on_cleanup(f) {
        unsafe { qjs::JS_FreeValue(cx, f) };
    }
}

/// Writes `value` (owned) to signal object `obj` (does nothing for a dead
/// one).
pub(crate) fn set_signal(cx: *mut JsContext, obj: JsValue, value: JsValue) {
    match this_signal(cx, obj) {
        Ok(id) => r::write(Js::new(cx), id, value),
        Err(e) => unsafe {
            // Not reachable for the renderer's own signals; drop the error.
            qjs::JS_FreeValue(cx, e);
            qjs::JS_FreeValue(cx, qjs::JS_GetException(cx));
            qjs::JS_FreeValue(cx, value);
        },
    }
}

/// The number signal object `obj` holds (untracked), if it holds one.
pub(crate) fn peek_number(cx: *mut JsContext, obj: JsValue) -> Option<f64> {
    let v = peek(cx, obj);
    // SAFETY: an inline check and a conversion of a live value.
    unsafe {
        if !qjs::JS_IsNumber(v) {
            return None;
        }
        let mut n = 0f64;
        qjs::JS_ToFloat64(cx, &mut n, v);
        Some(n)
    }
}

/// The current value of signal object `obj` (borrowed; untracked), if live.
pub(crate) fn peek(cx: *mut JsContext, obj: JsValue) -> JsValue {
    let class = unsafe { graph(cx) }.data.classes.signal;
    match unsafe { node_of(cx, obj, class) } {
        Some(id) => *unsafe { graph(cx) }.value(id),
        None => UNDEFINED,
    }
}

/// Makes a memo of `func` (owned) under the current owner and returns its
/// object.
pub(crate) fn memo(cx: *mut JsContext, func: JsValue, equals_truthy: bool) -> JsValue {
    let equals = if equals_truthy {
        Equals::Truthiness
    } else {
        Equals::Default
    };
    let id = r::memo(Js::new(cx), func, UNDEFINED, equals, true);
    let class = unsafe { graph(cx) }.data.classes.memo;
    object(cx, class, id)
}

/// Runs `f` as one batch: its writes apply together at the end.
pub(crate) fn batch_with<R>(cx: *mut JsContext, f: impl FnOnce() -> R) -> R {
    r::batch(Js::new(cx), f)
}

/// Ends a listener's batch as `batch(fn)` does: shows what error
/// boundaries caught while its effects ran, and throws the error a run
/// kept. `true` when an exception is pending.
pub(crate) fn finish_listener(cx: *mut JsContext) -> bool {
    let v = finish(cx, UNDEFINED);
    // SAFETY: an inline check; `undefined` or the exception marker.
    unsafe { qjs::JS_IsException(v) }
}

/// Runs `f` with no listener (untracked).
pub(crate) fn untracked_with<R>(cx: *mut JsContext, f: impl FnOnce() -> R) -> R {
    r::untracked(Js::new(cx), f)
}

/// Runs `f`, a function that gives several props, for one of them
/// ([`r::shared_reads`]).
pub(crate) fn shared_reads_with<R>(cx: *mut JsContext, f: impl FnOnce() -> R) -> R {
    r::shared_reads(Js::new(cx), f)
}

/// Runs `f` in a new root owner, under the current one (context passes
/// through it); returns the root and `f`'s result. The root is disposed
/// with [`dispose_owner`].
pub(crate) fn with_root<R>(cx: *mut JsContext, f: impl FnOnce() -> R) -> (u32, R) {
    r::with_root(Js::new(cx), f)
}

/// [`with_root`] for a computation that tracks what `f` reads, and keeps
/// what `f` makes past its own next run.
pub(crate) fn with_tracked_root<R>(cx: *mut JsContext, f: impl FnOnce() -> R) -> (u32, R) {
    // SAFETY: the context's graph; not held across `f`.
    let root = unsafe { graph(cx) }.root();
    let previous = unsafe { graph(cx) }.enter_owner(root);
    let r = f();
    unsafe { graph(cx) }.leave_owner(previous);
    (root, r)
}

/// Runs `f` under an existing owner, without making an independent root.
pub(crate) fn with_owner<R>(cx: *mut JsContext, owner: u32, f: impl FnOnce() -> R) -> R {
    r::with_owner(Js::new(cx), owner, f)
}

/// Whether something owns what runs now (a component, an effect, a
/// root): its cleanups run when it goes.
pub(crate) fn has_owner(cx: *mut JsContext) -> bool {
    unsafe { graph(cx) }.has_owner()
}

/// The current owner (for [`with_root_under`] later).
pub(crate) fn current_owner(cx: *mut JsContext) -> u32 {
    unsafe { graph(cx) }.owner()
}

/// [`with_root`] as if run under `owner` (from [`current_owner`]): rows a
/// list makes later see the list's context.
pub(crate) fn with_root_under<R>(
    cx: *mut JsContext,
    owner: u32,
    f: impl FnOnce() -> R,
) -> (u32, R) {
    r::with_root_under(Js::new(cx), owner, f)
}

/// Disposes owner `id` (a root from [`with_root`]), untracked.
pub(crate) fn dispose_owner(cx: *mut JsContext, id: u32) {
    r::dispose_owner(Js::new(cx), id);
}

/// Sets `key` to `value` (both borrowed) in the current owner's context.
pub(crate) fn provide(cx: *mut JsContext, key: JsValue, value: JsValue) {
    let mut args = [key, value];
    // SAFETY: borrowed arguments.
    unsafe { set_context(cx, UNDEFINED, 2, args.as_mut_ptr()) };
}

/// Throws the error the last round kept, if any (natives that ran JS
/// through the graph end with this).
pub(crate) fn finish_value(cx: *mut JsContext, value: JsValue) -> JsValue {
    finish(cx, value)
}

unsafe extern "C" fn end_listener_batch(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    // SAFETY: a short borrow of the graph.
    if let Some(batch) = unsafe { graph(cx) }.data.listener_batches.pop() {
        r::end_handler_batch(Js::new(cx), batch);
    }
    UNDEFINED
}

/// The trampoline `(end) => end()` and its native `end`, made once per
/// context; `None` when they could not be made.
fn listener_call(cx: *mut JsContext) -> Option<(JsValue, JsValue)> {
    // SAFETY: a short borrow of the graph.
    if let Some(v) = unsafe { graph(cx) }.data.listener_call {
        return Some(v);
    }
    let src = c"(function (end) { end() })";
    // SAFETY: a valid context and NUL-terminated source.
    let call = unsafe {
        qjs::JS_Eval(
            cx,
            src.as_ptr(),
            src.to_bytes().len() as _,
            c"<listener>".as_ptr(),
            0,
        )
    };
    // SAFETY: as above.
    if unsafe { qjs::JS_IsException(call) } {
        unsafe { qjs::JS_FreeValue(cx, qjs::JS_GetException(cx)) };
        return None;
    }
    // SAFETY: a valid context and a static C function.
    let end = unsafe {
        qjs::JS_NewCFunction2(
            cx,
            Some(end_listener_batch),
            c"end".as_ptr(),
            0,
            qjs::JSCFunctionEnum_JS_CFUNC_generic,
            0,
        )
    };
    // SAFETY: as above; `call` is ours to free on failure.
    if unsafe { qjs::JS_IsException(end) } {
        unsafe {
            qjs::JS_FreeValue(cx, qjs::JS_GetException(cx));
            qjs::JS_FreeValue(cx, call);
        }
        return None;
    }
    // SAFETY: a short borrow of the graph; it owns both values from here.
    unsafe { graph(cx) }.data.listener_call = Some((call, end));
    Some((call, end))
}

/// Queued runs from which a listener's batch ends through the trampoline.
const TRAMPOLINE_MIN: usize = 4;

/// Calls listener `f` with `payload` (both borrowed) in one handler batch,
/// as [`r::handler_batch`] does, but ends the batch inside a JS frame (a
/// small trampoline) when it queued work. QuickJS calls made with no JS
/// frame on the stack cost about 25 ns more each, so a press fanning out
/// to hundreds of effects ran them slower than when the listener's write
/// ran them nested (T-15451). `true` when the listener threw (exception
/// pending).
pub(crate) fn call_listener(cx: *mut JsContext, f: JsValue, payload: JsValue) -> bool {
    let batch = r::begin_handler_batch(Js::new(cx));
    let mut args = [payload];
    // SAFETY: borrowed live values.
    let called = unsafe { qjs::JS_Call(cx, f, UNDEFINED, 1, args.as_mut_ptr()) };
    // SAFETY: `called` is owned here; an exception value needs no free.
    let threw = unsafe { qjs::JS_IsException(called) };
    if !threw {
        unsafe { qjs::JS_FreeValue(cx, called) };
    }
    let Some(batch) = batch else { return threw };
    // The trampoline costs about one call; it pays off from a few queued
    // runs on (each saves ~25 ns), so a lone effect ends from here.
    let trampoline = if r::queued(Js::new(cx)) >= TRAMPOLINE_MIN {
        listener_call(cx)
    } else {
        None
    };
    let Some((call, end)) = trampoline else {
        r::end_handler_batch(Js::new(cx), batch);
        return threw;
    };
    // Effects must not see the listener's pending exception.
    // SAFETY: takes the pending exception, owned until rethrown.
    let exception = threw.then(|| unsafe { qjs::JS_GetException(cx) });
    let depth = unsafe { graph(cx) }.data.listener_batches.len();
    unsafe { graph(cx) }.data.listener_batches.push(batch);
    let mut args = [end];
    // SAFETY: the graph's own live values.
    let r = unsafe { qjs::JS_Call(cx, call, UNDEFINED, 1, args.as_mut_ptr()) };
    if unsafe { qjs::JS_IsException(r) } {
        // The trampoline failed (e.g. stack overflow): end the batch here.
        unsafe { qjs::JS_FreeValue(cx, qjs::JS_GetException(cx)) };
    } else {
        unsafe { qjs::JS_FreeValue(cx, r) };
    }
    if unsafe { graph(cx) }.data.listener_batches.len() > depth {
        let batch = unsafe { graph(cx) }.data.listener_batches.pop().unwrap();
        r::end_handler_batch(Js::new(cx), batch);
    }
    if let Some(e) = exception {
        // SAFETY: rethrows the owned exception.
        unsafe { qjs::JS_Throw(cx, e) };
    }
    threw
}

#[cfg(test)]
mod tests {
    use rquickjs::{Context, Runtime};

    /// Runs `code` with the natives as `R` and returns its value as JSON.
    fn run(code: &str) -> String {
        let rt = Runtime::new().unwrap();
        let cx = Context::full(&rt).unwrap();
        cx.with(|cx| {
            crate::state::install(&cx, std::rc::Rc::default(), &[], Default::default(), false).unwrap();
            super::install_globals(&cx);
            let out: String = cx
                .eval(format!(
                    "(() => {{ const R = globalThis.__nsh_reactive; const out = (() => {{ {code} }})(); return JSON.stringify(out); }})()"
                ))
                .unwrap_or_else(|e| match e {
                    rquickjs::Error::Exception => format!("threw {:?}", cx.catch()),
                    e => format!("error {e}"),
                });
            crate::state::uninstall(&cx);
            out
        })
    }

    #[test]
    fn memos_are_glitch_free_and_lazy_reads_are_current() {
        // A diamond: the effect sees each change once, consistent.
        assert_eq!(
            run(r#"
                const [a, setA] = R.createSignal(1);
                const b = R.createMemo(() => a() * 2);
                const c = R.createMemo(() => a() + 1);
                const log = [];
                R.createRoot(() => R.createRenderEffect(() => log.push(`${b()}/${c()}`)));
                setA(2);
                // Read inside a batch: memos are current before it ends.
                R.batch(() => { setA(3); log.push(`read ${b()}`); });
                return log;
            "#),
            r#"["2/2","4/3","read 6","6/4"]"#
        );
    }

    /// An updater may drop the signal it is for, and a new one take its
    /// slot: what it returns is written to neither.
    #[test]
    fn an_updater_that_drops_its_signal_writes_nothing() {
        assert_eq!(
            run(r#"
                let a = R.createSignal(1);
                const setA = a[1];
                let b;
                const returned = setA(() => { a = null; b = R.createSignal("safe"); return "late"; });
                return [b[0](), returned];
            "#),
            r#"["safe","late"]"#
        );
        let host = crate::Host::new().unwrap();
        host.eval_source(
            r#"
            import { signal } from "nsh";
            let a = signal(1);
            const update = a.update;
            let b;
            update(() => { a = null; b = signal("safe"); return { late: true }; });
            if (b() !== "safe") throw new Error("wrote another signal");
            "#,
        )
        .unwrap();
    }

    #[test]
    fn a_memo_that_threw_once_still_tells_its_readers_of_changes() {
        // The round's error is thrown from the write that started it.
        assert_eq!(
            run(r#"
                const [a, setA] = R.createSignal(0);
                const m = R.createMemo(() => {
                    if (a() === 1) throw new Error("failed once");
                    return a() * 10;
                });
                const log = [];
                R.createRoot(() => R.createRenderEffect(() => log.push(m())));
                for (const v of [1, 2, 3]) {
                    try { setA(v); } catch (e) { log.push(e.message); }
                }
                return log;
            "#),
            r#"[0,"failed once",20,30]"#
        );
    }

    #[test]
    fn batch_untrack_and_equality() {
        assert_eq!(
            run(r#"
                const [a, setA] = R.createSignal(0);
                const [b, setB] = R.createSignal(0);
                const [c, setC] = R.createSignal({}, { equals: false });
                const [d, setD] = R.createSignal(1, { equals: (x, y) => x % 2 === y % 2 });
                const log = [];
                R.createRoot(() => {
                    R.createRenderEffect(() => log.push(`ab ${a()} ${R.untrack(b)}`));
                    R.createRenderEffect(() => { c(); log.push("c"); });
                    R.createRenderEffect(() => log.push(`d ${d()}`));
                });
                R.batch(() => { setA(1); setA(2); setB(5); });
                setB(6);          // untracked: nothing
                setC(c());        // equals: false: runs again
                setD(3);          // same parity: nothing
                setD(4);
                return log;
            "#),
            r#"["ab 0 0","c","d 1","ab 2 5","c","d 4"]"#
        );
    }

    #[test]
    fn owners_clean_up_and_dispose_what_they_own() {
        assert_eq!(
            run(r#"
                const [show, setShow] = R.createSignal(true);
                const [n, setN] = R.createSignal(0);
                const log = [];
                const dispose = R.createRoot((dispose) => {
                    R.createRenderEffect(() => {
                        if (!show()) return;
                        R.onCleanup(() => log.push("outer cleanup"));
                        R.createRenderEffect(() => {
                            log.push(`inner ${n()}`);
                            R.onCleanup(() => log.push(`inner cleanup ${n()}`));
                        });
                    });
                    return dispose;
                });
                setN(1);
                setShow(false);   // disposes the inner effect
                setN(2);          // nothing runs
                setShow(true);
                dispose();
                setN(3);          // disposed: nothing
                return log;
            "#),
            // Cleanups read the signal when they run.
            r#"["inner 0","inner cleanup 1","inner 1","inner cleanup 1","outer cleanup","inner 2","inner cleanup 2","outer cleanup"]"#
        );
    }

    #[test]
    fn context_owners_and_user_effects() {
        assert_eq!(
            run(r#"
                const key = Symbol("k");
                const log = [];
                let owner;
                // A root with `dispose` (one without is unowned: no context).
                R.createRoot((dispose) => {
                    R.setContext(key, "root");
                    R.createRenderEffect(() => {
                        log.push(`render ${R.useContext(key)}`);
                        R.setContext(key, "inner");
                        owner = R.getOwner();
                    });
                    R.createEffect(() => log.push("user after render"));
                    R.createRenderEffect(() => log.push("render 2"));
                });
                R.runWithOwner(owner, () => log.push(`with owner ${R.useContext(key)}`));
                log.push(`outside ${R.useContext(key)}`);
                return log;
            "#),
            r#"["render root","render 2","user after render","with owner inner","outside undefined"]"#
        );
    }

    #[test]
    fn throwing_computations_report_the_error_and_recover_with_the_graph() {
        assert_eq!(
            run(r#"
                const [a, setA] = R.createSignal(0);
                const log = [];
                R.createRoot(() => {
                    R.createRenderEffect(() => { if (a() === 1) throw new Error("boom"); log.push(`ok ${a()}`); });
                    R.createRenderEffect(() => log.push(`other ${a()}`));
                });
                try { setA(1); } catch (e) { log.push(`caught ${e.message}`); }
                setA(2);
                return log;
            "#),
            r#"["ok 0","other 0","other 1","caught boom","ok 2","other 2"]"#
        );
    }

    #[test]
    fn a_throwing_memo_retries_on_read_and_recovers_on_write() {
        assert_eq!(
            run(r#"
                const [a, setA] = R.createSignal(0);
                const log = [];
                let value;
                R.createRoot(() => {
                    value = R.createMemo(() => {
                        const n = a();
                        if (n === 1) throw new Error("memo boom");
                        return n * 2;
                    });
                    const derived = R.createMemo(() => value() + 1);
                    R.createRenderEffect(() => log.push(`value ${derived()}`));
                });
                try { setA(1); } catch (e) { log.push(`caught ${e.message}`); }
                // A lazy read of the unchanged failing memo still throws;
                // it must not silently return its last successful value.
                try { value(); } catch (e) { log.push(`read ${e.message}`); }
                setA(2);
                return log;
            "#),
            r#"["value 1","caught memo boom","read memo boom","value 5"]"#
        );
        // A transient error commits and caches its recovered value on direct read
        // without needing another signal write.
        assert_eq!(
            run(r#"
                const [a, setA] = R.createSignal(0);
                let failOnce = true;
                let m;
                R.createRoot(() => {
                    m = R.createMemo(() => {
                        const n = a();
                        if (n === 1 && failOnce) {
                            failOnce = false;
                            throw new Error("transient");
                        }
                        return n;
                    });
                    m();
                });
                try { setA(1); } catch (_) {}
                return [m(), m()];
            "#),
            "[1,1]"
        );
        // A PENDING + failed memo whose upstream memo stayed equal still retries on direct read.
        assert_eq!(
            run(r#"
                const [x, setX] = R.createSignal(0);
                let failOnce = true;
                let m;
                R.createRoot(() => {
                    const p = R.createMemo(() => x() % 2);
                    m = R.createMemo(() => {
                        const v = p();
                        if (v === 1 && failOnce) {
                            failOnce = false;
                            throw new Error("pending boom");
                        }
                        return v;
                    });
                    m();
                });
                try { setX(1); } catch (_) {}
                const log = [];
                R.batch(() => {
                    setX(3);
                    log.push(m(), m());
                });
                return log;
            "#),
            "[1,1]"
        );
        // A child cleanup reading its failing parent memo during rollback must not
        // re-enter the memo before rollback finishes.
        assert_eq!(
            run(r#"
                const [s, setS] = R.createSignal(0);
                const log = [];
                R.createRoot(() => {
                    const m = R.createMemo(() => {
                        const n = s();
                        log.push("run");
                        if (n === 1) {
                            R.createRenderEffect(() => {
                                R.onCleanup(() => {
                                    log.push("cleanup");
                                    m();
                                });
                            });
                            throw new Error("boom");
                        }
                        return n;
                    });
                    m();
                });
                try { setS(1); } catch (e) { log.push(e.message); }
                return log;
            "#),
            r#"["run","run","cleanup","boom"]"#
        );
        // A single explicit read of a PENDING memo whose upstream changed and fails
        // must run once (not implicitly retry on the freshly set failed flag in the same read).
        assert_eq!(
            run(r#"
                const [x, setX] = R.createSignal(0);
                let failOnce = true;
                const log = [];
                let m;
                R.createRoot(() => {
                    const p = R.createMemo(() => x());
                    m = R.createMemo(() => {
                        const v = p();
                        log.push(`run ${v}`);
                        if (v === 1 && failOnce) {
                            failOnce = false;
                            throw new Error("once");
                        }
                        return v;
                    });
                    R.createRenderEffect(() => log.push(`effect ${m()}`));
                });
                try {
                    R.batch(() => {
                        setX(1);
                        log.push(`read ${m()}`);
                    });
                } catch (e) {
                    log.push(`batch ${e.message}`);
                }
                // A subsequent explicit read retries and recovers.
                log.push(`retry ${m()}`);
                return log;
            "#),
            r#"["run 0","effect 0","run 1","read 0","batch once","run 1","effect 1","retry 1"]"#
        );
        // If a child cleanup during failure rollback writes a valid signal and
        // reads the memo to recover it, the outer failure must not mark it failed again.
        assert_eq!(
            run(r#"
                const [s, setS] = R.createSignal(0);
                const log = [];
                let m;
                R.createRoot(() => {
                    m = R.createMemo((prev) => {
                        const n = s();
                        if (n === 1) {
                            R.createRenderEffect(() => {
                                R.onCleanup(() => {
                                    setS(2);
                                    log.push(m());
                                });
                            });
                            throw new Error("boom");
                        }
                        return (prev ?? 0) + n;
                    });
                    m();
                });
                try { setS(1); } catch (_) {}
                return [log, m(), m()];
            "#),
            "[[2],2,2]"
        );
        // Re-entrant runs within the same round: a superseded outer run must not
        // overwrite an inner failure (inner fails, outer succeeds) or tear down an
        // inner success's owned effects (inner succeeds, outer fails).
        assert_eq!(
            run(r#"
                const [s, setS] = R.createSignal(0);
                let m;
                R.createRoot(() => {
                    m = R.createMemo(() => {
                        const v = s();
                        if (v === 1) {
                            setS(2);
                            R.untrack(m);
                            return 1;
                        }
                        if (v === 2) throw new Error("inner");
                        return v;
                    });
                    m();
                });
                const log = [];
                try { setS(1); } catch (e) { log.push("set:" + e.message); }
                try { log.push("read:" + m()); } catch (e) { log.push("read:" + e.message); }
                return log;
            "#),
            r#"["set:inner","read:inner"]"#
        );
        assert_eq!(
            run(r#"
                const [s, setS] = R.createSignal(0);
                const [tick, setTick] = R.createSignal(0);
                const log = [];
                let m;
                R.createRoot(() => {
                    m = R.createMemo(() => {
                        const v = s();
                        if (v === 1) {
                            setS(2);
                            R.untrack(m);
                            // Superseded outer run creating an effect before throwing
                            // must run under DISPOSED so the obsolete effect does not
                            // stay attached to the inner run.
                            R.createRenderEffect(() => log.push("obsolete:" + tick()));
                            throw new Error("outer");
                        }
                        if (v === 2) {
                            R.createRenderEffect(() => log.push("live:" + tick()));
                        }
                        return v;
                    });
                    m();
                });
                try { setS(1); } catch (e) { log.push("set:" + e.message); }
                setTick(1);
                log.push("val:" + m());
                return log;
            "#),
            r#"["live:0","set:outer","live:1","val:2"]"#
        );
        // Writing an unrelated signal whose derived memo did not change must not
        // re-run or rethrow a previously failed memo.
        assert_eq!(
            run(r#"
                const [b, setB] = R.createSignal(0);
                const [c, setC] = R.createSignal(0);
                const log = [];
                R.createRoot(() => {
                    const failed = R.createMemo(() => {
                        const n = b();
                        if (n === 1) throw new Error("boom");
                        return n;
                    });
                    const parity = R.createMemo(() => c() % 2);
                    R.createRenderEffect(() => {
                        log.push(`${failed()}:${parity()}`);
                    });
                });
                try { setB(1); } catch (e) { log.push(`caught ${e.message}`); }
                // c: 0 -> 2 keeps parity 0, so the effect does not re-run and setC must not throw.
                setC(2);
                setB(2);
                return log;
            "#),
            r#"["0:0","caught boom","2:0"]"#
        );
        // Failing inside a batch and writing a valid value in the same batch
        // must commit the recovered value.
        assert_eq!(
            run(r#"
                const [s, setS] = R.createSignal(0);
                let m;
                R.createRoot(() => {
                    m = R.createMemo(() => {
                        const n = s();
                        if (n === 1) throw new Error("batch boom");
                        return n;
                    });
                    m();
                });
                try {
                    R.batch(() => {
                        setS(1);
                        try { m(); } catch (_) {}
                        setS(2);
                    });
                } catch (_) {}
                return [s(), m()];
            "#),
            "[2,2]"
        );
        // A previously failed memo must not block indirect upstream invalidation
        // from propagating to downstream memos inside a batch.
        assert_eq!(
            run(r#"
                const [x, setX] = R.createSignal(0);
                let c;
                R.createRoot(() => {
                    const a = R.createMemo(() => x());
                    const b = R.createMemo(() => {
                        const n = a();
                        if (n === 1) throw new Error("chain boom");
                        return n;
                    });
                    c = R.createMemo(() => b() + 10);
                    c();
                });
                try { setX(1); } catch (_) {}
                let readInside;
                R.batch(() => {
                    setX(2);
                    readInside = c();
                });
                return [readInside, c()];
            "#),
            "[12,12]"
        );
    }

    #[test]
    fn unreachable_signals_are_collected() {
        let out = run(r#"
            const [s, set] = R.createSignal(0);
            let last;
            for (let i = 0; i < 20000; i++) {
                const [g, w] = R.createSignal({ i });
                // A cycle through the value: the signal holds a closure over itself.
                w({ get: g });
                last = g;
            }
            return last().get === last;
        "#);
        assert_eq!(out, "true");
        // Collected (also during the loop): slots are reused, none is left.
        let rt = rquickjs::Runtime::new().unwrap();
        let cx = rquickjs::Context::full(&rt).unwrap();
        // The nodes the state itself keeps (the environment's).
        let live = |raw| {
            // SAFETY: the graph `install` made; no JS runs meanwhile.
            let g = unsafe { super::graph(raw) };
            g.slots()
        };
        let before = cx.with(|cx| {
            crate::state::install(&cx, std::rc::Rc::default(), &[], Default::default(), false).unwrap();
            super::install_globals(&cx);
            let before = live(cx.as_raw().as_ptr()).0;
            let _: () = cx
                .eval("const R = globalThis.__nsh_reactive; for (let i = 0; i < 5000; i++) { const [g, w] = R.createSignal(0); w({ g }); }")
                .unwrap();
            before
        });
        rt.run_gc();
        let (after, slots) = cx.with(|cx| {
            let counts = live(cx.as_raw().as_ptr());
            crate::state::uninstall(&cx);
            counts
        });
        assert!(slots < 5000, "{slots} nodes for 5000 signals");
        assert_eq!(after, before, "every signal collected");
    }

    #[test]
    fn a_live_memo_keeps_its_value_when_its_object_is_collected() {
        // The memo's object goes, but its root does not: the node (and the
        // value it holds) lives on in the graph. A cycle through the value
        // must not let the collector free the value under the graph, which
        // frees it again when the memo runs again or the graph goes.
        let rt = rquickjs::Runtime::new().unwrap();
        let cx = rquickjs::Context::full(&rt).unwrap();
        cx.with(|cx| {
            crate::state::install(&cx, std::rc::Rc::default(), &[], Default::default(), false)
                .unwrap();
            super::install_globals(&cx);
            let _: () = cx
                .eval(
                    r#"
                    const R = globalThis.__nsh_reactive;
                    R.createRoot(() => {
                        const m = R.createMemo(() => ({ n: 1 }));
                        // A cycle: the value holds the memo's object.
                        m().memo = m;
                        globalThis.weak = new WeakRef(m());
                    });
                    "#,
                )
                .unwrap();
        });
        rt.run_gc();
        let kept: bool = cx.with(|cx| cx.eval("globalThis.weak.deref()?.n === 1").unwrap());
        assert!(kept, "the live memo's value was collected");
        cx.with(|cx| crate::state::uninstall(&cx));
    }

    #[test]
    fn effects_made_untracked_in_a_root_still_track() {
        // The renderer's shape: `render` (a root), `createComponent`
        // (untrack), `insert` (a render effect reading an accessor).
        assert_eq!(
            run(r#"
                const [c, setC] = R.createSignal(0);
                const log = [];
                R.createRoot((dispose) => {
                    R.untrack(() => {
                        R.createRenderEffect((cur) => { const v = c(); log.push(v); return v; });
                    });
                });
                setC(1);
                return log;
            "#),
            "[0,1]"
        );
    }

    #[test]
    fn a_memo_bumped_in_a_batch_updates_its_readers() {
        // Hot reload's component proxies: a memo of a version signal.
        assert_eq!(
            run(r#"
                const [v, setV] = R.createSignal(0);
                let fn = () => "a";
                const log = [];
                R.createRoot((dispose) => {
                    const m = R.createMemo(() => { v(); return R.untrack(() => fn()); });
                    R.createRenderEffect(() => log.push(m()));
                });
                fn = () => "b";
                R.batch(() => setV((x) => x + 1));
                return log;
            "#),
            r#"["a","b"]"#
        );
    }

    #[test]
    fn computations_made_during_an_update_run_at_once() {
        // A provider made while a list renders a new item returns what its
        // render effect produced, so the effect must not wait in the queue.
        assert_eq!(
            run(r#"
                const [items, setItems] = R.createSignal([0]);
                const log = [];
                R.createRoot(() => {
                    R.createRenderEffect(() => {
                        for (const i of items()) {
                            let made;
                            R.createRenderEffect(() => { made = i; });
                            const m = R.createMemo(() => i * 10);
                            log.push([made, m()]);
                        }
                    });
                });
                setItems([0, 1]);
                return log;
            "#),
            r#"[[0,0],[0,0],[1,10]]"#
        );
    }

    #[test]
    fn effects_follow_signals() {
        assert_eq!(
            run(r#"
                const [c, setC] = R.createSignal(0);
                const log = [];
                R.createRoot(() => { R.createRenderEffect(() => log.push(c())); });
                setC(1);
                setC((n) => n + 1);
                setC(2);
                return log;
            "#),
            "[0,1,2]"
        );
    }

    #[test]
    fn host_collect_garbage_compaction_keeps_event_dispatch_safe() {
        use std::{cell::RefCell, rc::Rc};

        use nsh_core::{EventKind, EventPayload, Op};

        let mut host = crate::Host::new().unwrap();
        host.with_raw(|raw| {
            // SAFETY: the host owns the live context for this closure.
            let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
            super::install_globals(&cx);
        });
        let errors = Rc::new(RefCell::new(Vec::<String>::new()));
        let err_log = errors.clone();
        host.set_error_handler(Box::new(move |err| {
            err_log.borrow_mut().push(err.message.clone());
        }));
        host.eval_source(
            r#"
            import { element, prop } from "nsh:rt";
            globalThis.disposeBranch = globalThis.__nsh_reactive.createRoot((dispose) => {
                const btn = element("view");
                prop(btn, "onPress", () => { throw new Error("late click"); });
                globalThis.staleBtn = btn;
                return dispose;
            });
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let btn_id = ops
            .iter()
            .rev()
            .find_map(|op| match *op {
                Op::Create { id, .. } => Some(id),
                _ => None,
            })
            .expect("branch element created");

        let btn_owner = host.with_raw(|raw| crate::dom::owner_of_node(raw, btn_id));
        assert_ne!(btn_owner, super::NONE_OWNER);

        // Unmount the root and compact its tail slot via idle GC.
        host.eval_source("globalThis.disposeBranch();").unwrap();
        host.collect_garbage();

        host.with_raw(|raw| {
            // SAFETY: short borrow between JS calls.
            let total_slots = unsafe { super::graph(raw) }.slots().1;
            assert!(total_slots <= btn_owner as usize);
            assert_eq!(crate::dom::owner_of_node(raw, btn_id), super::NONE_OWNER);
            let (child_root, has_live) =
                super::with_root_under(raw, btn_owner, || super::has_owner(raw));
            assert!(has_live);
            super::dispose_owner(raw, child_root);
            super::dispose_owner(raw, btn_owner);
        });

        // A throwing listener on the still-referenced node walks
        // `catch_listener_failure -> boundary_of -> is_live_owner` with the compacted owner.
        host.dispatch_event(btn_id, EventKind::Press, &EventPayload::None);
        let caught = errors.borrow();
        assert_eq!(caught.len(), 1, "uncaught listener error: {caught:?}");
        assert!(caught[0].contains("late click"), "{:?}", caught[0]);

        // Double dispose from JS across `collect_garbage()` must also be safe.
        host.collect_garbage();
        host.eval_source("globalThis.disposeBranch();").unwrap();
    }

    #[test]
    fn owner_handle_queries_with_root_under_and_double_dispose_survive_compaction() {
        let rt = Runtime::new().unwrap();
        let cx = Context::full(&rt).unwrap();
        cx.with(|cx| {
            crate::state::install(&cx, std::rc::Rc::default(), &[], Default::default(), false)
                .unwrap();
            super::install_globals(&cx);
            let raw = cx.as_raw().as_ptr();

            let (tail_root, handle) = super::with_root(raw, || {
                let sig = super::new_signal(raw, super::UNDEFINED);
                super::provide(raw, super::boundary_key(raw), sig);
                // SAFETY: `raw` is live and `sig` is an owned JSValue from `new_signal`.
                unsafe { rquickjs::qjs::JS_FreeValue(raw, sig) };
                super::owner_handle(raw)
            });
            assert_eq!(super::live_owner(raw, handle), tail_root);
            let b = super::boundary_of(raw, handle).expect("live boundary");
            // SAFETY: owned value returned by `boundary_of`.
            unsafe { rquickjs::qjs::JS_FreeValue(raw, b) };

            super::dispose_owner(raw, tail_root);
            let total_slots = {
                // SAFETY: short borrow between JS calls.
                let g = unsafe { super::graph(raw) };
                g.compact();
                g.slots().1
            };
            assert!(total_slots <= tail_root as usize);
            assert_eq!(super::live_owner(raw, handle), super::NONE_OWNER);
            assert!(super::boundary_of(raw, handle).is_none());

            let (child_root, has_live) =
                super::with_root_under(raw, tail_root, || super::has_owner(raw));
            assert!(has_live);
            super::dispose_owner(raw, child_root);
            super::dispose_owner(raw, tail_root);

            crate::state::uninstall(&cx);
        });
    }
}
