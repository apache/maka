//! `nsh/animated`: animated values and the animation graph (`AnimatedNode`,
//! `AnimatedValue`, `Animated`'s drivers and composites, keyframes),
//! motions (`createMotion`, `motions`), `Easing` and `LayoutAnimation`.
//! Everything runs on the UI thread, JS only describes it: keyframes and
//! motions are composites whose trees the core makes from their configs
//! (`nsh_core::animation::motion`).
//!
//! A value's own operations (`set`, `stop`, reads, offsets, a driver's start)
//! and a composite's or motion's stop and reset are made as `AnimationOp`s
//! directly; those carrying the app's ranges and trees (derived nodes, a
//! composite's start) are encoded as a few values (`ANIMATION_*`) and decoded
//! into `AnimationOp`s (`protocol::decode_animation_op`). Nodes and composites
//! are released when JS lets go of them (their finalizers queue the
//! release); a promise of a started animation settles when the core
//! reports its end (`Host::animations_finished`).

use std::{
    any::Any,
    cell::{Cell, RefCell},
    ffi::{CStr, CString, c_int, c_void},
    ptr,
    rc::Rc,
};

use nsh_core::{
    animation::{AnimationOp, MotionChannel},
    js::protocol::*,
};
use rquickjs::{Ctx, Value, qjs};
use rustc_hash::FxHashMap;

use crate::{
    dom,
    modules::{Export, Item, Ts},
    reactive::{self, Native, arg},
    web::js::{self, V},
};

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;

/// The animations' part of a context's state.
pub(crate) struct Animations {
    classes: Cell<Option<Classes>>,
    /// The prototypes (owned): node, value, composite.
    protos: Cell<[JsValue; 3]>,
    /// Even ids: the core gives Rust components' nodes, animations and
    /// composites odd ones.
    next_node: Cell<u32>,
    next_animation: Cell<u32>,
    next_composite: Cell<u32>,
    /// Promises of started animations and value reads, by id.
    ends: RefCell<FxHashMap<u32, End>>,
    /// Live composites by key (their finalizers take them out): a run going
    /// on does not keep its composite alive, so the values it animates go
    /// (and stop it) once nothing else holds them.
    composites: RefCell<FxHashMap<u32, *mut CompositeData>>,
    /// Live derived nodes by a hash of the operation that made them (its
    /// node 0): deriving the same node again (a canvas drawing again, a
    /// binding running again) gets the same node instead of a new one
    /// in the graph. The objects are not owned (their finalizers take them
    /// out).
    derived: RefCell<DerivedNodes>,
}

/// Derived nodes by hash: their operation (node 0), id and object.
type DerivedNodes = FxHashMap<u64, Vec<(AnimationOp, u32, JsValue)>>;

/// What a started animation or a value read settles.
struct End {
    /// Owned.
    resolve: JsValue,
    /// Owned, or undefined.
    callback: JsValue,
    /// The composite's key (0: none).
    composite: u32,
    /// What it resolves with.
    settles: Settles,
}

/// What a promise of [`End`] resolves with: one object, as every result
/// that may need a second field (`docs/dev/api-naming.md` "Shapes that can
/// grow"), or the value a read asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Settles {
    /// An animation: `{ finished }`.
    Finished,
    /// `stop()`: `{ value }`, where it stopped.
    Stopped,
    /// `getValue()`: the value itself.
    Value,
}

#[derive(Clone, Copy)]
struct Classes {
    node: qjs::JSClassID,
    composite: qjs::JSClassID,
}

impl Default for Animations {
    fn default() -> Self {
        Animations {
            classes: Cell::new(None),
            protos: Cell::new([UNDEFINED; 3]),
            next_node: Cell::new(2),
            next_animation: Cell::new(2),
            next_composite: Cell::new(2),
            ends: RefCell::new(FxHashMap::default()),
            composites: RefCell::new(FxHashMap::default()),
            derived: RefCell::new(FxHashMap::default()),
        }
    }
}

impl Animations {
    /// Frees the values held (the state is unregistered).
    pub(crate) fn free_all(&mut self, raw: *mut JsContext) {
        // SAFETY: owned values; no JS runs from here on.
        unsafe {
            for p in self.protos.replace([UNDEFINED; 3]) {
                qjs::JS_FreeValue(raw, p);
            }
            for (_, end) in self.ends.borrow_mut().drain() {
                qjs::JS_FreeValue(raw, end.resolve);
                qjs::JS_FreeValue(raw, end.callback);
            }
        }
        self.composites.borrow_mut().clear();
        self.derived.borrow_mut().clear();
    }
}

fn animations<'a>(cx: *mut JsContext) -> &'a Animations {
    // SAFETY: a projection of the state's field, by shared reference.
    unsafe { &(*crate::state::state(cx)).animations }
}

/// A node's data: its id and the nodes it reads (kept alive with it).
struct NodeData {
    id: u32,
    inputs: Vec<JsValue>,
    /// The hash it is remembered by in `Animations::derived`.
    derived: Option<u64>,
    /// Whether this object is a settable `AnimatedValue` (as opposed to a
    /// derived `AnimatedNode`).
    settable: bool,
    /// Rust-owned animation node kept alive while JS holds this wrapper. When
    /// `Some`, dropping this frees the Rust handle rather than queuing a
    /// duplicate `AnimationOp::Release`.
    rust_node: Option<Rc<dyn Any>>,
}

/// A composite's data: its key, the running animation's id (0: none),
/// its spec and the values it animates (owned).
struct CompositeData {
    key: u32,
    running: u32,
    spec: JsValue,
    values: Vec<JsValue>,
}

unsafe extern "C" fn node_finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: the opaque of a node object is its boxed data.
    let p = unsafe { qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)) } as *mut NodeData;
    if p.is_null() {
        return;
    }
    let data = unsafe { Box::from_raw(p) };
    if let Some(state) = crate::state::of_runtime(rt) {
        if data.rust_node.is_none() {
            // Not the op queue: a finalizer may run while it is borrowed.
            unsafe { &(*state).dom }
                .queue_animation_release(AnimationOp::Release { node: data.id });
        }
        if let Some(hash) = data.derived {
            // SAFETY: the state's animations, borrowed briefly (no JS runs
            // while the map is borrowed).
            let animations = unsafe { &(*state).animations };
            if let Ok(mut map) = animations.derived.try_borrow_mut()
                && let Some(list) = map.get_mut(&hash)
            {
                list.retain(|&(_, id, _)| id != data.id);
                if list.is_empty() {
                    map.remove(&hash);
                }
            }
        }
    }
    for v in data.inputs {
        unsafe { qjs::JS_FreeValueRT(rt, v) };
    }
}

unsafe extern "C" fn node_mark(rt: *mut qjs::JSRuntime, obj: JsValue, mark: qjs::JS_MarkFunc) {
    // SAFETY: as in the finalizer; marking reads only.
    let p = unsafe { qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)) } as *const NodeData;
    if !p.is_null() {
        for &v in unsafe { &(*p).inputs } {
            unsafe { qjs::JS_MarkValue(rt, v, mark) };
        }
    }
}

unsafe extern "C" fn composite_finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: the opaque of a composite object is its boxed data.
    let p = unsafe { qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)) } as *mut CompositeData;
    if p.is_null() {
        return;
    }
    let data = unsafe { Box::from_raw(p) };
    if let Some(state) = crate::state::of_runtime(rt) {
        unsafe { &(*state).dom }
            .queue_animation_release(AnimationOp::ReleaseComposite { key: data.key });
        // SAFETY: the state's animations, borrowed briefly.
        if let Ok(mut map) = unsafe { &(*state).animations }.composites.try_borrow_mut() {
            map.remove(&data.key);
        }
    }
    unsafe { qjs::JS_FreeValueRT(rt, data.spec) };
    for v in data.values {
        unsafe { qjs::JS_FreeValueRT(rt, v) };
    }
}

unsafe extern "C" fn composite_mark(rt: *mut qjs::JSRuntime, obj: JsValue, mark: qjs::JS_MarkFunc) {
    // SAFETY: as in the finalizer.
    let p = unsafe { qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)) } as *const CompositeData;
    if !p.is_null() {
        unsafe { qjs::JS_MarkValue(rt, (*p).spec, mark) };
        for &v in unsafe { &(*p).values } {
            unsafe { qjs::JS_MarkValue(rt, v, mark) };
        }
    }
}

/// Registers the classes and prototypes (once per context).
fn classes(cx: *mut JsContext) -> Classes {
    let a = animations(cx);
    if let Some(c) = a.classes.get() {
        return c;
    }
    // SAFETY: registering classes on the context's runtime; prototypes
    // take their methods.
    unsafe {
        let rt = qjs::JS_GetRuntime(cx);
        let class =
            |name: &'static CStr, finalizer: qjs::JSClassFinalizer, mark: qjs::JSClassGCMark| {
                let mut id: qjs::JSClassID = 0;
                qjs::JS_NewClassID(rt, &mut id);
                let def = qjs::JSClassDef {
                    class_name: name.as_ptr(),
                    finalizer,
                    gc_mark: mark,
                    call: None,
                    exotic: ptr::null_mut(),
                };
                qjs::JS_NewClass(rt, id, &def);
                id
            };
        let classes = Classes {
            node: class(c"AnimatedNode", Some(node_finalize), Some(node_mark)),
            composite: class(
                c"CompositeAnimation",
                Some(composite_finalize),
                Some(composite_mark),
            ),
        };
        let methods = |obj: JsValue, list: &[(&CStr, Native, c_int)]| {
            for &(name, f, length) in list {
                let func = reactive::new_function(cx, name, f, length);
                qjs::JS_SetPropertyStr(cx, obj, name.as_ptr(), func);
            }
        };
        let node_proto = qjs::JS_NewObject(cx);
        methods(
            node_proto,
            &[
                (c"interpolate", node_interpolate, 1),
                (c"diffClamp", node_diff_clamp, 2),
                (c"add", node_add, 1),
                (c"sub", node_sub, 1),
                (c"mul", node_mul, 1),
                (c"div", node_div, 1),
                (c"mod", node_mod, 1),
            ],
        );
        let value_proto = qjs::JS_NewObjectProto(cx, node_proto);
        methods(
            value_proto,
            &[
                (c"set", value_set, 1),
                (c"adjust", value_adjust, 2),
                (c"stop", value_stop, 0),
                (c"getValue", value_get, 0),
                (c"setOffset", value_set_offset, 1),
                (c"flattenOffset", value_flatten_offset, 0),
                (c"extractOffset", value_extract_offset, 0),
                (c"timing", value_timing, 2),
                (c"spring", value_spring, 2),
                (c"decay", value_decay, 1),
                (c"keyframes", value_keyframes, 2),
            ],
        );
        let composite_proto = qjs::JS_NewObject(cx);
        methods(
            composite_proto,
            &[
                (c"start", composite_start_js, 1),
                (c"stop", composite_stop, 0),
                (c"reset", composite_reset, 0),
            ],
        );
        qjs::JS_SetClassProto(cx, classes.composite, qjs::JS_DupValue(cx, composite_proto));
        a.protos.set([node_proto, value_proto, composite_proto]);
        a.classes.set(Some(classes));
        classes
    }
}

/// Queues animation operation `op`.
fn send(cx: *mut JsContext, op: AnimationOp) -> Result<(), JsValue> {
    dom::push_op(cx, nsh_core::Op::Animation(op))
}

/// Decodes an encoded animation operation (`ANIMATION_*`, the node, its
/// values): one carrying the app's ranges or trees. Takes `values`.
fn decode(cx: *mut JsContext, values: Vec<JsValue>) -> Result<AnimationOp, JsValue> {
    let mut values = values;
    // SAFETY: an array taking the values, read by the decoder through a
    // context reference.
    let array = unsafe { qjs::JS_NewArrayFrom(cx, values.len() as c_int, values.as_mut_ptr()) };
    let js_cx = unsafe { Ctx::from_raw(ptr::NonNull::new_unchecked(cx)) };
    let value = unsafe { Value::from_raw(js_cx.clone(), array) };
    let Some(array) = value.as_array() else {
        return Err(qjs::JS_EXCEPTION);
    };
    crate::protocol::decode_animation_op(&js_cx, array).map_err(|e| thrown(cx, e))
}

/// What a decoder's error `e` throws: the exception it threw, or a
/// `TypeError` saying what it could not read.
fn thrown(cx: *mut JsContext, e: rquickjs::Error) -> JsValue {
    match e {
        rquickjs::Error::Exception => qjs::JS_EXCEPTION,
        e => {
            let message = CString::new(format!("nsh/animated: {e}")).unwrap_or_default();
            // SAFETY: throws on a live context.
            unsafe { qjs::JS_ThrowTypeError(cx, c"%s".as_ptr(), message.as_ptr()) }
        }
    }
}

/// Number `v` of a value's operation: a JS number as it is (nothing
/// converts it, so no `valueOf` of the app's runs, as the decoder reads
/// numbers), or a `TypeError`.
fn number(cx: *mut JsContext, v: JsValue) -> Result<f32, JsValue> {
    let mut n = 0f64;
    // SAFETY: a check and a conversion of a live value; a number converts
    // without running JS.
    if unsafe { qjs::JS_IsNumber(v) && qjs::JS_ToFloat64(cx, &mut n, v) == 0 } {
        return Ok(n as f32);
    }
    // SAFETY: throws on a live context.
    Err(unsafe { qjs::JS_ThrowTypeError(cx, c"nsh/animated: expected a number".as_ptr()) })
}

fn int(v: impl Into<f64>) -> JsValue {
    qjs::JS_NewFloat64(v.into())
}

fn string(cx: *mut JsContext, s: &str) -> JsValue {
    // SAFETY: a new string.
    unsafe { qjs::JS_NewStringLen(cx, s.as_ptr().cast(), s.len() as _) }
}

fn dup(cx: *mut JsContext, v: JsValue) -> JsValue {
    // SAFETY: a live value.
    unsafe { qjs::JS_DupValue(cx, v) }
}

fn free(cx: *mut JsContext, v: JsValue) {
    // SAFETY: an owned value.
    unsafe { qjs::JS_FreeValue(cx, v) };
}

fn get(cx: *mut JsContext, obj: JsValue, key: &CStr) -> JsValue {
    // SAFETY: a property read of a live value.
    unsafe {
        if !qjs::JS_IsObject(obj) {
            return UNDEFINED;
        }
        qjs::JS_GetPropertyStr(cx, obj, key.as_ptr())
    }
}

/// A new node object (`value`: a `AnimatedValue`) reading `inputs` (taken).
fn new_node(
    cx: *mut JsContext,
    value: bool,
    inputs: Vec<JsValue>,
    derived: Option<u64>,
) -> Result<(JsValue, u32), JsValue> {
    let c = classes(cx);
    let a = animations(cx);
    let id = a.next_node.get();
    let proto = a.protos.get()[if value { 1 } else { 0 }];
    // SAFETY: the node owns its inputs only after its opaque data is
    // attached. Until then its finalizer has nothing to release.
    unsafe {
        let obj = qjs::JS_NewObjectProtoClass(cx, proto, c.node);
        if qjs::JS_IsException(obj) {
            for v in inputs {
                qjs::JS_FreeValue(cx, v);
            }
            return Err(obj);
        }
        // Define own `__av` before advancing `next_node` or attaching opaque data.
        if qjs::JS_DefinePropertyValueStr(
            cx,
            obj,
            c"__av".as_ptr(),
            int(id),
            (qjs::JS_PROP_C_W_E | qjs::JS_PROP_THROW) as c_int,
        ) < 0
        {
            qjs::JS_FreeValue(cx, obj);
            for v in inputs {
                qjs::JS_FreeValue(cx, v);
            }
            return Err(qjs::JS_EXCEPTION);
        }
        a.next_node.set(id + 2);
        let data = Box::into_raw(Box::new(NodeData {
            id,
            inputs,
            derived,
            settable: value,
            rust_node: None,
        }));
        qjs::JS_SetOpaque(obj, data as *mut c_void);
        Ok((obj, id))
    }
}

/// The id of settable `AnimatedValue` object `v`, if it is one (derived
/// `AnimatedNode`s return `None`).
pub(crate) fn value_id(cx: *mut JsContext, v: JsValue) -> Option<u32> {
    let c = classes(cx);
    // SAFETY: the opaque of a node object.
    let p = unsafe { qjs::JS_GetOpaque(v, c.node) } as *const NodeData;
    (!p.is_null() && unsafe { (*p).settable }).then(|| unsafe { (*p).id })
}

/// Wraps a Rust-owned animation node `id` as a JS `AnimatedValue` keeping
/// `rust_node` alive until JS collects the wrapper.
pub(crate) fn wrap_value(cx: *mut JsContext, id: u32, rust_node: Rc<dyn Any>) -> JsValue {
    let c = classes(cx);
    let a = animations(cx);
    let proto = a.protos.get()[1];
    let data = Box::into_raw(Box::new(NodeData {
        id,
        inputs: Vec::new(),
        derived: None,
        settable: true,
        rust_node: Some(rust_node),
    }));
    // SAFETY: an object of the node class owning its data; `__av` is what
    // the prop decoder reads.
    unsafe {
        let obj = qjs::JS_NewObjectProtoClass(cx, proto, c.node);
        if qjs::JS_IsException(obj) {
            drop(Box::from_raw(data));
            return obj;
        }
        qjs::JS_SetOpaque(obj, data as *mut c_void);
        qjs::JS_SetPropertyStr(cx, obj, c"__av".as_ptr(), int(id));
        obj
    }
}

/// The id of node object `v`, if it is one.
fn node_id(cx: *mut JsContext, v: JsValue) -> Option<u32> {
    let c = classes(cx);
    // SAFETY: the opaque of a node object.
    let p = unsafe { qjs::JS_GetOpaque(v, c.node) } as *const NodeData;
    (!p.is_null()).then(|| unsafe { (*p).id })
}

fn this_node(cx: *mut JsContext, this: JsValue) -> Result<u32, JsValue> {
    node_id(cx, this).ok_or_else(|| {
        // SAFETY: throws on a live context.
        unsafe { qjs::JS_ThrowTypeError(cx, c"not an animated node".as_ptr()) }
    })
}

/// A node reading `inputs` (taken) made by encoded operation `sub` with
/// `args`: the live node made by the same operation if there is one.
fn derived(cx: *mut JsContext, inputs: Vec<JsValue>, sub: i32, args: Vec<JsValue>) -> JsValue {
    let mut values = vec![int(sub), int(0)];
    values.extend(args);
    let key = match decode(cx, values) {
        Ok(op) => op,
        Err(e) => {
            for v in inputs {
                free(cx, v);
            }
            return e;
        }
    };
    let a = animations(cx);
    let hash = derived_hash(&key);
    let existing = a.derived.borrow().get(&hash).and_then(|list| {
        list.iter()
            .find(|(op, ..)| *op == key)
            .map(|&(.., obj)| obj)
    });
    if let Some(obj) = existing {
        for v in inputs {
            free(cx, v);
        }
        return dup(cx, obj);
    }
    let (node, id) = match new_node(cx, false, inputs, Some(hash)) {
        Ok(pair) => pair,
        Err(e) => return e,
    };
    a.derived
        .borrow_mut()
        .entry(hash)
        .or_default()
        .push((key.clone(), id, node));
    match dom::push_op(cx, nsh_core::Op::Animation(with_node(key, id))) {
        Ok(()) => node,
        Err(e) => {
            free(cx, node);
            e
        }
    }
}

/// `op` making node `id`.
fn with_node(mut op: AnimationOp, id: u32) -> AnimationOp {
    match &mut op {
        AnimationOp::CreateInterpolate { node, .. }
        | AnimationOp::CreateDiffClamp { node, .. }
        | AnimationOp::CreateMath { node, .. } => *node = id,
        _ => {}
    }
    op
}

/// A hash of a derived node's operation (operations equal by `==` hash the
/// same: `-0.0` is `0.0`).
fn derived_hash(op: &AnimationOp) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    let mut f = |x: f32| (if x == 0.0 { 0.0f32 } else { x }).to_bits().hash(&mut h);
    let mut kind = 0u8;
    let mut ids = [0u32; 3];
    match op {
        AnimationOp::CreateInterpolate {
            input,
            input_range,
            output,
            ..
        } => {
            ids[0] = *input;
            for &x in input_range {
                f(x);
            }
            match output {
                nsh_core::animation::Output::Numbers(v) => v.iter().for_each(|&x| f(x)),
                nsh_core::animation::Output::Colors(v) => {
                    v.iter().for_each(|&c| f(f32::from_bits(c)))
                }
            }
        }
        AnimationOp::CreateDiffClamp {
            input,
            min,
            max,
            snap,
            ..
        } => {
            kind = 1;
            ids[0] = *input;
            for (i, o) in [min, max].into_iter().enumerate() {
                match *o {
                    nsh_core::animation::Operand::Node(n) => ids[i + 1] = n,
                    nsh_core::animation::Operand::Const(c) => f(c),
                }
            }
            snap.hash(&mut h);
        }
        AnimationOp::CreateMath { a, b, .. } => {
            kind = 2;
            for (i, o) in [a, b].into_iter().enumerate() {
                match *o {
                    nsh_core::animation::Operand::Node(n) => ids[i] = n,
                    nsh_core::animation::Operand::Const(c) => f(c),
                }
            }
        }
        _ => kind = 3,
    }
    kind.hash(&mut h);
    ids.hash(&mut h);
    h.finish()
}

unsafe extern "C" fn node_interpolate(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let input = match this_node(cx, this) {
        Ok(id) => id,
        Err(e) => return e,
    };
    let config = arg(argc, argv, 0);
    let both = get(cx, config, c"extrapolate");
    let both = if unsafe { qjs::JS_IsUndefined(both) } {
        string(cx, "clamp")
    } else {
        both
    };
    let side = |key: &CStr| {
        let v = get(cx, config, key);
        if unsafe { qjs::JS_IsUndefined(v) } {
            dup(cx, both)
        } else {
            v
        }
    };
    let easing = get(cx, config, c"easing");
    let easing = if unsafe { qjs::JS_IsUndefined(easing) } {
        string(cx, "linear")
    } else {
        easing
    };
    let args = vec![
        int(input),
        get(cx, config, c"inputRange"),
        get(cx, config, c"outputRange"),
        side(c"extrapolateLeft"),
        side(c"extrapolateRight"),
        easing,
    ];
    free(cx, both);
    derived(cx, vec![dup(cx, this)], ANIMATION_INTERPOLATE, args)
}

unsafe extern "C" fn node_diff_clamp(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let input = match this_node(cx, this) {
        Ok(id) => id,
        Err(e) => return e,
    };
    let (min, max) = (arg(argc, argv, 0), arg(argc, argv, 1));
    let args = vec![
        int(input),
        // Each bound a number or a node, read at each evaluation.
        dup(cx, min),
        dup(cx, max),
        // `{ snap }`: settles at the nearer bound when its scroll view
        // rests (undefined without options).
        get(cx, arg(argc, argv, 2), c"snap"),
    ];
    let mut inputs = vec![dup(cx, this)];
    inputs.extend(
        [min, max]
            .into_iter()
            .filter(|&v| node_id(cx, v).is_some())
            .map(|v| dup(cx, v)),
    );
    derived(cx, inputs, ANIMATION_DIFF_CLAMP, args)
}

/// `a op b`: a node of two operands (nodes or numbers).
fn math(cx: *mut JsContext, op: &str, a: JsValue, b: JsValue) -> JsValue {
    let operand = |v: JsValue| match node_id(cx, v) {
        // The decoder reads a node as its object.
        Some(_) => dup(cx, v),
        None => dup(cx, v),
    };
    let inputs: Vec<JsValue> = [a, b]
        .into_iter()
        .filter(|&v| node_id(cx, v).is_some())
        .map(|v| dup(cx, v))
        .collect();
    let args = vec![string(cx, op), operand(a), operand(b)];
    derived(cx, inputs, ANIMATION_MATH, args)
}

macro_rules! math_method {
    ($name:ident, $op:literal) => {
        unsafe extern "C" fn $name(
            cx: *mut JsContext,
            this: JsValue,
            argc: c_int,
            argv: *mut JsValue,
        ) -> JsValue {
            if let Err(e) = this_node(cx, this) {
                return e;
            }
            math(cx, $op, this, arg(argc, argv, 0))
        }
    };
}

math_method!(node_add, "add");
math_method!(node_sub, "sub");
math_method!(node_mul, "mul");
math_method!(node_div, "div");
math_method!(node_mod, "mod");

/// `new AnimatedValue(value)` / `createAnimatedValue(value)`.
unsafe extern "C" fn animated_value(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let mut v = 0f64;
    // SAFETY: converting a live value.
    unsafe { qjs::JS_ToFloat64(cx, &mut v, arg(argc, argv, 0)) };
    let (node, id) = match new_node(cx, true, Vec::new(), None) {
        Ok(pair) => pair,
        Err(e) => return e,
    };
    match send(
        cx,
        AnimationOp::CreateValue {
            node: id,
            value: v as f32,
        },
    ) {
        Ok(()) => node,
        Err(e) => {
            free(cx, node);
            e
        }
    }
}

/// A new `AnimatedValue` at `value` (owned), for the runtime's own motion
/// (a dialog's popup sliding in).
pub(crate) fn new_value(cx: *mut JsContext, value: f64) -> Result<JsValue, JsValue> {
    let (node, id) = new_node(cx, true, Vec::new(), None)?;
    match send(
        cx,
        AnimationOp::CreateValue {
            node: id,
            value: value as f32,
        },
    ) {
        Ok(()) => Ok(node),
        Err(e) => {
            free(cx, node);
            Err(e)
        }
    }
}

/// Runs value `value` to `to` over `ms` with the Bézier `easing`, as its
/// `timing` does; the end's promise is dropped.
pub(crate) fn run_timing(cx: *mut JsContext, value: JsValue, to: f64, ms: f64, easing: [f64; 4]) {
    // SAFETY: new values, owned by the options object and the config.
    let options = unsafe {
        let options = qjs::JS_NewObject(cx);
        qjs::JS_SetPropertyStr(cx, options, c"duration".as_ptr(), qjs::JS_NewFloat64(ms));
        let mut points = easing.map(qjs::JS_NewFloat64);
        let curve = qjs::JS_NewArrayFrom(cx, 4, points.as_mut_ptr());
        qjs::JS_SetPropertyStr(cx, options, c"easing".as_ptr(), curve);
        options
    };
    let to = qjs::JS_NewFloat64(to);
    let config = driver_config(cx, "timing", Some(to), options);
    free(cx, options);
    let end = start(cx, value, config);
    free(cx, end);
}

/// `new AnimatedNode()`: a node of its own (a pass-through input).
unsafe extern "C" fn animated_node(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    new_node(cx, false, Vec::new(), None).map_or_else(|e| e, |(node, _)| node)
}

unsafe extern "C" fn value_set(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    value_op(cx, this, |node| {
        let value = number(cx, arg(argc, argv, 0))?;
        Ok(AnimationOp::Set { node, value })
    })
}

unsafe extern "C" fn value_adjust(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    value_op(cx, this, |node| {
        let factor = number(cx, arg(argc, argv, 0))?;
        let offset = number(cx, arg(argc, argv, 1))?;
        Ok(AnimationOp::Adjust {
            node,
            factor,
            offset,
        })
    })
}

/// `stop()`: stops the animation; a promise of where the value stopped.
unsafe extern "C" fn value_stop(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    let id = match this_node(cx, this) {
        Ok(id) => id,
        Err(e) => return crate::web::js::rejecting(cx, e),
    };
    if let Err(e) = send(cx, AnimationOp::Stop { node: id }) {
        return crate::web::js::rejecting(cx, e);
    }
    crate::web::js::rejecting(cx, read(cx, id, Settles::Stopped))
}

/// `getValue()`: a promise of the node's current value, read on the UI
/// thread (where it moves).
unsafe extern "C" fn value_get(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    crate::web::js::rejecting(
        cx,
        match this_node(cx, this) {
            Ok(id) => read(cx, id, Settles::Value),
            Err(e) => e,
        },
    )
}

/// A promise of node `node`'s value, answered by the graph
/// (`AnimationOp::Read`, reported as a `Finished` with the value).
fn read(cx: *mut JsContext, node: u32, settles: Settles) -> JsValue {
    let request = next_animation(cx);
    if let Err(e) = send(cx, AnimationOp::Read { node, request }) {
        return e;
    }
    let (p, resolve) = promise(cx);
    animations(cx).ends.borrow_mut().insert(
        request,
        End {
            resolve,
            callback: UNDEFINED,
            composite: 0,
            settles,
        },
    );
    p
}

/// A value method queueing the operation `op` makes for the value's node.
fn value_op(
    cx: *mut JsContext,
    this: JsValue,
    op: impl FnOnce(u32) -> Result<AnimationOp, JsValue>,
) -> JsValue {
    let node = match this_node(cx, this) {
        Ok(id) => id,
        Err(e) => return e,
    };
    match op(node).and_then(|op| send(cx, op)) {
        Ok(()) => UNDEFINED,
        Err(e) => e,
    }
}

unsafe extern "C" fn value_set_offset(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    value_op(cx, this, |node| {
        let offset = number(cx, arg(argc, argv, 0))?;
        Ok(AnimationOp::SetOffset { node, offset })
    })
}

unsafe extern "C" fn value_flatten_offset(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    value_op(cx, this, |node| Ok(AnimationOp::FlattenOffset { node }))
}

unsafe extern "C" fn value_extract_offset(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    value_op(cx, this, |node| Ok(AnimationOp::ExtractOffset { node }))
}

/// A new promise and its resolve function (owned).
fn promise(cx: *mut JsContext) -> (JsValue, JsValue) {
    let mut funcs = [UNDEFINED; 2];
    // SAFETY: a new promise; the reject function is not needed.
    unsafe {
        let p = qjs::JS_NewPromiseCapability(cx, funcs.as_mut_ptr());
        qjs::JS_FreeValue(cx, funcs[1]);
        (p, funcs[0])
    }
}

fn next_animation(cx: *mut JsContext) -> u32 {
    let a = animations(cx);
    let id = a.next_animation.get();
    a.next_animation.set(id + 2);
    id
}

/// Starts driver `config` (`{ type, to, ... }`, taken) on value `this`.
fn start(cx: *mut JsContext, this: JsValue, config: JsValue) -> JsValue {
    let node = match this_node(cx, this) {
        Ok(id) => id,
        Err(e) => {
            free(cx, config);
            return e;
        }
    };
    let id = next_animation(cx);
    // SAFETY: a context reference for the decoder; the value takes `config`.
    let driver = unsafe {
        let js_cx = Ctx::from_raw(ptr::NonNull::new_unchecked(cx));
        let config = Value::from_raw(js_cx.clone(), config);
        crate::protocol::driver(&js_cx, &config)
    };
    let op = match driver {
        Ok(driver) => AnimationOp::Start {
            node,
            animation: id,
            driver,
        },
        Err(e) => return thrown(cx, e),
    };
    if let Err(e) = send(cx, op) {
        return e;
    }
    let (p, resolve) = promise(cx);
    animations(cx).ends.borrow_mut().insert(
        id,
        End {
            resolve,
            callback: UNDEFINED,
            composite: 0,
            settles: Settles::Finished,
        },
    );
    p
}

/// `{ type, to?, ...options }` (a copy of `options`).
fn driver_config(cx: *mut JsContext, kind: &str, to: Option<JsValue>, options: JsValue) -> JsValue {
    let mut args = [options];
    // SAFETY: `merge` copies the options' properties into a new object.
    let config = crate::dom::merge_values(cx, &mut args);
    unsafe {
        qjs::JS_SetPropertyStr(cx, config, c"type".as_ptr(), string(cx, kind));
        if let Some(to) = to {
            qjs::JS_SetPropertyStr(cx, config, c"to".as_ptr(), dup(cx, to));
        }
    }
    config
}

unsafe extern "C" fn value_timing(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let config = driver_config(cx, "timing", Some(arg(argc, argv, 0)), arg(argc, argv, 1));
    crate::web::js::rejecting(cx, start(cx, this, config))
}

unsafe extern "C" fn value_spring(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let config = driver_config(cx, "spring", Some(arg(argc, argv, 0)), arg(argc, argv, 1));
    crate::web::js::rejecting(cx, start(cx, this, config))
}

unsafe extern "C" fn value_decay(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let config = driver_config(cx, "decay", None, arg(argc, argv, 0));
    crate::web::js::rejecting(cx, start(cx, this, config))
}

/// Settles the promise of animation (or value read) `f.animation`
/// (`Host::animations_finished`); false when it is not one of these.
pub(crate) fn finished(
    cx: *mut JsContext,
    f: &nsh_core::animation::Finished,
) -> Result<bool, JsValue> {
    let (id, done) = (f.animation, f.finished);
    let a = animations(cx);
    let Some(End {
        resolve,
        callback,
        composite,
        settles,
    }) = a.ends.borrow_mut().remove(&id)
    else {
        return Ok(false);
    };
    if let Some(&p) = a.composites.borrow().get(&composite) {
        // SAFETY: a live composite's data (its finalizer takes it out of
        // the map).
        unsafe {
            if (*p).running == id {
                (*p).running = 0;
            }
        }
    }
    // SAFETY: calls of owned functions.
    unsafe {
        let mut result = Ok(true);
        if qjs::JS_IsFunction(cx, callback) {
            let r = qjs::JS_NewObject(cx);
            qjs::JS_SetPropertyStr(
                cx,
                r,
                c"finished".as_ptr(),
                if done { qjs::JS_TRUE } else { qjs::JS_FALSE },
            );
            let mut args = [r];
            let v = qjs::JS_Call(cx, callback, UNDEFINED, 1, args.as_mut_ptr());
            qjs::JS_FreeValue(cx, r);
            if qjs::JS_IsException(v) {
                result = Err(v);
            } else {
                qjs::JS_FreeValue(cx, v);
            }
        }
        let value = || qjs::JS_NewFloat64(f.value.unwrap_or(0.0) as f64);
        let mut args = [match settles {
            Settles::Value => value(),
            Settles::Stopped => {
                let r = qjs::JS_NewObject(cx);
                qjs::JS_SetPropertyStr(cx, r, c"value".as_ptr(), value());
                r
            }
            Settles::Finished => {
                let r = qjs::JS_NewObject(cx);
                qjs::JS_SetPropertyStr(
                    cx,
                    r,
                    c"finished".as_ptr(),
                    if done { qjs::JS_TRUE } else { qjs::JS_FALSE },
                );
                r
            }
        }];
        let v = qjs::JS_Call(cx, resolve, UNDEFINED, 1, args.as_mut_ptr());
        qjs::JS_FreeValue(cx, v);
        qjs::JS_FreeValue(cx, args[0]);
        for x in [resolve, callback] {
            qjs::JS_FreeValue(cx, x);
        }
        result
    }
}

// --- Composite animations --------------------------------------------------------

/// A composite of `spec` (taken) animating `values` (taken).
fn composite(cx: *mut JsContext, spec: JsValue, values: Vec<JsValue>) -> JsValue {
    let c = classes(cx);
    let a = animations(cx);
    let key = a.next_composite.get();
    a.next_composite.set(key + 2);
    // SAFETY: an object of the composite class owning its data.
    let obj = unsafe { qjs::JS_NewObjectClass(cx, c.composite) };
    if unsafe { qjs::JS_IsException(obj) } {
        // Out of memory: no object owns `spec` and `values`, so they go now.
        unsafe { qjs::JS_FreeValue(cx, spec) };
        for v in values {
            unsafe { qjs::JS_FreeValue(cx, v) };
        }
        return obj;
    }
    let data = Box::into_raw(Box::new(CompositeData {
        key,
        running: 0,
        spec,
        values,
    }));
    a.composites.borrow_mut().insert(key, data);
    unsafe { qjs::JS_SetOpaque(obj, data as *mut c_void) };
    obj
}

fn composite_data(cx: *mut JsContext, v: JsValue) -> *mut CompositeData {
    let c = classes(cx);
    // SAFETY: the opaque of a composite object.
    unsafe { qjs::JS_GetOpaque(v, c.composite) as *mut CompositeData }
}

unsafe extern "C" fn composite_stop(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    let p = composite_data(cx, this);
    // SAFETY: live composite data.
    if p.is_null() || unsafe { (*p).running } == 0 {
        return UNDEFINED;
    }
    let id = unsafe { (*p).running };
    send(cx, AnimationOp::StopAnimation { animation: id })
        .err()
        .unwrap_or(UNDEFINED)
}

unsafe extern "C" fn composite_reset(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    let p = composite_data(cx, this);
    if p.is_null() {
        return UNDEFINED;
    }
    // SAFETY: live composite data.
    let key = unsafe { (*p).key };
    send(cx, AnimationOp::ResetComposite { key })
        .err()
        .unwrap_or(UNDEFINED)
}

/// `start(callback)`: runs the composite (stopping a run of it first); a
/// promise of whether it finished.
/// `composite.start(callback?)`: [`composite_start`], whose failure
/// rejects its promise.
unsafe extern "C" fn composite_start_js(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    // SAFETY: QuickJS's arguments, passed on.
    crate::web::js::rejecting(cx, unsafe { composite_start(cx, this, argc, argv) })
}

unsafe extern "C" fn composite_start(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let p = composite_data(cx, this);
    if p.is_null() {
        return UNDEFINED;
    }
    // SAFETY: live composite data, reached briefly.
    if unsafe { (*p).running } != 0 {
        let r = unsafe { composite_stop(cx, this, 0, ptr::null_mut()) };
        if unsafe { qjs::JS_IsException(r) } {
            return r;
        }
    }
    let id = next_animation(cx);
    let (key, spec) = unsafe {
        (*p).running = id;
        ((*p).key, qjs::JS_DupValue(cx, (*p).spec))
    };
    if let Err(e) = decode(
        cx,
        vec![int(ANIMATION_START_COMPOSITE), int(id), int(key), spec],
    )
    .and_then(|op| send(cx, op))
    {
        return e;
    }
    let (promise, resolve) = promise(cx);
    // Not the composite itself: a run going on must not keep the values it
    // animates alive (an endless loop would run on after its component).
    animations(cx).ends.borrow_mut().insert(
        id,
        End {
            resolve,
            callback: dup(cx, arg(argc, argv, 0)),
            composite: key,
            settles: Settles::Finished,
        },
    );
    promise
}

/// The spec and values of composite `v` (dups), if it is one.
fn parts(cx: *mut JsContext, v: JsValue) -> Option<(JsValue, Vec<JsValue>)> {
    let p = composite_data(cx, v);
    // SAFETY: live composite data.
    (!p.is_null()).then(|| unsafe {
        (
            qjs::JS_DupValue(cx, (*p).spec),
            (*p).values
                .iter()
                .map(|&x| qjs::JS_DupValue(cx, x))
                .collect(),
        )
    })
}

fn object(cx: *mut JsContext, fields: Vec<(&CStr, JsValue)>) -> JsValue {
    // SAFETY: a new object taking the values.
    unsafe {
        let o = qjs::JS_NewObject(cx);
        for (k, v) in fields {
            qjs::JS_SetPropertyStr(cx, o, k.as_ptr(), v);
        }
        o
    }
}

/// `numbers` as a JS array.
fn number_array(cx: *mut JsContext, numbers: &[f32]) -> JsValue {
    let mut values: Vec<JsValue> = numbers
        .iter()
        .map(|&x| qjs::JS_NewFloat64(x as f64))
        .collect();
    // SAFETY: the array takes the values.
    unsafe { qjs::JS_NewArrayFrom(cx, values.len() as c_int, values.as_mut_ptr()) }
}

/// `Animated.sampleSpring / sampleDecay(config, fps)`: the values the
/// driver moves through from `config.from` (0), one per frame at `fps`
/// (60) until it ends: what the native driver runs, to draw it.
fn sample(cx: *mut JsContext, kind: &str, config: JsValue, fps: JsValue) -> JsValue {
    let to = get(cx, config, c"toValue");
    let has_to = !unsafe { qjs::JS_IsUndefined(to) };
    let spec = driver_config(cx, kind, has_to.then_some(to), config);
    free(cx, to);
    let (mut from, mut rate) = (0f64, 60f64);
    // SAFETY: conversions of live values.
    unsafe {
        let f = get(cx, config, c"from");
        if !qjs::JS_IsUndefined(f) {
            qjs::JS_ToFloat64(cx, &mut from, f);
        }
        free(cx, f);
        if !qjs::JS_IsUndefined(fps) {
            qjs::JS_ToFloat64(cx, &mut rate, fps);
        }
    }
    // SAFETY: a context reference for the decoder; the value takes `spec`.
    let js_cx = unsafe { Ctx::from_raw(ptr::NonNull::new_unchecked(cx)) };
    let spec = unsafe { Value::from_raw(js_cx.clone(), spec) };
    match crate::protocol::driver(&js_cx, &spec) {
        Ok(driver) => {
            let step = 1.0 / rate.clamp(1.0, 1000.0);
            number_array(
                cx,
                &nsh_core::animation::sample_driver(
                    driver,
                    from as f32,
                    step,
                    nsh_core::animation::MAX_SAMPLES,
                ),
            )
        }
        Err(_) => qjs::JS_EXCEPTION,
    }
}

unsafe extern "C" fn animated_sample_spring(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    sample(cx, "spring", arg(argc, argv, 0), arg(argc, argv, 1))
}

unsafe extern "C" fn animated_sample_decay(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    sample(cx, "decay", arg(argc, argv, 0), arg(argc, argv, 1))
}

/// `Easing.sample(easing, count)`: the curve at `count` points of 0..1.
unsafe extern "C" fn easing_sample(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let mut count = 0f64;
    // SAFETY: a conversion; a context reference for the decoder, which
    // takes a dup.
    unsafe { qjs::JS_ToFloat64(cx, &mut count, arg(argc, argv, 1)) };
    let js_cx = unsafe { Ctx::from_raw(ptr::NonNull::new_unchecked(cx)) };
    let e = unsafe { Value::from_raw(js_cx, qjs::JS_DupValue(cx, arg(argc, argv, 0))) };
    let count = if count.is_finite() {
        (count.max(0.0) as usize).min(nsh_core::animation::MAX_SAMPLES)
    } else {
        0
    };
    number_array(
        cx,
        &nsh_core::animation::sample_easing(crate::protocol::easing(e), count),
    )
}

/// `Animated.timing / spring / decay(value, config)`: one driver as a
/// composite.
fn run_driver(cx: *mut JsContext, kind: &str, value: JsValue, config: JsValue) -> JsValue {
    let Some(node) = node_id(cx, value) else {
        // SAFETY: throws on a live context.
        return unsafe { qjs::JS_ThrowTypeError(cx, c"not an animated value".as_ptr()) };
    };
    let to = get(cx, config, c"toValue");
    let has_to = !unsafe { qjs::JS_IsUndefined(to) };
    let spec = driver_config(cx, kind, has_to.then_some(to), config);
    free(cx, to);
    // SAFETY: the spec takes the fields.
    unsafe {
        let atom = qjs::JS_NewAtom(cx, c"toValue".as_ptr());
        qjs::JS_DeleteProperty(cx, spec, atom, 0);
        qjs::JS_FreeAtom(cx, atom);
        qjs::JS_SetPropertyStr(cx, spec, c"node".as_ptr(), int(node));
    }
    composite(cx, spec, vec![dup(cx, value)])
}

macro_rules! driver_fn {
    ($name:ident, $kind:literal) => {
        unsafe extern "C" fn $name(
            cx: *mut JsContext,
            _this: JsValue,
            argc: c_int,
            argv: *mut JsValue,
        ) -> JsValue {
            run_driver(cx, $kind, arg(argc, argv, 0), arg(argc, argv, 1))
        }
    };
}

driver_fn!(animated_timing, "timing");
driver_fn!(animated_spring, "spring");
driver_fn!(animated_decay, "decay");

/// A composite of `kind` over the composites of array `list`, with extra
/// fields.
fn group(cx: *mut JsContext, kind: &str, list: JsValue, extra: Vec<(&CStr, JsValue)>) -> JsValue {
    let mut specs = Vec::new();
    let mut values = Vec::new();
    // The values the children keep alive, each kept once: a child placed
    // many times (`sequence(new Array(1000).fill(s))`, nested) would
    // otherwise be kept once per place, 1000^n values for n levels.
    let mut kept = rustc_hash::FxHashSet::default();
    // SAFETY: reads of a live array; values got are freed.
    unsafe {
        if qjs::JS_IsArray(list) {
            // Read natively: a sparse array is as long as it says.
            let Some(len) = crate::dom::checked_len(cx, list) else {
                for (_, v) in extra {
                    qjs::JS_FreeValue(cx, v);
                }
                return qjs::JS_EXCEPTION;
            };
            for i in 0..len {
                let c = qjs::JS_GetPropertyUint32(cx, list, i);
                if let Some((spec, v)) = parts(cx, c) {
                    specs.push(spec);
                    for v in v {
                        if !qjs::JS_IsObject(v) || kept.insert(qjs::JS_VALUE_GET_PTR(v) as usize) {
                            values.push(v);
                        } else {
                            qjs::JS_FreeValue(cx, v);
                        }
                    }
                }
                qjs::JS_FreeValue(cx, c);
            }
        }
    }
    let children = unsafe { qjs::JS_NewArrayFrom(cx, specs.len() as c_int, specs.as_mut_ptr()) };
    let mut fields = vec![(c"type", string(cx, kind)), (c"children", children)];
    fields.extend(extra);
    composite(cx, object(cx, fields), values)
}

unsafe extern "C" fn animated_sequence(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    group(cx, "sequence", arg(argc, argv, 0), Vec::new())
}

unsafe extern "C" fn animated_parallel(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let together = get(cx, arg(argc, argv, 1), c"stopTogether");
    let together = if unsafe { qjs::JS_IsUndefined(together) } {
        qjs::JS_TRUE
    } else {
        together
    };
    group(
        cx,
        "parallel",
        arg(argc, argv, 0),
        vec![(c"stopTogether", together)],
    )
}

unsafe extern "C" fn animated_delay(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let spec = object(
        cx,
        vec![
            (c"type", string(cx, "delay")),
            (c"ms", dup(cx, arg(argc, argv, 0))),
        ],
    );
    composite(cx, spec, Vec::new())
}

/// `stagger(ms, list, { from })`: the animations starting `ms` apart,
/// counted from the first (by default), the last, the center or an index.
unsafe extern "C" fn animated_stagger(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let mut ms = 0f64;
    // SAFETY: a conversion, reads of a live array; values are freed.
    unsafe { qjs::JS_ToFloat64(cx, &mut ms, arg(argc, argv, 0)) };
    let list = arg(argc, argv, 1);
    let from = stagger_from(cx, arg(argc, argv, 2));
    let mut staged = Vec::new();
    unsafe {
        if qjs::JS_IsArray(list) {
            // Read natively: a sparse array is as long as it says.
            let Some(len) = crate::dom::checked_len(cx, list) else {
                return qjs::JS_EXCEPTION;
            };
            let count = len as usize;
            for i in 0..count {
                let a = qjs::JS_GetPropertyInt64(cx, list, i as i64);
                let steps = nsh_core::animation::stagger_delay(i, count, from) as f64;
                let mut delay_args = [qjs::JS_NewFloat64(ms * steps)];
                let delay = animated_delay(cx, UNDEFINED, 1, delay_args.as_mut_ptr());
                let mut pair = [delay, a];
                let seq_list = qjs::JS_NewArrayFrom(cx, 2, pair.as_mut_ptr());
                staged.push(group(cx, "sequence", seq_list, Vec::new()));
                qjs::JS_FreeValue(cx, seq_list);
            }
        }
    }
    let all = unsafe { qjs::JS_NewArrayFrom(cx, staged.len() as c_int, staged.as_mut_ptr()) };
    let r = group(cx, "parallel", all, vec![(c"stopTogether", qjs::JS_TRUE)]);
    free(cx, all);
    r
}

/// `{ from }` of a stagger: `"first"`, `"last"`, `"center"` or an index.
fn stagger_from(cx: *mut JsContext, config: JsValue) -> nsh_core::animation::StaggerFrom {
    use nsh_core::animation::StaggerFrom;
    let from = get(cx, config, c"from");
    let mut index = 0f64;
    // SAFETY: checks and a conversion of a live value.
    let r = unsafe {
        if qjs::JS_IsNumber(from) && qjs::JS_ToFloat64(cx, &mut index, from) == 0 {
            StaggerFrom::Index(index.max(0.0) as usize)
        } else {
            match dom::string_arg(cx, from).as_deref() {
                Some("last") => StaggerFrom::Last,
                Some("center") => StaggerFrom::Center,
                _ => StaggerFrom::First,
            }
        }
    };
    free(cx, from);
    r
}

// --- Keyframes and motions ---------------------------------------------------------

/// A keyframes composite on value `value`: `config` is `{ keyframes,
/// duration, delay, easing, iterations, direction }` (copied).
fn keyframes(cx: *mut JsContext, value: JsValue, config: JsValue) -> JsValue {
    let Some(node) = node_id(cx, value) else {
        // SAFETY: throws on a live context.
        return unsafe { qjs::JS_ThrowTypeError(cx, c"not an animated value".as_ptr()) };
    };
    let spec = driver_config(cx, "keyframes", None, config);
    // SAFETY: the spec takes the field.
    unsafe { qjs::JS_SetPropertyStr(cx, spec, c"node".as_ptr(), int(node)) };
    composite(cx, spec, vec![dup(cx, value)])
}

/// `Animated.keyframes(value, config)`.
unsafe extern "C" fn animated_keyframes(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    keyframes(cx, arg(argc, argv, 0), arg(argc, argv, 1))
}

/// Starts composite `c` (taken): a promise of whether it finished.
fn start_composite(cx: *mut JsContext, c: JsValue) -> JsValue {
    // SAFETY: a check of a live value, then its method.
    if unsafe { qjs::JS_IsException(c) } {
        return c;
    }
    let p = unsafe { composite_start(cx, c, 0, ptr::null_mut()) };
    free(cx, c);
    p
}

/// `value.keyframes(keyframes, options)`: plays them on the value; a
/// promise of whether they finished.
unsafe extern "C" fn value_keyframes(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let config = driver_config(cx, "keyframes", None, arg(argc, argv, 1));
    // SAFETY: the config takes the field.
    unsafe {
        qjs::JS_SetPropertyStr(
            cx,
            config,
            c"keyframes".as_ptr(),
            dup(cx, arg(argc, argv, 0)),
        );
    }
    let c = keyframes(cx, this, config);
    free(cx, config);
    crate::web::js::rejecting(cx, start_composite(cx, c))
}

/// Whether field `key` of `obj` is truthy.
fn flag(cx: *mut JsContext, obj: JsValue, key: &CStr) -> bool {
    let v = get(cx, obj, key);
    // SAFETY: a conversion of an owned value, freed.
    let on = unsafe { qjs::JS_ToBool(cx, v) } == 1;
    free(cx, v);
    on
}

/// Motion `motion` (a name or a spec) with `options` (its timing, ...)
/// over it, owned: a preset named with options is the preset's data
/// (`motions`) with them.
fn motion_with(cx: *mut JsContext, motion: JsValue, options: JsValue) -> JsValue {
    // SAFETY: checks of live values; new values owned.
    unsafe {
        if !qjs::JS_IsObject(options) {
            return dup(cx, motion);
        }
        let name = qjs::JS_IsString(motion)
            .then(|| dom::string_arg(cx, motion))
            .flatten();
        let base = match name {
            Some(name) => {
                let motions = table(cx, "motions");
                let name = CString::new(name).unwrap_or_default();
                let preset = qjs::JS_GetPropertyStr(cx, motions, name.as_ptr());
                free(cx, motions);
                if qjs::JS_IsUndefined(preset) {
                    return dup(cx, motion);
                }
                preset
            }
            None => dup(cx, motion),
        };
        let mut args = [base, options];
        let merged = dom::merge_values(cx, &mut args);
        free(cx, base);
        merged
    }
}

/// A motion's private array holds each channel's starting number (absent
/// for the identity) until the first read or animation replaces it with
/// the value itself. Getters, methods and composites share the array
/// without keeping the motion object alive.
fn motion_slot(cx: *mut JsContext, state: JsValue, channel: MotionChannel) -> js::R<V> {
    // SAFETY: the private array has one slot per channel.
    V::checked(cx, unsafe {
        qjs::JS_GetPropertyUint32(cx, state, channel.index() as u32)
    })
}

fn set_motion_slot(
    cx: *mut JsContext,
    state: JsValue,
    channel: MotionChannel,
    value: V,
) -> js::R<()> {
    // SAFETY: the array takes the value.
    if unsafe { qjs::JS_SetPropertyUint32(cx, state, channel.index() as u32, value.take()) } < 0 {
        return Err(js::Throw);
    }
    Ok(())
}

fn motion_value(cx: *mut JsContext, state: JsValue, channel: MotionChannel) -> js::R<V> {
    let slot = motion_slot(cx, state, channel)?;
    if js::is_object(slot.raw()) {
        return Ok(slot);
    }
    let start = if slot.is_undefined() {
        f64::from(channel.identity())
    } else {
        js::to_number(cx, slot.raw())?
    };
    let value = V::own(cx, new_value(cx, start).map_err(|_| js::Throw)?);
    set_motion_slot(cx, state, channel, value.clone_ref())?;
    Ok(value)
}

/// Only the tracks the decoder found need nodes. Resolve them at start:
/// a composed animation can still be waiting to run, and reading the
/// app's keyframes a second time could produce a different set of tracks.
pub(crate) fn motion_nodes(
    state: rquickjs::Array<'_>,
    motion: &nsh_core::animation::MotionSpec,
) -> rquickjs::Result<[u32; 9]> {
    let cx = state.as_value().ctx().as_raw().as_ptr();
    let mut nodes = [0; 9];
    for &(channel, _) in &motion.tracks {
        let v = motion_value(cx, state.as_value().as_raw(), channel)
            .map_err(|_| rquickjs::Error::Exception)?;
        nodes[channel.index()] = this_node(cx, v.raw()).map_err(|_| rquickjs::Error::Exception)?;
    }
    Ok(nodes)
}

/// A composite of `motion` (with `options`) on the channels in `state`.
fn motion_composite(
    cx: *mut JsContext,
    state: JsValue,
    motion: JsValue,
    options: JsValue,
) -> JsValue {
    // Less motion, asked for by the user: it lands where it ends.
    let reduced = crate::env::current(cx).reduce_motion
        && !flag(cx, options, c"ignoreReduceMotion")
        && !flag(cx, motion, c"ignoreReduceMotion");
    let spec = object(
        cx,
        vec![
            (c"type", string(cx, "motion")),
            (c"motion", motion_with(cx, motion, options)),
            (
                c"reduced",
                if reduced { qjs::JS_TRUE } else { qjs::JS_FALSE },
            ),
        ],
    );
    // The spec keeps the channels alive, including in a group. Define
    // the private array directly so no inherited setter can see it.
    if js::define(cx, spec, "channels", V::dup(cx, state), false).is_err() {
        free(cx, spec);
        return qjs::JS_EXCEPTION;
    }
    composite(cx, spec, Vec::new())
}

/// Plays `motion` on the channels in `state`.
fn play(cx: *mut JsContext, state: JsValue, motion: JsValue, options: JsValue) -> JsValue {
    start_composite(cx, motion_composite(cx, state, motion, options))
}

/// A motion object's method: `magic` 0 `play`, 1 `stop`, 2 `reset`, 3
/// `animation`. Only materialized channels need stop or reset operations.
unsafe extern "C" fn motion_method(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value: the motion's channel table.
    let state = unsafe { *data };
    match magic {
        0 => {
            return js::rejecting(cx, play(cx, state, arg(argc, argv, 0), arg(argc, argv, 1)));
        }
        3 => return motion_composite(cx, state, arg(argc, argv, 0), arg(argc, argv, 1)),
        _ => {}
    }
    for channel in MotionChannel::ALL {
        let Ok(v) = motion_slot(cx, state, channel) else {
            return qjs::JS_EXCEPTION;
        };
        if v.is_undefined() {
            continue;
        }
        let Some(node) = node_id(cx, v.raw()) else {
            // Reset also discards an initial value not read yet.
            if magic == 2 && set_motion_slot(cx, state, channel, V::undefined()).is_err() {
                return qjs::JS_EXCEPTION;
            }
            continue;
        };
        let op = if magic == 2 {
            AnimationOp::Set {
                node,
                value: channel.identity(),
            }
        } else {
            AnimationOp::Stop { node }
        };
        if let Err(e) = send(cx, op) {
            return e;
        }
    }
    UNDEFINED
}

/// A transform step folds the uniform scale into its axis. Cache the
/// product separately from both settable channels.
fn motion_scale(cx: *mut JsContext, state: JsValue, axis: MotionChannel) -> js::R<V> {
    let key = if axis == MotionChannel::ScaleX {
        "x"
    } else {
        "y"
    };
    let slot = js::get(cx, state, key)?;
    if !slot.is_undefined() {
        return Ok(slot);
    }
    let scale = motion_value(cx, state, MotionChannel::Scale)?;
    let axis = motion_value(cx, state, axis)?;
    let product = V::checked(cx, math(cx, "mul", scale.raw(), axis.raw()))?;
    js::define(cx, state, key, product.clone_ref(), true)?;
    Ok(product)
}

const PRODUCT_X: c_int = MotionChannel::ALL.len() as c_int;
const PRODUCT_Y: c_int = PRODUCT_X + 1;

unsafe extern "C" fn motion_field(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: one channel table, the two products follow the channels.
    let state = unsafe { *data };
    let channel = match magic {
        PRODUCT_X => MotionChannel::ScaleX,
        PRODUCT_Y => MotionChannel::ScaleY,
        _ => MotionChannel::ALL[magic as usize],
    };
    if argc != 0 {
        // Style fields are writable. A replacement belongs to this
        // object alone, leaving the motion's own channel intact.
        let key = CString::new(channel.name()).unwrap_or_default();
        let value = dup(cx, arg(argc, argv, 0));
        // SAFETY: QuickJS copies the key and takes the new value.
        let result = unsafe {
            qjs::JS_DefinePropertyValueStr(
                cx,
                this,
                key.as_ptr(),
                value,
                (qjs::JS_PROP_C_W_E | qjs::JS_PROP_THROW) as c_int,
            )
        };
        return if result < 0 {
            qjs::JS_EXCEPTION
        } else {
            UNDEFINED
        };
    }
    let value = match magic {
        PRODUCT_X | PRODUCT_Y => motion_scale(cx, state, channel),
        _ => motion_value(cx, state, channel),
    };
    value.map(V::take).unwrap_or(qjs::JS_EXCEPTION)
}

/// Expose the same getter on a motion and its style or transform step.
fn define_motion_field(
    cx: *mut JsContext,
    obj: JsValue,
    name: &str,
    getter: V,
    writable: bool,
) -> js::R<()> {
    // SAFETY: QuickJS copies the name and takes both accessor references.
    unsafe {
        let atom = qjs::JS_NewAtomLen(cx, name.as_ptr().cast(), name.len() as _);
        if atom == qjs::JS_ATOM_NULL {
            return Err(js::Throw);
        }
        let setter = if writable {
            dup(cx, getter.raw())
        } else {
            UNDEFINED
        };
        let result = qjs::JS_DefinePropertyGetSet(
            cx,
            obj,
            atom,
            getter.take(),
            setter,
            (qjs::JS_PROP_CONFIGURABLE | qjs::JS_PROP_ENUMERABLE) as c_int,
        );
        qjs::JS_FreeAtom(cx, atom);
        if result < 0 {
            return Err(js::Throw);
        }
    }
    Ok(())
}

/// Keep the full seven-step transform, including when spread into a
/// longer list. Only reading a step's value binds its channel.
fn motion_object(cx: *mut JsContext, state: JsValue) -> js::R<V> {
    use MotionChannel::*;
    let m = js::new_object(cx)?;
    let style = js::new_object(cx)?;
    let mut steps = Vec::with_capacity(7);
    let getter = |index| {
        // SAFETY: the function keeps a reference to the table.
        V::checked(cx, unsafe {
            qjs::JS_NewCFunctionData(cx, Some(motion_field), 0, index, 1, [state].as_mut_ptr())
        })
    };
    for channel in MotionChannel::ALL {
        let index = channel.index() as c_int;
        let get = getter(index)?;
        define_motion_field(cx, m.raw(), channel.name(), get.clone_ref(), false)?;
        match channel {
            Opacity => define_motion_field(cx, style.raw(), channel.name(), get, true)?,
            Scale => {}
            _ => {
                let step = js::new_object(cx)?;
                let get = match channel {
                    ScaleX => getter(PRODUCT_X)?,
                    ScaleY => getter(PRODUCT_Y)?,
                    _ => get,
                };
                define_motion_field(cx, step.raw(), channel.name(), get, true)?;
                steps.push(step);
            }
        }
    }
    let list = js::new_array(cx, steps.iter().map(V::clone_ref).collect())?;
    js::define(cx, style.raw(), "transform", list, true)?;
    js::define(cx, m.raw(), "transform", js::new_array(cx, steps)?, true)?;
    js::define(cx, m.raw(), "style", style, true)?;
    for (name, magic, length) in [
        ("play", 0, 2),
        ("stop", 1, 0),
        ("reset", 2, 0),
        ("animation", 3, 2),
    ] {
        // SAFETY: the function keeps a reference to the table.
        let f = V::checked(cx, unsafe {
            qjs::JS_NewCFunctionData(
                cx,
                Some(motion_method),
                length,
                magic,
                1,
                [state].as_mut_ptr(),
            )
        })?;
        js::define(cx, m.raw(), name, f, true)?;
    }
    Ok(m)
}

/// `createMotion(options)`: snapshot the starting numbers now, with
/// `enter` winning over `initial` on the channels it moves.
unsafe extern "C" fn create_motion(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    make_motion(cx, arg(argc, argv, 0))
        .map(V::take)
        .unwrap_or(qjs::JS_EXCEPTION)
}

fn make_motion(cx: *mut JsContext, options: JsValue) -> js::R<V> {
    let enter = V::checked(cx, get(cx, options, c"enter"))?;
    let given = V::checked(cx, get(cx, options, c"initial"))?;
    let mut initial = [None; 9];
    if js::is_object(given.raw()) {
        for channel in MotionChannel::ALL {
            let v = js::get(cx, given.raw(), channel.name())?;
            // SAFETY: an inline tag check on a live value.
            if unsafe { qjs::JS_IsNumber(v.raw()) } {
                initial[channel.index()] = Some(js::to_number(cx, v.raw())? as f32);
            }
        }
    }
    let starts = if !enter.is_undefined() {
        // SAFETY: a context reference for the decoder, which takes a dup.
        let js_cx = unsafe { Ctx::from_raw(ptr::NonNull::new_unchecked(cx)) };
        let value = unsafe { Value::from_raw(js_cx, enter.clone_ref().take()) };
        crate::protocol::motion_start(value)
    } else {
        [None; 9]
    };
    let mut slots = MotionChannel::ALL.map(|channel| {
        let i = channel.index();
        starts[i].or(initial[i]).map_or(UNDEFINED, int)
    });
    // SAFETY: a new array taking the slots.
    let state = V::checked(cx, unsafe {
        qjs::JS_NewArrayFrom(cx, slots.len() as c_int, slots.as_mut_ptr())
    })?;
    // SAFETY: drop the new array's prototype so no inherited properties
    // interfere with looking up the scale products.
    if unsafe { qjs::JS_SetPrototype(cx, state.raw(), qjs::JS_NULL) } < 0 {
        return Err(js::Throw);
    }
    let m = motion_object(cx, state.raw())?;
    if !enter.is_undefined() {
        V::checked(cx, play(cx, state.raw(), enter.raw(), options))?;
    }
    Ok(m)
}

/// `motions`: the presets as data.
fn motions(cx: *mut JsContext) -> JsValue {
    table(cx, "motions")
}

/// `loop(animation, { iterations, resetBeforeIteration })`.
unsafe extern "C" fn animated_loop(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let Some((spec, values)) = parts(cx, arg(argc, argv, 0)) else {
        // SAFETY: throws on a live context.
        return unsafe { qjs::JS_ThrowTypeError(cx, c"loop: an animation".as_ptr()) };
    };
    let config = arg(argc, argv, 1);
    let iterations = get(cx, config, c"iterations");
    let iterations = if unsafe { qjs::JS_IsUndefined(iterations) } {
        qjs::JS_NewFloat64(-1.0)
    } else {
        iterations
    };
    let reset = get(cx, config, c"resetBeforeIteration");
    let reset = if unsafe { qjs::JS_IsUndefined(reset) } {
        qjs::JS_TRUE
    } else {
        reset
    };
    let spec = object(
        cx,
        vec![
            (c"type", string(cx, "loop")),
            (c"child", spec),
            (c"iterations", iterations),
            (c"reset", reset),
        ],
    );
    composite(cx, spec, values)
}

macro_rules! math_fn {
    ($name:ident, $op:literal) => {
        unsafe extern "C" fn $name(
            cx: *mut JsContext,
            _this: JsValue,
            argc: c_int,
            argv: *mut JsValue,
        ) -> JsValue {
            let a = arg(argc, argv, 0);
            if node_id(cx, a).is_none() {
                // SAFETY: throws on a live context.
                return unsafe { qjs::JS_ThrowTypeError(cx, c"not an animated node".as_ptr()) };
            }
            math(cx, $op, a, arg(argc, argv, 1))
        }
    };
}

math_fn!(animated_add, "add");
math_fn!(animated_subtract, "sub");
math_fn!(animated_multiply, "mul");
math_fn!(animated_divide, "div");
math_fn!(animated_modulo, "mod");

unsafe extern "C" fn animated_diff_clamp(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let a = arg(argc, argv, 0);
    // SAFETY: the node method with `a` as `this`.
    unsafe { node_diff_clamp(cx, a, argc - 1, argv.add(1)) }
}

fn functions(cx: *mut JsContext, list: &[(&CStr, Native, c_int)]) -> JsValue {
    // SAFETY: a new object taking the functions.
    let o = unsafe { qjs::JS_NewObject(cx) };
    for &(name, f, length) in list {
        let func = reactive::new_function(cx, name, f, length);
        unsafe { qjs::JS_SetPropertyStr(cx, o, name.as_ptr(), func) };
    }
    o
}

fn animated(cx: *mut JsContext) -> JsValue {
    functions(
        cx,
        &[
            (c"timing", animated_timing, 2),
            (c"spring", animated_spring, 2),
            (c"decay", animated_decay, 2),
            (c"sequence", animated_sequence, 1),
            (c"parallel", animated_parallel, 2),
            (c"stagger", animated_stagger, 3),
            (c"delay", animated_delay, 1),
            (c"loop", animated_loop, 2),
            (c"keyframes", animated_keyframes, 2),
            (c"add", animated_add, 2),
            (c"subtract", animated_subtract, 2),
            (c"multiply", animated_multiply, 2),
            (c"divide", animated_divide, 2),
            (c"modulo", animated_modulo, 2),
            (c"diffClamp", animated_diff_clamp, 3),
            (c"sampleSpring", animated_sample_spring, 2),
            (c"sampleDecay", animated_sample_decay, 2),
        ],
    )
}

/// A constructor-or-function `name` whose objects have `proto`.
fn class_function(cx: *mut JsContext, name: &CStr, f: Native, proto_index: usize) -> JsValue {
    classes(cx);
    let proto = animations(cx).protos.get()[proto_index];
    // SAFETY: a C function callable with or without `new`; its `prototype`
    // is the objects' (so `instanceof` works).
    unsafe {
        let func = qjs::JS_NewCFunction2(
            cx,
            Some(f),
            name.as_ptr(),
            1,
            qjs::JSCFunctionEnum_JS_CFUNC_constructor_or_func,
            0,
        );
        qjs::JS_SetConstructor(cx, func, proto);
        func
    }
}

// --- Easing and LayoutAnimation ------------------------------------------------------

/// The core's animation tables as JS (cached JSON, converted on use).
fn table(cx: *mut JsContext, key: &str) -> JsValue {
    static TABLES: std::sync::OnceLock<nsh_core::JsonValue> = std::sync::OnceLock::new();
    let tables = TABLES.get_or_init(nsh_core::js::animation::tables);
    crate::host::json_to_js(cx, &tables[key])
}

unsafe extern "C" fn easing_curve(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: two data values: the curve's name and its default parameter.
    let (name, default) = unsafe { (*data, *data.add(1)) };
    let p = arg(argc, argv, 0);
    let param = if unsafe { qjs::JS_IsUndefined(p) } {
        dup(cx, default)
    } else {
        dup(cx, p)
    };
    object(
        cx,
        vec![
            (c"curve", dup(cx, name)),
            (c"param", param),
            (c"mode", string(cx, "in")),
        ],
    )
}

/// `Easing.in / out / inOut(e)`: a curve in that mode (`out` also turns a
/// Bézier or the named in/out easings around).
unsafe extern "C" fn easing_mode(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    magic: c_int,
    _data: *mut JsValue,
) -> JsValue {
    let e = arg(argc, argv, 0);
    let mode = match magic {
        0 => "in",
        1 => "out",
        _ => "inOut",
    };
    // SAFETY: inline checks and reads of a live value.
    unsafe {
        if qjs::JS_IsArray(e) && magic == 1 {
            let n = |i| {
                let v = qjs::JS_GetPropertyInt64(cx, e, i);
                let mut x = 0f64;
                qjs::JS_ToFloat64(cx, &mut x, v);
                qjs::JS_FreeValue(cx, v);
                x
            };
            let mut values = [
                qjs::JS_NewFloat64(1.0 - n(2)),
                qjs::JS_NewFloat64(1.0 - n(3)),
                qjs::JS_NewFloat64(1.0 - n(0)),
                qjs::JS_NewFloat64(1.0 - n(1)),
            ];
            return qjs::JS_NewArrayFrom(cx, 4, values.as_mut_ptr());
        }
        if qjs::JS_IsObject(e) && !qjs::JS_IsArray(e) {
            let mut args = [e];
            let copy = crate::dom::merge_values(cx, &mut args);
            qjs::JS_SetPropertyStr(cx, copy, c"mode".as_ptr(), string(cx, mode));
            return copy;
        }
        if magic == 1 {
            match dom::string_arg(cx, e).as_deref() {
                Some("easeIn") => return string(cx, "easeOut"),
                Some("easeOut") => return string(cx, "easeIn"),
                _ => {}
            }
        }
        qjs::JS_DupValue(cx, e)
    }
}

/// `Easing.steps(count, position)`: CSS `steps()`.
unsafe extern "C" fn easing_steps(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let position = arg(argc, argv, 1);
    let mut fields = vec![(c"steps", dup(cx, arg(argc, argv, 0)))];
    // SAFETY: a check of a live value.
    if !unsafe { qjs::JS_IsUndefined(position) } {
        fields.push((c"position", dup(cx, position)));
    }
    object(cx, fields)
}

unsafe extern "C" fn easing_bezier(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let mut values: Vec<JsValue> = (0..4).map(|i| dup(cx, arg(argc, argv, i))).collect();
    // SAFETY: the array takes the values.
    unsafe { qjs::JS_NewArrayFrom(cx, 4, values.as_mut_ptr()) }
}

fn easing(cx: *mut JsContext) -> JsValue {
    // SAFETY: a new object taking its fields.
    let o = unsafe { qjs::JS_NewObject(cx) };
    let curves = table(cx, "curves");
    let mut len: i64 = 0;
    // SAFETY: reads of the table's arrays; values got are freed or moved.
    unsafe {
        qjs::JS_GetLength(cx, curves, &mut len);
        for i in 0..len.max(0) {
            let c = qjs::JS_GetPropertyInt64(cx, curves, i);
            let name = qjs::JS_GetPropertyInt64(cx, c, 0);
            let param = qjs::JS_GetPropertyInt64(cx, c, 1);
            let default = qjs::JS_GetPropertyInt64(cx, c, 2);
            let key =
                CString::new(dom::string_arg(cx, name).unwrap_or_default()).unwrap_or_default();
            let value = if qjs::JS_IsNull(param) {
                object(
                    cx,
                    vec![
                        (c"curve", qjs::JS_DupValue(cx, name)),
                        (c"mode", string(cx, "in")),
                    ],
                )
            } else {
                let mut data = [name, default];
                qjs::JS_NewCFunctionData(cx, Some(easing_curve), 1, 0, 2, data.as_mut_ptr())
            };
            qjs::JS_SetPropertyStr(cx, o, key.as_ptr(), value);
            for v in [c, name, param, default] {
                qjs::JS_FreeValue(cx, v);
            }
        }
        qjs::JS_FreeValue(cx, curves);
        qjs::JS_SetPropertyStr(cx, o, c"linear".as_ptr(), string(cx, "linear"));
        qjs::JS_SetPropertyStr(cx, o, c"ease".as_ptr(), string(cx, "ease"));
        qjs::JS_SetPropertyStr(
            cx,
            o,
            c"bezier".as_ptr(),
            reactive::new_function(cx, c"bezier", easing_bezier, 4),
        );
        qjs::JS_SetPropertyStr(
            cx,
            o,
            c"steps".as_ptr(),
            reactive::new_function(cx, c"steps", easing_steps, 2),
        );
        qjs::JS_SetPropertyStr(
            cx,
            o,
            c"sample".as_ptr(),
            reactive::new_function(cx, c"sample", easing_sample, 2),
        );
        for (name, magic) in [(c"in", 0), (c"out", 1), (c"inOut", 2)] {
            let f = qjs::JS_NewCFunctionData(cx, Some(easing_mode), 1, magic, 0, ptr::null_mut());
            qjs::JS_SetPropertyStr(cx, o, name.as_ptr(), f);
        }
    }
    o
}

/// `LayoutAnimation.configureNext(config, onEnd)`: the next commit's
/// changes animate.
unsafe extern "C" fn configure_next(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let config = arg(argc, argv, 0);
    // SAFETY: a context reference for the decoder, which takes a dup.
    let js_cx = unsafe { Ctx::from_raw(ptr::NonNull::new_unchecked(cx)) };
    let value = unsafe { Value::from_raw(js_cx, qjs::JS_DupValue(cx, config)) };
    let mut timeout = None;
    match crate::protocol::decode_command("layoutAnimation", value) {
        Ok(Some(command)) => {
            // Native hosts have no layout completion event. Time the last
            // configured phase, including its delay and physical spring.
            if let nsh_core::Command::LayoutAnimation(layout) = &command {
                timeout = [layout.create, layout.update, layout.delete]
                    .into_iter()
                    .flatten()
                    .map(|phase| phase.delay_ms + phase.run_ms().max(0.0))
                    .filter(|ms| ms.is_finite())
                    .reduce(f32::max);
            }
            if let Err(e) = dom::push_op(cx, nsh_core::Op::Command { id: 1, command }) {
                return e;
            }
        }
        Ok(None) => {}
        Err(_) => return qjs::JS_EXCEPTION,
    }
    let on_end = arg(argc, argv, 1);
    // SAFETY: an inline check; `setTimeout(onEnd, duration)`.
    unsafe {
        if qjs::JS_IsFunction(cx, on_end) {
            let global = qjs::JS_GetGlobalObject(cx);
            let set_timeout = qjs::JS_GetPropertyStr(cx, global, c"setTimeout".as_ptr());
            let delay = timeout.map_or_else(
                || get(cx, config, c"duration"),
                |ms| qjs::JS_NewFloat64(f64::from(ms.ceil())),
            );
            let mut args = [on_end, delay];
            let r = qjs::JS_Call(cx, set_timeout, UNDEFINED, 2, args.as_mut_ptr());
            for v in [r, args[1], set_timeout, global] {
                qjs::JS_FreeValue(cx, v);
            }
        }
    }
    UNDEFINED
}

/// `LayoutAnimation.create(duration, type, property)`.
unsafe extern "C" fn layout_create(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let or = |i: usize, default: &str| {
        let v = arg(argc, argv, i);
        if unsafe { qjs::JS_IsUndefined(v) } {
            string(cx, default)
        } else {
            dup(cx, v)
        }
    };
    let (kind, property) = (or(1, "easeInEaseOut"), or(2, "opacity"));
    let phase = |with_property: bool| {
        let mut fields = vec![(c"type", dup(cx, kind))];
        if with_property {
            fields.push((c"property", dup(cx, property)));
        }
        object(cx, fields)
    };
    let o = object(
        cx,
        vec![
            (c"duration", dup(cx, arg(argc, argv, 0))),
            (c"create", phase(true)),
            (c"update", phase(false)),
            (c"delete", phase(true)),
        ],
    );
    free(cx, kind);
    free(cx, property);
    o
}

/// `LayoutAnimation.easeInEaseOut / linear / spring(onEnd)`: a preset.
unsafe extern "C" fn layout_preset(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    magic: c_int,
    _data: *mut JsValue,
) -> JsValue {
    let presets = table(cx, "presets");
    let name = match magic {
        0 => c"easeInEaseOut",
        1 => c"linear",
        _ => c"spring",
    };
    let preset = get(cx, presets, name);
    let mut args = [preset, arg(argc, argv, 0)];
    // SAFETY: borrowed arguments.
    let r = unsafe { configure_next(cx, UNDEFINED, 2, args.as_mut_ptr()) };
    free(cx, preset);
    free(cx, presets);
    r
}

/// An object naming each of `names` as itself.
fn names_object(cx: *mut JsContext, names: JsValue) -> JsValue {
    // SAFETY: a new object; reads of a live array, values freed or moved.
    unsafe {
        let o = qjs::JS_NewObject(cx);
        let mut len: i64 = 0;
        qjs::JS_GetLength(cx, names, &mut len);
        for i in 0..len.max(0) {
            let n = qjs::JS_GetPropertyInt64(cx, names, i);
            let key = CString::new(dom::string_arg(cx, n).unwrap_or_default()).unwrap_or_default();
            qjs::JS_SetPropertyStr(cx, o, key.as_ptr(), n);
        }
        qjs::JS_FreeValue(cx, names);
        o
    }
}

fn layout_animation(cx: *mut JsContext) -> JsValue {
    let o = functions(
        cx,
        &[
            (c"configureNext", configure_next, 2),
            (c"create", layout_create, 3),
        ],
    );
    // SAFETY: the object takes its fields.
    unsafe {
        qjs::JS_SetPropertyStr(
            cx,
            o,
            c"Types".as_ptr(),
            names_object(cx, table(cx, "types")),
        );
        qjs::JS_SetPropertyStr(
            cx,
            o,
            c"Properties".as_ptr(),
            names_object(cx, table(cx, "properties")),
        );
        qjs::JS_SetPropertyStr(cx, o, c"Presets".as_ptr(), table(cx, "presets"));
        for (name, magic) in [(c"easeInEaseOut", 0), (c"linear", 1), (c"spring", 2)] {
            let f = qjs::JS_NewCFunctionData(cx, Some(layout_preset), 1, magic, 0, ptr::null_mut());
            qjs::JS_SetPropertyStr(cx, o, name.as_ptr(), f);
        }
    }
    o
}

/// `nsh/animated`.
pub(crate) const EXPORTS: &[Item] = &[
    (
        "AnimatedNode",
        Export::Value(|cx| class_function(cx, c"AnimatedNode", animated_node, 0)),
        Ts::class(
            "A node of the native animation graph: evaluated on the UI thread.",
            r#" {
  #private;
  constructor(inputs?: AnimatedNode[]);
  /** Maps this node through piecewise ranges: numbers, colors or angles
   * (`"45deg"`, `"1rad"`). Outside the input range it clamps by default;
   * `easing` shapes each segment. */
  interpolate(config: {
    inputRange: number[];
    outputRange: number[] | string[];
    extrapolate?: Extrapolation;
    extrapolateLeft?: Extrapolation;
    extrapolateRight?: Extrapolation;
    easing?: Easing;
  }): AnimatedNode;
  /** Follows this node's changes, kept within `min..max` (a header that
   * hides while content scrolls up and comes back as it scrolls down).
   * `snap`: when the scroll view it follows comes to rest between the
   * bounds, it settles at the nearer one in 200 ms, easing out (a floating
   * bar shows or hides fully); at `max` only once this node reached
   * `max`, so a page scrolled less than the bar's height shows all of it. */
  diffClamp(min: number | AnimatedNode, max: number | AnimatedNode, options?: { snap?: boolean }): AnimatedNode;
  add(b: AnimatedNode | number): AnimatedNode;
  sub(b: AnimatedNode | number): AnimatedNode;
  mul(b: AnimatedNode | number): AnimatedNode;
  div(b: AnimatedNode | number): AnimatedNode;
  /** Modulo, never negative for a positive `b` (e.g. angles in 0..360). */
  mod(b: AnimatedNode | number): AnimatedNode;
}"#,
        ),
    ),
    (
        "AnimatedValue",
        Export::Value(|cx| class_function(cx, c"AnimatedValue", animated_value, 1)),
        Ts::class(
            "A settable, animatable animated value.",
            r#" extends AnimatedNode {
  constructor(value: number);
  /** Jumps to `value`, stopping any animation. */
  set(value: number): void;
  /** Adjusts the base value to value * factor + offset on the UI thread,
   * stopping its animation and retaining the offset from `setOffset`. */
  adjust(factor: number, offset: number): void;
  /** Stops the running animation where it is; resolves with `{ value }`,
   * the value there. */
  stop(): Promise<{ value: number }>;
  /** The current value (with its offset), read where it moves (the UI
   * thread): settles within a frame. */
  getValue(): Promise<number>;
  /** An offset added to the value (React Native's `setOffset`): bindings
   * see value + offset; `set`, animations and drags move the value. */
  setOffset(offset: number): void;
  /** Adds the offset to the value and makes it 0. */
  flattenOffset(): void;
  /** Moves the value into the offset and makes the value 0 (a drag then
   * starts from where the last one left it). */
  extractOffset(): void;
  /** Animates to `to` over `duration` ms. Resolves with `{ finished }`. */
  timing(to: number, options?: TimingConfig): Promise<{ finished: boolean }>;
  /** Springs to `to`. Resolves with `{ finished }`. */
  spring(to: number, options?: Omit<SpringConfig, "toValue">): Promise<{ finished: boolean }>;
  /** Coasts from `velocity` (units per second) and slows down; within
   * `clamp` it stops at a bound, or bounces back keeping `bounce` (0..1) of
   * its speed. */
  decay(options?: DecayConfig): Promise<{ finished: boolean }>;
  /** Plays `keyframes` (numbers spread evenly, or `{ offset, value, easing }`)
   * as CSS keyframes play: each segment with its easing (CSS `ease` by
   * default), `iterations` times in `direction`. Resolves with `{ finished }`. */
  keyframes(keyframes: KeyframeValue[], options?: KeyframeTiming): Promise<{ finished: boolean }>;
}"#,
        ),
    ),
    (
        "createAnimatedValue",
        Export::Function(animated_value, 1),
        Ts::function(
            "Creates an animated value. Bind it (or nodes derived from it) to style\nproperties (`opacity`, `translate` / `rotate` / `scale`, a `transform` list,\n`backgroundColor`, `borderColor`, a text's `color`), to a scroll position (`scrollValue`) or to drags (`pan`).",
            &["(value?: number): AnimatedValue"],
        ),
    ),
    (
        "createMotion",
        Export::Function(create_motion, 1),
        Ts::function(
            "Creates a motion: an animated value for each channel (`opacity`, `translateX`,\n`translateY`, `rotate`, `rotateX`, `rotateY`, `scale`, `scaleX`, `scaleY`) at rest, bound\nwith `style={motion.style}` (or `opacity` and `transform` spread into a style), and\n`play(motion, options)` to run a preset (`\"shake\"`, `\"fadeInUp\"`, ...) or keyframes of\nyour own on them, natively. `enter` starts the values where that motion starts and\nplays it at once (the options also take its timing: `delay`, `duration`, ..., or a\n`spring` to play it on: each channel then springs from where it is, keeping its velocity\nwhen it interrupts another motion). When the\nuser asks for less motion, motions land where they end without moving, unless\n`ignoreReduceMotion` is set.",
            &["(options?: MotionOptions): Motion"],
        ),
    ),
    (
        "motions",
        Export::Value(motions),
        Ts::value(
            "The ready-made motions as data (`motion.play(\"shake\")` plays `motions.shake`):\nentrances, exits, attention seekers and loops. Spread one to change it:\n`motion.play({ ...motions.fadeInUp, duration: 600 })`.",
            "Readonly<Record<MotionName, MotionPreset>>",
        ),
    ),
    (
        "Animated",
        Export::Value(animated),
        Ts::value(
            "Animations composed natively (React Native's `Animated`): each step\nstarts on the UI thread the moment the previous one ends.",
            "AnimatedModule",
        ),
    ),
    (
        "Easing",
        Export::Value(easing),
        Ts::value(
            "Easing functions (React Native's `Easing`): curves in their \"in\" form,\nturned around with `out` / `inOut`.",
            "EasingModule",
        ),
    ),
    (
        "LayoutAnimation",
        Export::Value(layout_animation),
        Ts::value(
            "Animates the layout changes of the next render natively: frames move,\nnew views fade in, removed views fade out.",
            "LayoutAnimationModule",
        ),
    ),
];

/// `nsh/animated`'s types (with the easing and layout animation types of
/// `nsh_core::js::animation::declarations`).
pub(crate) const TYPES: &str = r#"export type Extrapolation = "extend" | "clamp" | "identity";

/** A decay: coasting from `velocity` (units per second, the current one by
 * default), keeping `deceleration` (0.998) of it each millisecond. */
export interface DecayConfig {
  velocity?: number;
  deceleration?: number;
  /** Bounds the value stays within: it stops at a bound, or bounces back
   * from it with `bounce`. */
  clamp?: [min: number, max: number];
  /** The fraction of its speed it keeps bouncing off a bound (0, the
   * default: it stops there). */
  bounce?: number;
  /** The highest frame rate it needs, in Hz (the screen's highest by
   * default); platforms that can lower their frame rate honor it. */
  frameRate?: number;
}

/** A timing: `duration` ms (300) along `easing` (ease in-out), after
 * `delay` ms. */
export interface TimingConfig {
  duration?: number;
  easing?: Easing;
  delay?: number;
  /** The highest frame rate it needs, in Hz (the screen's highest by
   * default); platforms that can lower their frame rate honor it. */
  frameRate?: number;
}

/** A spring (React Native's `Animated.spring` config). */
export interface SpringConfig {
  toValue: number;
  stiffness?: number;
  damping?: number;
  mass?: number;
  velocity?: number;
  /** The highest frame rate it needs, in Hz (the screen's highest by
   * default); platforms that can lower their frame rate honor it. */
  frameRate?: number;
}

/** Easing functions (React Native's `Easing`). */
export interface EasingModule extends EasingCurves {
  linear: Easing;
  ease: Easing;
  bezier(x1: number, y1: number, x2: number, y2: number): Easing;
  /** CSS `steps(count, position)`: jumps between `count` levels. */
  steps(count: number, position?: StepPosition): EasingSteps;
  in(e: Easing): Easing;
  out(e: Easing): Easing;
  inOut(e: Easing): Easing;
  /** The curve at `count` evenly spaced points from 0 to 1 (both
   * included), computed by the native implementation the animations run:
   * to draw it. */
  sample(easing: Easing, count: number): number[];
}

/** A keyframe of one value: where it is at `offset` (0..1 of an iteration;
 * missing offsets spread evenly, as in the Web Animations API) and the easing
 * of the segment that starts there. Values are numbers, or angles
 * (`"45deg"`, `"0.5turn"`) in degrees. */
export interface Keyframe {
  offset?: number;
  value: number | string;
  easing?: Easing;
}

/** A keyframe, or only its value (spread evenly with the others). */
export type KeyframeValue = number | string | Keyframe;

/** Which way iterations of keyframes play (CSS `animation-direction`). */
export type PlaybackDirection = "normal" | "reverse" | "alternate" | "alternate-reverse";

/** How keyframes play, as CSS animations do. */
export interface KeyframeTiming {
  /** One iteration, in milliseconds (300). */
  duration?: number;
  /** Before the first iteration, in milliseconds. */
  delay?: number;
  /** The curve of each segment without one of its own (CSS `ease`). */
  easing?: Easing;
  /** How many iterations (1), or `"infinite"`. */
  iterations?: number | "infinite";
  /** Which way they play (`"normal"`). */
  direction?: PlaybackDirection;
  /** The highest frame rate they need, in Hz (the screen's highest by
   * default); platforms that can lower their frame rate honor it. */
  frameRate?: number;
}

/** `Animated.keyframes`' config. */
export interface KeyframesConfig extends KeyframeTiming {
  keyframes: KeyframeValue[];
}

/** One frame of several channels, as the Web Animations API writes them:
 * `{ opacity: 0, translateY: 24 }`, with its `offset` and `easing`. */
export type MotionFrame = { [C in MotionChannel]?: number | string } & { offset?: number; easing?: Easing };

/** The spring a motion plays each channel on (`Animated.spring`'s
 * `stiffness`, `damping` and `mass`, with its defaults: 170, 26, 1). */
export type MotionSpring = Pick<SpringConfig, "stiffness" | "damping" | "mass">;

/** A motion of your own: each channel's keyframes (`{ opacity: [0, 1],
 * translateY: [24, 0] }`) or a list of frames (`[{ opacity: 0 }, { opacity: 1
 * }]`), with how they play. */
export interface MotionSpec extends KeyframeTiming {
  keyframes: { [C in MotionChannel]?: KeyframeValue[] } | MotionFrame[];
  /** Plays each channel on this spring instead of through its keyframes:
   * from where it is, keeping its velocity when the motion interrupts
   * another, to where its keyframes end, after `delay`. The first keyframe
   * is where `enter` starts it; `duration`, `easing`, `iterations` and the
   * keyframes between are not used. */
  spring?: MotionSpring;
  /** Plays even when the user asks for less motion. */
  ignoreReduceMotion?: boolean;
}

/** A ready-made motion (`motions.<name>`). */
export interface MotionPreset extends MotionSpec {
  /** What it is for: it brings a view in, takes it out, draws the eye or
   * repeats. */
  kind: "enter" | "exit" | "attention" | "loop";
}

/** Options of `play`: the motion's timing changed, and more. */
export interface MotionPlayOptions extends KeyframeTiming {
  /** Plays each channel on this spring (`MotionSpec`'s `spring`). */
  spring?: MotionSpring;
  /** Plays even when the user asks for less motion. */
  ignoreReduceMotion?: boolean;
}

/** `createMotion`'s options: where channels start, a motion to enter with,
 * and its timing. */
export interface MotionOptions extends MotionPlayOptions {
  /** Where channels start (the others at rest): `{ opacity: 0 }`. */
  initial?: { [C in MotionChannel]?: number };
  /** Starts where this motion starts and plays it at once. */
  enter?: MotionName | MotionSpec;
}

/** A motion's transform: its channels in the order they apply, `scale`
 * folded into `scaleX` and `scaleY`; spread it into a list with steps of
 * your own (`[{ perspective: 800 }, ...motion.transform]` for 3D flips). */
export type MotionTransform = [
  { translateX: AnimatedValue },
  { translateY: AnimatedValue },
  { rotate: AnimatedValue },
  { rotateX: AnimatedValue },
  { rotateY: AnimatedValue },
  { scaleX: AnimatedNode },
  { scaleY: AnimatedNode },
];

/** Animated values for a view's opacity and transform, and motions to play
 * on them (`createMotion`). */
export interface Motion {
  readonly opacity: AnimatedValue;
  readonly translateX: AnimatedValue;
  readonly translateY: AnimatedValue;
  /** Degrees. */
  readonly rotate: AnimatedValue;
  readonly rotateX: AnimatedValue;
  readonly rotateY: AnimatedValue;
  readonly scale: AnimatedValue;
  readonly scaleX: AnimatedValue;
  readonly scaleY: AnimatedValue;
  /** `{ opacity, transform }`: bind it with `style={motion.style}`, or
   * spread it into a style. */
  readonly style: { opacity: AnimatedValue; transform: MotionTransform };
  /** The transform alone, to spread into a list with steps of your own. */
  readonly transform: MotionTransform;
  /** Plays a preset or a motion of your own; a new one interrupts the one
   * playing. Resolves with `{ finished }`: whether it finished. */
  play(motion: MotionName | MotionSpec, options?: MotionPlayOptions): Promise<{ finished: boolean }>;
  /** The same motion as an animation to compose, not started:
   * `Animated.stagger(60, cards.map((m) => m.animation("fadeInUp")), { from:
   * "center" })`. */
  animation(motion: MotionName | MotionSpec, options?: MotionPlayOptions): CompositeAnimation;
  /** Stops it where it is. */
  stop(): void;
  /** Stops it and puts every channel back at rest. */
  reset(): void;
}

/** An animation built with `Animated`: runs natively, steps and all. */
export interface CompositeAnimation {
  /** Runs it (again). Resolves (and calls `callback`) with whether it
   * finished rather than being stopped. */
  start(callback?: (result: { finished: boolean }) => void): Promise<{ finished: boolean }>;
  /** Stops it where it is. */
  stop(): void;
  /** Stops it and puts its values back where they were when it started. */
  reset(): void;
}

/** Animations composed natively (React Native's `Animated`). */
export interface AnimatedModule {
  timing(value: AnimatedValue, config: TimingConfig & { toValue: number }): CompositeAnimation;
  spring(value: AnimatedValue, config: SpringConfig): CompositeAnimation;
  decay(value: AnimatedValue, config?: DecayConfig): CompositeAnimation;
  sequence(list: CompositeAnimation[]): CompositeAnimation;
  parallel(list: CompositeAnimation[], config?: { stopTogether?: boolean }): CompositeAnimation;
  /** The animations all at once, each starting `ms` after the one before,
   * counted from the first, the last, the center item or an index. */
  stagger(ms: number, list: CompositeAnimation[], config?: { from?: "first" | "last" | "center" | number }): CompositeAnimation;
  delay(ms: number): CompositeAnimation;
  loop(animation: CompositeAnimation, config?: { iterations?: number; resetBeforeIteration?: boolean }): CompositeAnimation;
  /** `value` through keyframes, as CSS keyframes play (see `KeyframeTiming`). */
  keyframes(value: AnimatedValue, config: KeyframesConfig): CompositeAnimation;
  add(a: AnimatedNode, b: AnimatedNode | number): AnimatedNode;
  subtract(a: AnimatedNode, b: AnimatedNode | number): AnimatedNode;
  multiply(a: AnimatedNode, b: AnimatedNode | number): AnimatedNode;
  divide(a: AnimatedNode, b: AnimatedNode | number): AnimatedNode;
  modulo(a: AnimatedNode, b: AnimatedNode | number): AnimatedNode;
  diffClamp(a: AnimatedNode, min: number | AnimatedNode, max: number | AnimatedNode, options?: { snap?: boolean }): AnimatedNode;
  /** The values a spring moves through from `from` (0), one per frame at
   * `fps` (60) until it rests: the exact curve the native driver runs. */
  sampleSpring(config: SpringConfig & { from?: number }, fps?: number): number[];
  /** The same for a decay (it starts at `from`, 0 by default). */
  sampleDecay(config: DecayConfig & { from?: number }, fps?: number): number[];
}

/** `LayoutAnimation`. */
export interface LayoutAnimationModule {
  /** Animates the changes of the next commit. `onEnd` runs when done. */
  configureNext(config: LayoutAnimationConfig, onEnd?: () => void): void;
  /** A config with `duration`, the same curve for all three phases. */
  create: (duration: number, type?: LayoutAnimationType, property?: LayoutAnimationProperty) => LayoutAnimationConfig;
  Types: LayoutAnimationTypes;
  Properties: LayoutAnimationProperties;
  Presets: LayoutAnimationPresets;
  easeInEaseOut(onEnd?: () => void): void;
  linear(onEnd?: () => void): void;
  spring(onEnd?: () => void): void;
}
"#;

#[cfg(test)]
mod tests {
    use nsh_core::Op;

    use crate::Host;

    #[test]
    fn failed_node_allocations_publish_nothing() {
        use nsh_core::animation::AnimationOp;
        use rquickjs::qjs;

        let host = Host::new().unwrap();
        host.with_raw(|cx| {
            let a = super::animations(cx);
            let input =
                super::new_value(cx, 0.0).unwrap_or_else(|_| panic!("input allocation failed"));
            let id = a.next_node.get();
            animation_ops(&host);

            // SAFETY: `cx` and its runtime are live; a 1-byte limit forces
            // QuickJS allocations in `new_node` to fail cleanly.
            unsafe {
                let rt = qjs::JS_GetRuntime(cx);
                let check_failed = |val| {
                    let ok = qjs::JS_IsException(val) && qjs::JS_HasException(cx);
                    super::free(cx, qjs::JS_GetException(cx));
                    ok
                };
                qjs::JS_SetMemoryLimit(rt, 1);

                let derived_ok =
                    match super::new_node(cx, false, vec![super::dup(cx, input)], Some(1)) {
                        Ok((obj, _)) => {
                            super::free(cx, obj);
                            false
                        }
                        Err(e) => check_failed(e),
                    };
                let value_ok = check_failed(super::animated_value(
                    cx,
                    super::UNDEFINED,
                    1,
                    &mut super::int(0),
                ));
                let internal_ok = match super::new_value(cx, 0.0) {
                    Ok(obj) => {
                        super::free(cx, obj);
                        false
                    }
                    Err(e) => check_failed(e),
                };
                let node_ok = check_failed(super::animated_node(
                    cx,
                    super::UNDEFINED,
                    0,
                    std::ptr::null_mut(),
                ));

                qjs::JS_SetMemoryLimit(rt, 0);
                super::free(cx, input);
                assert!(derived_ok && value_ok && internal_ok && node_ok);
            }

            assert_eq!(a.next_node.get(), id);
            assert!(
                !animation_ops(&host)
                    .iter()
                    .any(|op| matches!(op, AnimationOp::CreateValue { .. }))
            );
        });
        drop(host);
    }

    #[test]
    fn layout_callback_waits_for_the_last_configured_phase() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { LayoutAnimation } from "nsh";
            const delays = [];
            const original = globalThis.setTimeout;
            globalThis.setTimeout = (_, ms) => delays.push(ms);
            const done = () => {};
            LayoutAnimation.configureNext({
                duration: 100, create: { delay: 300 },
                update: { delay: 400, duration: 500 }, delete: { duration: 800 }
            }, done);
            LayoutAnimation.configureNext({ duration: 300, update: { duration: 50 } }, done);
            LayoutAnimation.configureNext({ duration: 200, delete: { delay: 10 } }, done);
            globalThis.setTimeout = original;
            if (delays.join() !== "900,50,210") throw new Error("layout deadlines: " + delays);
            "#,
        )
        .unwrap();
    }

    #[test]
    fn animations_settle_their_promises_and_callbacks() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { Animated, AnimatedValue } from "nsh";
            import { text } from "nsh:rt";
            const v = new AnimatedValue(0);
            globalThis.log = [];
            v.timing(1, { duration: 10 }).then(({ finished }) => log.push(`timing ${finished}`));
            Animated.sequence([Animated.delay(5), Animated.timing(v, { toValue: 0 })])
                .start((r) => log.push(`callback ${r.finished}`))
                .then(({ finished }) => log.push(`sequence ${finished}`));
            globalThis.report = () => text(log.join("|"));
            globalThis.keep = v;
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let starts: Vec<u32> = ops
            .iter()
            .filter_map(|o| match o {
                Op::Animation(nsh_core::animation::AnimationOp::Start { animation, .. }) => {
                    Some(*animation)
                }
                Op::Animation(nsh_core::animation::AnimationOp::StartComposite {
                    animation,
                    ..
                }) => Some(*animation),
                _ => None,
            })
            .collect();
        assert_eq!(starts, [2, 4], "{ops:?}");
        host.animations_finished(&[
            nsh_core::animation::Finished::new(2, true),
            nsh_core::animation::Finished::new(4, false),
        ]);
        host.eval_script("report.js", "report()").unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let log = ops.iter().find_map(|o| match o {
            Op::CreateText { text, .. } => Some(text.clone()),
            _ => None,
        });
        assert_eq!(
            log.as_deref(),
            // Callbacks run at once, promise reactions after (as in the JS
            // runtime).
            Some("callback false|timing true|sequence false")
        );
    }

    fn animation_ops(host: &Host) -> Vec<nsh_core::animation::AnimationOp> {
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        ops.into_iter()
            .filter_map(|o| match o {
                Op::Animation(op) => Some(op),
                _ => None,
            })
            .collect()
    }

    fn report(host: &Host) -> Option<String> {
        host.eval_script("report.js", "report()").unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        ops.iter().find_map(|o| match o {
            Op::CreateText { text, .. } => Some(text.to_string()),
            _ => None,
        })
    }

    #[test]
    fn animations_take_their_frame_rate() {
        use nsh_core::animation::{AnimationOp as A, Composite};
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { Animated, AnimatedValue, createMotion } from "nsh";
            const v = new AnimatedValue(0);
            v.timing(1, { duration: 400, frameRate: 30 });
            v.spring(0, { frameRate: 60 });
            v.decay({ velocity: 100, frameRate: 24 });
            v.timing(1);
            Animated.sequence([
                Animated.timing(v, { toValue: 1, frameRate: 30 }),
                Animated.delay(100),
                Animated.keyframes(v, { keyframes: [0, 1, 0], frameRate: 20 }),
            ]).start();
            const motion = createMotion();
            motion.play("pulse", { frameRate: 15 });
            globalThis.keep = [v, motion];
            "#,
        )
        .unwrap();
        let ops = animation_ops(&host);
        let drivers: Vec<_> = ops
            .iter()
            .filter_map(|op| match op {
                A::Start { driver, .. } => Some(driver.frame_rate()),
                _ => None,
            })
            .collect();
        assert_eq!(drivers, [Some(30.0), Some(60.0), Some(24.0), None]);
        let composites: Vec<_> = ops
            .iter()
            .filter_map(|op| match op {
                A::StartComposite { spec, .. } => Some(spec),
                _ => None,
            })
            .collect();
        assert_eq!(composites.len(), 2, "{ops:?}");
        // The highest of its steps, the keyframes' 20 under the timing's 30.
        assert_eq!(composites[0].frame_rate(), Some(30.0));
        let Composite::Sequence(steps) = composites[0] else {
            panic!("{:?}", composites[0]);
        };
        assert_eq!(steps[2].frame_rate(), Some(20.0));
        // A motion's options give every channel's steps the rate.
        assert_eq!(composites[1].frame_rate(), Some(15.0));
    }

    #[test]
    fn values_are_read_back_and_offset() {
        use nsh_core::animation::AnimationOp as A;
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { AnimatedValue } from "nsh";
            import { text } from "nsh:rt";
            const v = new AnimatedValue(1);
            globalThis.log = [];
            v.setOffset(5);
            v.extractOffset();
            v.flattenOffset();
            v.adjust(2, -3);
            v.getValue().then((x) => log.push(`value ${x}`));
            v.stop().then(({ value }) => log.push(`stopped ${value}`));
            globalThis.report = () => text(log.join("|"));
            globalThis.keep = v;
            "#,
        )
        .unwrap();
        let ops = animation_ops(&host);
        assert_eq!(
            ops,
            [
                A::CreateValue {
                    node: 2,
                    value: 1.0
                },
                A::SetOffset {
                    node: 2,
                    offset: 5.0
                },
                A::ExtractOffset { node: 2 },
                A::FlattenOffset { node: 2 },
                A::Adjust {
                    node: 2,
                    factor: 2.0,
                    offset: -3.0
                },
                A::Read {
                    node: 2,
                    request: 2
                },
                A::Stop { node: 2 },
                A::Read {
                    node: 2,
                    request: 4
                },
            ]
        );
        host.animations_finished(&[
            nsh_core::animation::Finished {
                animation: 2,
                finished: true,
                value: Some(6.0),
            },
            nsh_core::animation::Finished {
                animation: 4,
                finished: true,
                value: Some(6.5),
            },
        ]);
        assert_eq!(report(&host).as_deref(), Some("value 6|stopped 6.5"));
    }

    #[test]
    fn identical_derived_nodes_are_one_node() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { AnimatedValue } from "nsh";
            import { text } from "nsh:rt";
            const v = new AnimatedValue(0);
            const config = { inputRange: [0, 1], outputRange: ["red", "blue"] };
            // As a canvas drawing again would.
            globalThis.keep = [
                v,
                v.interpolate(config),
                v.interpolate({ ...config }),
                v.interpolate({ inputRange: [0, 1], outputRange: ["red", "green"] }),
                v.mul(2),
                v.mul(2),
                v.mul(-0),
                v.mul(0),
            ];
            globalThis.report = () => {
                const [, a, b, c, d, e, f, g] = keep;
                return text([a === b, a !== c, d === e, f === g, d !== f].join(","));
            };
            "#,
        )
        .unwrap();
        let ops = animation_ops(&host);
        let created = ops
            .iter()
            .filter(|o| {
                matches!(
                    o,
                    nsh_core::animation::AnimationOp::CreateInterpolate { .. }
                        | nsh_core::animation::AnimationOp::CreateMath { .. }
                )
            })
            .count();
        assert_eq!(created, 4, "{ops:?}");
        assert_eq!(report(&host).as_deref(), Some("true,true,true,true,true"));
        // Once collected, deriving it again makes a new node.
        host.eval_script(
            "drop.js",
            "keep = [keep[0]]; globalThis.again = () => keep[0].mul(2);",
        )
        .unwrap();
        host.collect_garbage();
        let released = animation_ops(&host);
        assert!(
            released.contains(&nsh_core::animation::AnimationOp::Release { node: 8 }),
            "{released:?}"
        );
        host.eval_script("again.js", "keep.push(again())").unwrap();
        let ops = animation_ops(&host);
        assert!(
            matches!(ops[..], [nsh_core::animation::AnimationOp::CreateMath { node, .. }] if node > 8),
            "{ops:?}"
        );
    }

    #[test]
    fn an_endless_loop_does_not_keep_its_values() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { Animated, AnimatedValue } from "nsh";
            globalThis.v = new AnimatedValue(0);
            Animated.loop(Animated.timing(v, { toValue: 1 })).start();
            "#,
        )
        .unwrap();
        let ops = animation_ops(&host);
        assert!(
            ops.iter()
                .any(|o| matches!(o, nsh_core::animation::AnimationOp::StartComposite { .. })),
            "{ops:?}"
        );
        // Its component goes: nothing holds the value but the running loop.
        host.eval_script("drop.js", "v = undefined").unwrap();
        host.collect_garbage();
        let ops = animation_ops(&host);
        // The graph stops a loop whose value is released.
        assert!(
            ops.contains(&nsh_core::animation::AnimationOp::Release { node: 2 }),
            "{ops:?}"
        );
    }

    #[test]
    fn a_diff_clamp_takes_animated_bounds() {
        use nsh_core::animation::{AnimationOp as A, Operand};
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { AnimatedValue } from "nsh";
            import { text } from "nsh:rt";
            const drag = new AnimatedValue(0);
            const max = new AnimatedValue(100);
            const a = drag.diffClamp(0, max);
            globalThis.report = () => text(String(a === drag.diffClamp(0, max)));
            globalThis.keep = [drag, max, a];
            "#,
        )
        .unwrap();
        let bounds: Vec<(Operand, Operand)> = animation_ops(&host)
            .into_iter()
            .filter_map(|o| match o {
                A::CreateDiffClamp { min, max, .. } => Some((min, max)),
                _ => None,
            })
            .collect();
        // Its upper bound is the node made right before it.
        assert!(
            matches!(bounds[..], [(Operand::Const(0.0), Operand::Node(_))]),
            "{bounds:?}"
        );
        assert_eq!(report(&host).as_deref(), Some("true"));
    }

    #[test]
    fn a_diff_clamp_asks_to_snap() {
        use nsh_core::animation::AnimationOp as A;
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { Animated, AnimatedValue } from "nsh";
            import { text } from "nsh:rt";
            const scroll = new AnimatedValue(0);
            const plain = scroll.diffClamp(0, 56);
            const snapping = scroll.diffClamp(0, 56, { snap: true });
            globalThis.report = () =>
                text([
                    plain === snapping,
                    Animated.diffClamp(scroll, 0, 56, { snap: true }) === snapping,
                    scroll.diffClamp(0, 56, { snap: false }) === plain,
                ].join(","));
            globalThis.keep = [scroll, plain, snapping];
            "#,
        )
        .unwrap();
        let snaps: Vec<bool> = animation_ops(&host)
            .into_iter()
            .filter_map(|o| match o {
                A::CreateDiffClamp { snap, .. } => Some(snap),
                _ => None,
            })
            .collect();
        assert_eq!(snaps, [false, true]);
        // Equal ones share a node; a snapping one is not a plain one.
        assert_eq!(report(&host).as_deref(), Some("false,true,true"));
    }

    #[test]
    fn curves_are_sampled_natively() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { Animated, Easing } from "nsh";
            import { text } from "nsh:rt";
            const quad = Easing.sample(Easing.quad, 3);
            const spring = Animated.sampleSpring({ toValue: 1, from: 0, damping: 40 });
            const decay = Animated.sampleDecay({ velocity: 1000, clamp: [0, 100] }, 120);
            globalThis.report = () =>
                text([
                    quad.join(" "),
                    spring[0],
                    spring[spring.length - 1],
                    spring.some((x) => x > 1),
                    decay[decay.length - 1],
                    Easing.sample(Easing.linear, 0).length,
                ].join(","));
            "#,
        )
        .unwrap();
        animation_ops(&host);
        assert_eq!(report(&host).as_deref(), Some("0 0.25 1,0,1,false,100,0"));
    }

    #[test]
    fn keyframes_and_motions_become_native_trees() {
        use nsh_core::animation::{AnimationOp as A, Composite, Driver};
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { Animated, AnimatedValue, Easing, createMotion, motions } from "nsh";
            import { text } from "nsh:rt";
            const v = new AnimatedValue(0);
            v.keyframes([0, { value: 10, offset: 0.25, easing: Easing.steps(2) }, 0], { duration: 400 });
            const m = createMotion({ enter: "fadeInUp", delay: 100 });
            m.play({ keyframes: [{ rotate: "0deg" }, { rotate: "0.5turn" }], iterations: "infinite" });
            const staggered = Animated.stagger(10, [0, 1, 2].map(() => Animated.timing(v, { toValue: 1 })), { from: "center" });
            globalThis.report = () =>
                text([
                    Easing.sample(Easing.steps(2), 3).join(" "),
                    motions.shake.kind,
                    motions.fadeInUp.keyframes.translateY[0].value,
                    m.style.transform.length,
                    m.style.opacity === m.opacity,
                    typeof m.play,
                ].join(","));
            globalThis.keep = [v, m, staggered];
            "#,
        )
        .unwrap();
        let ops = animation_ops(&host);
        let composites: Vec<&Composite> = ops
            .iter()
            .filter_map(|o| match o {
                A::StartComposite { spec, .. } => Some(spec),
                _ => None,
            })
            .collect();
        assert_eq!(composites.len(), 3, "{ops:?}");
        // The keyframes: a jump to 0, 0 -> 10 over 100 ms, then back in
        // steps (a keyframe's easing shapes the segment starting there).
        let Composite::Sequence(steps) = composites[0] else {
            panic!("{:?}", composites[0])
        };
        assert!(matches!(
            steps[1],
            Composite::Run {
                driver: Driver::Timing {
                    to: 10.0,
                    duration_ms: 100.0,
                    ..
                },
                ..
            }
        ));
        assert!(matches!(
            steps[2],
            Composite::Run {
                driver: Driver::Timing {
                    to: 0.0,
                    duration_ms: 300.0,
                    easing: nsh_core::animation::Easing::Steps(2, _),
                    ..
                },
                ..
            }
        ));
        // The motion's values start where `fadeInUp` starts.
        let created: Vec<f32> = ops
            .iter()
            .filter_map(|o| match o {
                A::CreateValue { value, .. } => Some(*value),
                _ => None,
            })
            .collect();
        // The separate keyframes value, two entrance channels, then rotate.
        assert_eq!(created, [0.0, 0.0, 24.0, 0.0]);
        assert!(!ops.iter().any(|o| matches!(o, A::CreateMath { .. })));
        // Its enter: two tracks holding their first keyframe through the
        // delay; the play: one endless track in degrees.
        let Composite::Parallel { children, .. } = composites[1] else {
            panic!("{:?}", composites[1])
        };
        assert_eq!(children.len(), 2);
        assert!(matches!(&children[0], Composite::Sequence(s) if s[1] == Composite::Delay(100.0)));
        let Composite::Parallel { children, .. } = composites[2] else {
            panic!("{:?}", composites[2])
        };
        let Composite::Loop {
            child,
            iterations: None,
            ..
        } = &children[0]
        else {
            panic!("{children:?}")
        };
        assert!(matches!(
            &**child,
            Composite::Sequence(s) if matches!(s[1], Composite::Run { driver: Driver::Timing { to: 180.0, .. }, .. })
        ));
        assert_eq!(
            report(&host).as_deref(),
            Some("0 0.5 1,attention,24,7,true,function")
        );
    }

    #[test]
    fn values_take_numbers_as_they_are() {
        use nsh_core::animation::AnimationOp as A;
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { AnimatedValue } from "nsh";
            import { text } from "nsh:rt";
            const v = new AnimatedValue(0);
            globalThis.log = [];
            const attempt = (f) => {
                try {
                    f();
                    log.push("sent");
                } catch (e) {
                    log.push(`${e.name}: ${e.message}`);
                }
            };
            v.set(2.5);
            v.set(-0);
            v.set(NaN);
            v.setOffset(3);
            attempt(() => v.set("5"));
            attempt(() => v.set());
            attempt(() => v.set(5n));
            attempt(() => v.set({ valueOf: () => (log.push("converted"), 5) }));
            attempt(() => v.setOffset(null));
            attempt(() => v.set.call({}, 1));
            globalThis.report = () => text(log.join("|"));
            globalThis.keep = v;
            "#,
        )
        .unwrap();
        let ops = animation_ops(&host);
        // Numbers go as they are, -0 and NaN too; nothing else is sent, and
        // nothing is converted.
        assert!(
            matches!(
                ops[..],
                [
                    A::CreateValue { node: 2, value: 0.0 },
                    A::Set { node: 2, value: a },
                    A::Set { node: 2, value: b },
                    A::Set { node: 2, value: c },
                    A::SetOffset { node: 2, offset: 3.0 },
                ] if a == 2.5 && b == 0.0 && b.is_sign_negative() && c.is_nan()
            ),
            "{ops:?}"
        );
        let mut expected = vec!["TypeError: nsh/animated: expected a number"; 5];
        expected.push("TypeError: not an animated node");
        assert_eq!(report(&host), Some(expected.join("|")));
    }

    #[test]
    fn drivers_that_do_not_decode_reject() {
        use nsh_core::animation::{AnimationOp as A, Driver};
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { AnimatedValue } from "nsh";
            import { text } from "nsh:rt";
            const v = new AnimatedValue(0);
            globalThis.log = [];
            const caught = (e) => log.push(`${e.name}: ${e.message}`);
            v.decay({ velocity: 1, clamp: [0] }).catch(caught);
            v.timing(1, { duration: "1s" }).catch(caught);
            v.spring(1, { damping: 10 });
            globalThis.report = () => text(log.join("|"));
            globalThis.keep = v;
            "#,
        )
        .unwrap();
        let ops = animation_ops(&host);
        // The failed starts took their ids; only the spring is sent.
        assert!(
            matches!(
                ops[..],
                [
                    A::CreateValue { node: 2, .. },
                    A::Start {
                        node: 2,
                        animation: 6,
                        driver: Driver::Spring {
                            to: 1.0,
                            damping: 10.0,
                            ..
                        },
                    },
                ]
            ),
            "{ops:?}"
        );
        let log = report(&host).unwrap();
        let (decay, timing) = log.split_once('|').unwrap();
        // What the decoder threw, and a `TypeError` for what it could not read.
        assert_eq!(decay, "TypeError: decay: `clamp` must be [min, max]");
        assert!(
            timing.starts_with("TypeError: nsh/animated: Error converting from js"),
            "{timing}"
        );
    }

    #[test]
    fn a_motion_allocates_only_the_channels_read_or_played() {
        use nsh_core::animation::AnimationOp as A;
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { createMotion } from "nsh";
            const initial = { opacity: 0.25, rotate: 60 };
            globalThis.m = createMotion({ initial });
            initial.opacity = 0.75;
            m.stop();
            if (m.transform.length !== 7 || Object.keys(m.style).join() !== "opacity,transform") throw Error("style");
            "#,
        ).unwrap();
        assert!(animation_ops(&host).is_empty());
        host.eval_script(
            "read.js",
            "if (m.style.opacity !== m.opacity) throw Error('opacity')",
        )
        .unwrap();
        assert_eq!(
            animation_ops(&host),
            [A::CreateValue {
                node: 2,
                value: 0.25
            }]
        );
        host.eval_script("reset.js", "m.stop(); m.reset(); m.rotate;")
            .unwrap();
        assert_eq!(
            animation_ops(&host),
            [
                A::Stop { node: 2 },
                A::Set {
                    node: 2,
                    value: 1.0
                },
                A::CreateValue {
                    node: 4,
                    value: 0.0
                },
            ]
        );
        host.eval_script("play.js", "m.play('fadeInUp')").unwrap();
        let ops = animation_ops(&host);
        assert!(
            matches!(
                &ops[..],
                [
                    A::CreateValue {
                        node: 6,
                        value: 0.0
                    },
                    A::StartComposite { .. },
                    ..
                ]
            ),
            "{ops:?}"
        );
        host.eval_script(
            "repeat.js",
            "m.play('fadeInUp'); m.transform[1].translateY;",
        )
        .unwrap();
        assert!(
            !animation_ops(&host)
                .iter()
                .any(|o| matches!(o, A::CreateValue { .. } | A::CreateMath { .. }))
        );
    }

    #[test]
    fn a_motion_keeps_its_channels_in_a_group_until_the_group_is_collected() {
        use nsh_core::animation::AnimationOp as A;
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { Animated, createMotion } from "nsh";
            const spec = { keyframes: { translateY: [0, 1] } };
            globalThis.group = Animated.parallel([createMotion({ initial: { scale: 2 } }).animation(spec)]);
            spec.keyframes = { scale: [2, 1] };
            "#,
        ).unwrap();
        host.collect_garbage();
        assert!(
            !animation_ops(&host)
                .iter()
                .any(|o| matches!(o, A::CreateValue { .. } | A::CreateMath { .. }))
        );
        host.eval_script("start.js", "group.start()").unwrap();
        host.collect_garbage();
        let ops = animation_ops(&host);
        assert!(
            matches!(
                &ops[..],
                [
                    A::CreateValue {
                        node: 2,
                        value: 2.0
                    },
                    A::StartComposite { .. }
                ]
            ),
            "{ops:?}"
        );
        host.eval_script("drop.js", "group = null").unwrap();
        host.collect_garbage();
        assert!(animation_ops(&host).contains(&A::Release { node: 2 }));
    }

    #[test]
    fn reading_one_motion_scale_axis_materializes_only_its_product() {
        use nsh_core::animation::{AnimationOp as A, MathOp, Operand};
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { createMotion } from "nsh";
            const m = createMotion({ initial: { scale: 2, scaleX: 3 } });
            const x = m.style.transform[5].scaleX;
            if (x !== m.transform[5].scaleX || x !== m.scale.mul(m.scaleX)) throw Error("product");
            m.style.opacity = m.scale;
            m.transform[1].translateY = m.scaleX;
            if (m.style.opacity !== m.scale || m.style.transform[1].translateY !== m.scaleX) throw Error("override");
            globalThis.keep = x;
            "#,
        )
        .unwrap();
        host.collect_garbage();
        assert_eq!(
            animation_ops(&host),
            [
                A::CreateValue {
                    node: 2,
                    value: 2.0
                },
                A::CreateValue {
                    node: 4,
                    value: 3.0
                },
                A::CreateMath {
                    node: 6,
                    op: MathOp::Mul,
                    a: Operand::Node(2),
                    b: Operand::Node(4)
                }
            ]
        );
    }

    #[test]
    fn composites_and_motions_stop_and_reset() {
        use nsh_core::animation::{AnimationOp as A, MotionChannel};
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { Animated, AnimatedValue, createMotion } from "nsh";
            import { element, prop } from "nsh:rt";
            const v = new AnimatedValue(0);
            const run = Animated.timing(v, { toValue: 1 });
            run.start();
            run.stop();
            run.reset();
            globalThis.m = createMotion();
            // Binding every step also reads the two scale products.
            globalThis.view = element("view");
            prop(view, "style", m.style);
            globalThis.keep = [v, run];
            "#,
        )
        .unwrap();
        let ops = animation_ops(&host);
        assert!(
            matches!(
                ops[..4],
                [
                    A::CreateValue { node: 2, .. },
                    A::StartComposite {
                        animation: 2,
                        key: 2,
                        ..
                    },
                    A::StopAnimation { animation: 2 },
                    A::ResetComposite { key: 2 },
                ]
            ),
            "{ops:?}"
        );
        assert_eq!(
            ops.iter()
                .filter(|o| matches!(o, A::CreateMath { .. }))
                .count(),
            2
        );
        // The motion's channels, at rest.
        let channels: Vec<(u32, f32)> = ops[4..]
            .iter()
            .filter_map(|o| match *o {
                A::CreateValue { node, value } => Some((node, value)),
                _ => None,
            })
            .collect();
        assert_eq!(
            channels.iter().map(|&(_, v)| v).collect::<Vec<_>>(),
            MotionChannel::ALL.map(MotionChannel::identity)
        );
        host.eval_script("stop.js", "m.stop()").unwrap();
        assert_eq!(
            animation_ops(&host),
            channels
                .iter()
                .map(|&(node, _)| A::Stop { node })
                .collect::<Vec<_>>()
        );
        host.eval_script("reset.js", "m.reset()").unwrap();
        assert_eq!(
            animation_ops(&host),
            channels
                .iter()
                .map(|&(node, value)| A::Set { node, value })
                .collect::<Vec<_>>()
        );
    }

    /// Release microbenchmark of a value's own operations from JS (`set`,
    /// `setOffset`, `flattenOffset`), and of the JS array round trip `set`'s
    /// op took before it was made directly (`cargo test --release -p nsh-js --lib
    /// bench_value_ops -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn bench_value_ops() {
        use std::time::{Duration, Instant};

        use nsh_core::{animation::AnimationOp, js::protocol::ANIMATION_SET};
        use rquickjs::{Context, Ctx, Runtime, Value, qjs};

        const N: usize = 10_000;
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { AnimatedValue } from "nsh";
            const v = new AnimatedValue(0);
            globalThis.keep = v;
            globalThis.sets = (n) => { for (let i = 0; i < n; i++) v.set(i); };
            globalThis.offsets = (n) => { for (let i = 0; i < n; i++) v.setOffset(i); };
            globalThis.flattens = (n) => { for (let i = 0; i < n; i++) v.flattenOffset(); };
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        for name in ["sets", "offsets", "flattens"] {
            let script = format!("{name}({N})");
            let mut best = Duration::MAX;
            for _ in 0..20 {
                ops.clear();
                let t = Instant::now();
                host.eval_script("bench.js", &script).unwrap();
                best = best.min(t.elapsed());
                ops.extend(host.take_ops().ops);
                assert!(ops.len() >= N, "{}", ops.len());
            }
            eprintln!(
                "{name}({N}) from JS: best {best:?}, {:.1} ns each",
                best.as_nanos() as f64 / N as f64
            );
        }

        // The round trip alone: `set`'s values in a JS array, read back as
        // the decoder read them, against the direct read.
        let rt = Runtime::new().unwrap();
        let context = Context::full(&rt).unwrap();
        context.with(|js| {
            let cx = js.as_raw().as_ptr();
            let (mut encoded, mut direct) = (Duration::MAX, Duration::MAX);
            for _ in 0..20 {
                let t = Instant::now();
                for i in 0..N {
                    let mut values = vec![
                        super::int(ANIMATION_SET),
                        super::int(2),
                        qjs::JS_NewFloat64(i as f64),
                    ];
                    // SAFETY: the array takes the values; a context
                    // reference for the reads, as the decoder had.
                    let (js_cx, array) = unsafe {
                        let array =
                            qjs::JS_NewArrayFrom(cx, values.len() as _, values.as_mut_ptr());
                        let js_cx = Ctx::from_raw(std::ptr::NonNull::new_unchecked(cx));
                        (js_cx.clone(), Value::from_raw(js_cx, array))
                    };
                    let array = array.as_array().unwrap();
                    let read = |at: usize| array.get::<Value>(at).unwrap();
                    std::hint::black_box(read(0).as_int());
                    let node = read(1).as_int().unwrap() as u32;
                    let value = read(2).as_number().unwrap() as f32;
                    std::hint::black_box(AnimationOp::Set { node, value });
                    drop(js_cx);
                }
                encoded = encoded.min(t.elapsed());
                let t = Instant::now();
                for i in 0..N {
                    let value = super::number(cx, qjs::JS_NewFloat64(i as f64)).unwrap_or(0.0);
                    std::hint::black_box(AnimationOp::Set { node: 2, value });
                }
                direct = direct.min(t.elapsed());
            }
            eprintln!("set's op x{N}: encoded and decoded {encoded:?}, made directly {direct:?}");
        });
    }
}
