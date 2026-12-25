//! Touches and the gesture responder system, and `PanResponder`
//! (`nsh/gesture`), in Rust as it runs on every touch move.
//!
//! Native views whose node has a touch or responder handler listen to
//! touches (`onTouch`); their touches (and those on views inside them)
//! arrive with the path of listening views from the target outwards.
//! Handlers then run as in React Native: touch handlers capture inwards and
//! bubble outwards, and the responder is negotiated with the
//! `…ShouldSetResponder` handlers, which also get the gesture since the
//! first finger went down (`gestureState`, as `PanResponder`'s). A view with
//! `panActivation` is not asked: it becomes the responder when the platform
//! activates its pan (`TouchEvent::activated`).

use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_int},
};

use nsh_core::{
    Command, NodeId, Op, TouchEvent, TouchPhase, TouchPoint, decl, element::PanGesture,
    keymap::Modifiers,
};
use rquickjs::qjs;
use rustc_hash::FxHashMap;

use crate::{
    dom, host,
    modules::{Export, Item, Ts},
    reactive::{self, arg},
};

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;

/// The touch and responder props: name, handler type and documentation
/// (the declarations of `TouchProps`).
pub(crate) const TOUCH_PROPS: [(&str, &str, &str); 20] = [
    (
        "onTouchStart",
        decl!("(e: GestureResponderEvent) => void"),
        "",
    ),
    (
        "onTouchMove",
        decl!("(e: GestureResponderEvent) => void"),
        "",
    ),
    (
        "onTouchEnd",
        decl!("(e: GestureResponderEvent) => void"),
        "",
    ),
    (
        "onTouchCancel",
        decl!("(e: GestureResponderEvent) => void"),
        "",
    ),
    (
        "onTouchStartCapture",
        decl!("(e: GestureResponderEvent) => void"),
        "",
    ),
    (
        "onTouchMoveCapture",
        decl!("(e: GestureResponderEvent) => void"),
        "",
    ),
    (
        "onTouchEndCapture",
        decl!("(e: GestureResponderEvent) => void"),
        "",
    ),
    (
        "onTouchCancelCapture",
        decl!("(e: GestureResponderEvent) => void"),
        "",
    ),
    (
        "onStartShouldSetResponder",
        decl!("(e: GestureResponderEvent, gestureState: ResponderGestureState) => boolean"),
        decl!("Become the responder when a finger goes down (asked from the target outwards)."),
    ),
    (
        "onMoveShouldSetResponder",
        decl!("(e: GestureResponderEvent, gestureState: ResponderGestureState) => boolean"),
        decl!(
            "Become the responder when a finger moves (`gestureState`: the gesture since the first finger went down, e.g. `Math.abs(g.dx) > 10`)."
        ),
    ),
    (
        "onStartShouldSetResponderCapture",
        decl!("(e: GestureResponderEvent, gestureState: ResponderGestureState) => boolean"),
        decl!("As above, asked from the outside in, before the bubbling ones."),
    ),
    (
        "onMoveShouldSetResponderCapture",
        decl!("(e: GestureResponderEvent, gestureState: ResponderGestureState) => boolean"),
        "",
    ),
    (
        "onResponderGrant",
        decl!("(e: GestureResponderEvent) => boolean | void"),
        decl!(
            "This view is the responder now. Return true to keep native scroll views and pans around it (a sheet's swipe to close) from taking the touches."
        ),
    ),
    (
        "onResponderReject",
        decl!("(e: GestureResponderEvent) => void"),
        decl!("Another view is the responder and would not let go."),
    ),
    (
        "onResponderStart",
        decl!("(e: GestureResponderEvent) => void"),
        "",
    ),
    (
        "onResponderMove",
        decl!("(e: GestureResponderEvent) => void"),
        "",
    ),
    (
        "onResponderEnd",
        decl!("(e: GestureResponderEvent) => void"),
        "",
    ),
    (
        "onResponderRelease",
        decl!("(e: GestureResponderEvent) => void"),
        decl!("The last finger lifted."),
    ),
    (
        "onResponderTerminate",
        decl!("(e: GestureResponderEvent) => void"),
        decl!("Another view (or a native gesture) took the touches."),
    ),
    (
        "onResponderTerminationRequest",
        decl!("(e: GestureResponderEvent) => boolean"),
        decl!("Another view wants the touches: return false to keep them (default true)."),
    ),
];

/// The index of touch prop `name`.
pub(crate) fn touch_prop(name: &str) -> Option<u8> {
    TOUCH_PROPS
        .iter()
        .position(|p| p.0 == name)
        .map(|i| i as u8)
}

fn index(name: &str) -> u8 {
    touch_prop(name).expect("a touch prop")
}

/// The touches' part of a context's state.
#[derive(Default)]
pub(crate) struct Touches {
    /// Listening views around each finger, innermost first.
    paths: RefCell<FxHashMap<u32, Vec<NodeId>>>,
    responder: Cell<Option<NodeId>>,
    last_point: RefCell<Option<(TouchPoint, f64, Modifiers)>>,
    /// How many grants there were: tells a responder from one granted
    /// after it (by a dispatch that a handler re-entered), even the same view.
    grants: Cell<u32>,
    /// `PanResponder` gesture state ids.
    pan_states: Cell<u32>,
    /// The gesture since the first finger went down, for the negotiation.
    gesture: Cell<PanGesture>,
    /// Prototype shared by touch event objects (`stopPropagation` method and
    /// `nativeEvent` getter returning `this`), owned until `free_all`.
    event_proto: Cell<Option<JsValue>>,
}

impl Touches {
    /// Frees the values the touch system holds (the state is unregistered).
    pub(crate) fn free_all(&mut self, raw: *mut JsContext) {
        if let Some(proto) = self.event_proto.take() {
            // SAFETY: owned prototype; no JS runs from here on.
            unsafe { qjs::JS_FreeValue(raw, proto) };
        }
    }
}

fn touches<'a>(cx: *mut JsContext) -> &'a Touches {
    // SAFETY: a projection of the state's field, by shared reference.
    unsafe { &(*crate::state::state(cx)).touches }
}

fn number(v: f64) -> JsValue {
    qjs::JS_NewFloat64(v)
}

fn set(cx: *mut JsContext, obj: JsValue, key: &CStr, v: JsValue) {
    // SAFETY: the object takes `v`.
    unsafe { qjs::JS_SetPropertyStr(cx, obj, key.as_ptr(), v) };
}

/// `set` that reports a failed set: `Err(JS_EXCEPTION)` with the exception
/// pending. `v` is taken either way.
fn try_set(cx: *mut JsContext, obj: JsValue, key: &CStr, v: JsValue) -> Result<(), JsValue> {
    // SAFETY: `obj` is a live value of `cx` and `key` is NUL-terminated;
    // QuickJS takes `v`, freeing it when the set fails.
    if unsafe { qjs::JS_SetPropertyStr(cx, obj, key.as_ptr(), v) } < 0 {
        Err(qjs::JS_EXCEPTION)
    } else {
        Ok(())
    }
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

fn get_number(cx: *mut JsContext, obj: JsValue, key: &CStr) -> f64 {
    let v = get(cx, obj, key);
    let mut n = 0f64;
    // SAFETY: converting and freeing a value got.
    unsafe {
        qjs::JS_ToFloat64(cx, &mut n, v);
        qjs::JS_FreeValue(cx, v);
    }
    n
}

fn free(cx: *mut JsContext, v: JsValue) {
    // SAFETY: an owned value.
    unsafe { qjs::JS_FreeValue(cx, v) };
}

/// The pointer fields of `p` on `o` (`pointerType`, `pressure`, `tiltX`,
/// `tiltY`, `eraser`, `barrel`, `coalesced`).
fn set_pointer(cx: *mut JsContext, o: JsValue, p: &TouchPoint) {
    let name = p.pointer_type.name();
    // SAFETY: a new string the object takes.
    let kind = unsafe { qjs::JS_NewStringLen(cx, name.as_ptr().cast(), name.len() as _) };
    set(cx, o, c"pointerType", kind);
    set(cx, o, c"pressure", number(p.pressure as f64));
    set(cx, o, c"tiltX", number(p.tilt_x as f64));
    set(cx, o, c"tiltY", number(p.tilt_y as f64));
    let flag = |v: bool| if v { qjs::JS_TRUE } else { qjs::JS_FALSE };
    set(cx, o, c"eraser", flag(p.eraser));
    set(cx, o, c"barrel", flag(p.barrel));
    let samples = p
        .coalesced
        .iter()
        .map(|c| {
            // SAFETY: a new object.
            let s = unsafe { qjs::JS_NewObject(cx) };
            set(cx, s, c"pageX", number(c.page.x.0 as f64));
            set(cx, s, c"pageY", number(c.page.y.0 as f64));
            set(cx, s, c"locationX", number(c.location.x.0 as f64));
            set(cx, s, c"locationY", number(c.location.y.0 as f64));
            set(cx, s, c"pressure", number(c.pressure as f64));
            set(cx, s, c"tiltX", number(c.tilt_x as f64));
            set(cx, s, c"tiltY", number(c.tilt_y as f64));
            set(cx, s, c"timestamp", number(c.timestamp));
            s
        })
        .collect();
    set(cx, o, c"coalesced", array(cx, samples));
}

/// A touch point as JS sees it.
fn point(cx: *mut JsContext, p: &TouchPoint, timestamp: f64) -> JsValue {
    // SAFETY: a new object.
    let o = unsafe { qjs::JS_NewObject(cx) };
    set(cx, o, c"identifier", number(p.id as f64));
    set(cx, o, c"target", number(p.target as f64));
    set(cx, o, c"pageX", number(p.page.x.0 as f64));
    set(cx, o, c"pageY", number(p.page.y.0 as f64));
    set(cx, o, c"locationX", number(p.location.x.0 as f64));
    set(cx, o, c"locationY", number(p.location.y.0 as f64));
    set(cx, o, c"timestamp", number(timestamp));
    set_pointer(cx, o, p);
    o
}

/// `Modifiers` as a press event's (`{ control, alt, shift, platform, altGraph }`,
/// the fields of [`host::modifier_fields`]); `Err(JS_EXCEPTION)` with the
/// exception pending when it could not be built.
fn modifiers_object(cx: *mut JsContext, m: &Modifiers) -> Result<JsValue, JsValue> {
    // SAFETY: a new object of `cx`, owned here.
    let o = unsafe { qjs::JS_NewObject(cx) };
    // SAFETY: an inline tag check.
    if unsafe { qjs::JS_IsException(o) } {
        return Err(o);
    }
    for (key, value) in host::modifier_fields(m) {
        let flag = if value { qjs::JS_TRUE } else { qjs::JS_FALSE };
        if let Err(err) = try_set(cx, o, key, flag) {
            free(cx, o);
            return Err(err);
        }
    }
    Ok(o)
}

fn array(cx: *mut JsContext, mut values: Vec<JsValue>) -> JsValue {
    // SAFETY: the array takes the values.
    unsafe { qjs::JS_NewArrayFrom(cx, values.len() as c_int, values.as_mut_ptr()) }
}

/// `e.stopPropagation()`.
unsafe extern "C" fn stop_propagation(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    set(cx, this, c"stopped", qjs::JS_TRUE);
    UNDEFINED
}

/// `e.nativeEvent` getter: returns `this` without creating a strong self-cycle.
unsafe extern "C" fn native_event_getter(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    // SAFETY: returns an owned reference to the receiver.
    unsafe { qjs::JS_DupValue(cx, this) }
}

/// Cached prototype shared by touch event objects: defines `stopPropagation`
/// once per context and exposes `nativeEvent` as a getter returning `this` so
/// touch events are freed immediately by reference counting with no cycle GC.
fn event_proto(cx: *mut JsContext) -> Result<JsValue, JsValue> {
    let t = touches(cx);
    if let Some(proto) = t.event_proto.get() {
        return Ok(proto);
    }
    // SAFETY: a new prototype object owned by `Touches` until `free_all`.
    unsafe {
        let proto = qjs::JS_NewObject(cx);
        if qjs::JS_IsException(proto) {
            return Err(proto);
        }
        let stop = reactive::new_function(cx, c"stopPropagation", stop_propagation, 0);
        if qjs::JS_IsException(stop) {
            free(cx, proto);
            return Err(stop);
        }
        if let Err(err) = try_set(cx, proto, c"stopPropagation", stop) {
            free(cx, proto);
            return Err(err);
        }
        let get = reactive::new_function(cx, c"nativeEvent", native_event_getter, 0);
        if qjs::JS_IsException(get) {
            free(cx, proto);
            return Err(get);
        }
        let atom = qjs::JS_NewAtom(cx, c"nativeEvent".as_ptr());
        if atom == qjs::JS_ATOM_NULL {
            free(cx, get);
            free(cx, proto);
            return Err(qjs::JS_EXCEPTION);
        }
        let defined = qjs::JS_DefinePropertyGetSet(
            cx,
            proto,
            atom,
            get,
            UNDEFINED,
            (qjs::JS_PROP_CONFIGURABLE | qjs::JS_PROP_ENUMERABLE) as c_int,
        );
        qjs::JS_FreeAtom(cx, atom);
        if defined < 0 {
            free(cx, proto);
            return Err(qjs::JS_EXCEPTION);
        }
        t.event_proto.set(Some(proto));
        Ok(proto)
    }
}

/// The event handlers get: about `about`, with `touches` down and
/// `changed`; `Err(JS_EXCEPTION)` with the exception pending when its
/// modifiers could not be set.
fn event(
    cx: *mut JsContext,
    about: &TouchPoint,
    touches: &[&TouchPoint],
    changed: &[&TouchPoint],
    timestamp: f64,
    modifiers: &Modifiers,
) -> Result<JsValue, JsValue> {
    let proto = event_proto(cx)?;
    // SAFETY: a new object inheriting `stopPropagation` and `nativeEvent`.
    let e = unsafe { qjs::JS_NewObjectProto(cx, proto) };
    // SAFETY: an inline tag check.
    if unsafe { qjs::JS_IsException(e) } {
        return Err(e);
    }
    set(cx, e, c"identifier", number(about.id as f64));
    set(cx, e, c"locationX", number(about.location.x.0 as f64));
    set(cx, e, c"locationY", number(about.location.y.0 as f64));
    set(cx, e, c"pageX", number(about.page.x.0 as f64));
    set(cx, e, c"pageY", number(about.page.y.0 as f64));
    set(cx, e, c"target", number(about.target as f64));
    set(cx, e, c"timestamp", number(timestamp));
    set_pointer(cx, e, about);
    if let Err(err) = modifiers_object(cx, modifiers).and_then(|m| try_set(cx, e, c"modifiers", m))
    {
        free(cx, e);
        return Err(err);
    }
    let list = |ps: &[&TouchPoint]| array(cx, ps.iter().map(|p| point(cx, p, timestamp)).collect());
    set(cx, e, c"touches", list(touches));
    set(cx, e, c"changedTouches", list(changed));
    set(cx, e, c"stopped", qjs::JS_FALSE);
    Ok(e)
}

fn stopped(cx: *mut JsContext, e: JsValue) -> bool {
    let v = get(cx, e, c"stopped");
    // SAFETY: an inline check of a value got, then freed.
    let s = unsafe { qjs::JS_ToBool(cx, v) == 1 };
    free(cx, v);
    s
}

/// Calls node `id`'s handler `prop` with `e`; its result (owned).
fn call(cx: *mut JsContext, id: NodeId, prop: u8, e: JsValue) -> Result<JsValue, JsValue> {
    call_with(cx, id, prop, &mut [e])
}

/// Calls node `id`'s handler `prop` with `args` (borrowed); its result
/// (owned).
fn call_with(
    cx: *mut JsContext,
    id: NodeId,
    prop: u8,
    args: &mut [JsValue],
) -> Result<JsValue, JsValue> {
    let Some(f) = dom::touch_handler(cx, id, prop) else {
        return Ok(UNDEFINED);
    };
    // SAFETY: an owned function, called then freed.
    let r = unsafe { qjs::JS_Call(cx, f, UNDEFINED, args.len() as c_int, args.as_mut_ptr()) };
    free(cx, f);
    // SAFETY: an inline tag check.
    if unsafe { qjs::JS_IsException(r) } {
        // A listener made under an error boundary fails into it.
        if dom::catch_listener_failure(cx, id) {
            return Ok(UNDEFINED);
        }
        Err(r)
    } else {
        Ok(r)
    }
}

/// Calls `prop` with `args` and tells whether it returned `true`.
fn asks(cx: *mut JsContext, id: NodeId, prop: u8, args: &mut [JsValue]) -> Result<bool, JsValue> {
    let r = call_with(cx, id, prop, args)?;
    // SAFETY: an inline check of an owned value.
    let yes = unsafe { qjs::JS_IsBool(r) && qjs::JS_VALUE_GET_BOOL(r) };
    free(cx, r);
    Ok(yes)
}

fn run(cx: *mut JsContext, id: NodeId, prop: u8, e: JsValue) -> Result<(), JsValue> {
    call(cx, id, prop, e).map(|r| free(cx, r))
}

/// `name` on `path` (innermost first): capture outside in, then bubble.
fn two_phase(cx: *mut JsContext, path: &[NodeId], name: &str, e: JsValue) -> Result<(), JsValue> {
    let capture = index(&format!("{name}Capture"));
    let bubble = index(name);
    for &id in path.iter().rev() {
        if stopped(cx, e) {
            return Ok(());
        }
        run(cx, id, capture, e)?;
    }
    for &id in path {
        if stopped(cx, e) {
            return Ok(());
        }
        run(cx, id, bubble, e)?;
    }
    Ok(())
}

fn command(cx: *mut JsContext, id: NodeId, command: Command) -> Result<(), JsValue> {
    dom::push_op(cx, Op::Command { id, command })
}

/// A responder and its grant ([`Touches::grants`]).
type Grant = (NodeId, u32);

fn current_grant(t: &Touches) -> Option<Grant> {
    t.responder.get().map(|r| (r, t.grants.get()))
}

/// Makes `id` the responder; `granted` becomes its grant, before any handler
/// runs (one may throw or re-enter).
fn grant(
    cx: *mut JsContext,
    id: NodeId,
    e: JsValue,
    granted: &mut Option<Grant>,
) -> Result<(), JsValue> {
    let t = touches(cx);
    t.responder.set(Some(id));
    t.grants.set(t.grants.get().wrapping_add(1));
    *granted = current_grant(t);
    let block = asks(cx, id, index("onResponderGrant"), &mut [e])?;
    // A nested dispatch may already have released or replaced this grant.
    if current_grant(t) == *granted {
        command(cx, id, Command::SetJsResponder { block })?;
    }
    Ok(())
}

fn release(cx: *mut JsContext) -> Result<(), JsValue> {
    let t = touches(cx);
    if t.responder.take().is_some() {
        command(cx, 1, Command::ClearJsResponder)?;
    }
    Ok(())
}

pub(crate) fn on_removed(cx: *mut JsContext, subtree: NodeId, notify: bool) -> Result<(), JsValue> {
    let t = touches(cx);
    if t.responder.get().is_none() && t.paths.borrow().is_empty() {
        return Ok(());
    }
    let removed = |id| dom::is_ancestor_of(cx, subtree, id);
    for path in t.paths.borrow_mut().values_mut() {
        path.retain(|&id| !removed(id));
    }
    let Some(id) = t.responder.get().filter(|&id| removed(id)) else {
        return Ok(());
    };
    if !notify {
        release_after_throw(cx);
        return Ok(());
    }
    let last = t.last_point.borrow().clone();
    release(cx)?;
    let Some((point, timestamp, modifiers)) = last else {
        return Ok(());
    };
    let e = event(cx, &point, &[], &[&point], timestamp, &modifiers)?;
    let result = run(cx, id, index("onResponderTerminate"), e);
    free(cx, e);
    result
}

/// [`release`] after a handler threw: what it threw stays the pending
/// exception (the release's own, past the op limit, is dropped for it).
fn release_after_throw(cx: *mut JsContext) {
    // SAFETY: takes the pending exception (owned), thrown again below.
    let thrown = unsafe { qjs::JS_GetException(cx) };
    if release(cx).is_err() {
        // SAFETY: takes the release's own exception (owned) to free it.
        free(cx, unsafe { qjs::JS_GetException(cx) });
    }
    // SAFETY: the context takes `thrown` back as the pending exception.
    unsafe { qjs::JS_Throw(cx, thrown) };
}

/// The negotiation's `gestureState` (owned): the gesture since the first
/// finger went down.
fn gesture_state(cx: *mut JsContext) -> JsValue {
    let g = touches(cx).gesture.get();
    // SAFETY: a new object taking its fields.
    let o = unsafe { qjs::JS_NewObject(cx) };
    for (k, v) in [
        (c"moveX", g.position.x.0),
        (c"moveY", g.position.y.0),
        (c"x0", g.origin.x.0),
        (c"y0", g.origin.y.0),
        (c"dx", g.delta.x.0),
        (c"dy", g.delta.y.0),
        (c"vx", g.vx),
        (c"vy", g.vy),
    ] {
        set(cx, o, k, number(v as f64));
    }
    set(
        cx,
        o,
        c"numberActiveTouches",
        number(g.active_touches as f64),
    );
    o
}

/// Asks `path` whether a view wants to become the responder (`kind`:
/// `onStartShouldSetResponder` or `onMoveShouldSetResponder`), from the
/// views around both the target and the current responder, the responder
/// itself and views waiting for their pan excluded.
fn negotiate(
    cx: *mut JsContext,
    kind: &str,
    path: &[NodeId],
    e: JsValue,
    granted: &mut Option<Grant>,
) -> Result<(), JsValue> {
    let responder = touches(cx).responder.get();
    let mut from = 0;
    if let Some(r) = responder {
        while from < path.len() && !dom::is_ancestor_of(cx, path[from], r) {
            from += 1;
        }
        if path.get(from) == Some(&r) {
            from += 1;
        }
    }
    let capture = index(&format!("{kind}Capture"));
    let bubble = index(kind);
    let asked = &path[from.min(path.len())..];
    // Made for the first handler asked.
    let mut gs = UNDEFINED;
    let mut ask = |id: NodeId, prop: u8| -> Result<bool, JsValue> {
        if dom::pan_gated(cx, id) || !dom::touch_handler_exists(cx, id, prop) {
            return Ok(false);
        }
        // SAFETY: an inline tag check.
        if unsafe { qjs::JS_IsUndefined(gs) } {
            gs = gesture_state(cx);
        }
        asks(cx, id, prop, &mut [e, gs])
    };
    let mut wanting = None;
    let mut result = Ok(());
    for &id in asked.iter().rev() {
        match ask(id, capture) {
            Ok(false) => {}
            Ok(true) => {
                wanting = Some(id);
                break;
            }
            Err(x) => {
                result = Err(x);
                break;
            }
        }
    }
    if wanting.is_none() && result.is_ok() {
        for &id in asked {
            match ask(id, bubble) {
                Ok(false) => {}
                Ok(true) => {
                    wanting = Some(id);
                    break;
                }
                Err(x) => {
                    result = Err(x);
                    break;
                }
            }
        }
    }
    free(cx, gs);
    result?;
    match wanting {
        Some(wanting) if Some(wanting) != responder => take_over(cx, wanting, e, granted),
        _ => Ok(()),
    }
}

/// View `wanting` wants the touches: it becomes the responder unless the
/// current one refuses to let go (`granted`: as [`grant`]).
fn take_over(
    cx: *mut JsContext,
    wanting: NodeId,
    e: JsValue,
    granted: &mut Option<Grant>,
) -> Result<(), JsValue> {
    if let Some(r) = touches(cx).responder.get() {
        let request = index("onResponderTerminationRequest");
        if dom::touch_handler_exists(cx, r, request) {
            let r_ok = call(cx, r, request, e)?;
            // SAFETY: an inline check of an owned value.
            let refused = unsafe { qjs::JS_IsBool(r_ok) && !qjs::JS_VALUE_GET_BOOL(r_ok) };
            free(cx, r_ok);
            if refused {
                return run(cx, wanting, index("onResponderReject"), e);
            }
        }
        if current_grant(touches(cx)) != *granted {
            return Ok(());
        }
        release(cx)?;
        run(cx, r, index("onResponderTerminate"), e)?;
    }
    grant(cx, wanting, e, granted)
}

/// Delivers a touch event to the JS handlers along its path.
pub(crate) fn dispatch(cx: *mut JsContext, touch: &TouchEvent) -> Result<(), JsValue> {
    let t = touches(cx);
    let phase = touch.phase;
    for p in &touch.points {
        if phase == TouchPhase::Start && p.changed {
            let path: Vec<NodeId> = p
                .path
                .iter()
                .copied()
                .filter(|&id| dom::listens_to_touches(cx, id))
                .collect();
            t.paths.borrow_mut().insert(p.id, path);
        }
    }
    let lifted = matches!(phase, TouchPhase::End | TouchPhase::Cancel);
    let mut gesture = t.gesture.get();
    match phase {
        // The gesture starts with the first fingers: no other was down
        // (two landing together come in one event).
        TouchPhase::Start if touch.points.iter().all(|p| p.changed) => {
            gesture = PanGesture::begin(touch)
        }
        TouchPhase::Start | TouchPhase::Move => gesture.update(touch),
        TouchPhase::End | TouchPhase::Cancel => {}
    }
    t.gesture.set(gesture);
    let down: Vec<&TouchPoint> = touch
        .points
        .iter()
        .filter(|p| !lifted || !p.changed)
        .collect();
    let changed: Vec<&TouchPoint> = touch.points.iter().filter(|p| p.changed).collect();
    let Some(about) = changed.first().copied() else {
        return Ok(());
    };
    // An unmount can re-enter from the grant itself. The point survives
    // dispatch, but the path and already delivered samples do not.
    *t.last_point.borrow_mut() = Some((
        TouchPoint {
            path: Vec::new(),
            coalesced: Vec::new(),
            ..*about
        },
        touch.timestamp,
        touch.modifiers,
    ));
    let path = t.paths.borrow().get(&about.id).cloned().unwrap_or_default();
    let e = event(
        cx,
        about,
        &down,
        &changed,
        touch.timestamp,
        &touch.modifiers,
    );
    // The last finger lifted or the touches were cancelled: the gesture
    // ends, and with it the responder (one finger of several lifting ends
    // nothing).
    let terminal = phase == TouchPhase::Cancel || (phase == TouchPhase::End && down.is_empty());
    // This dispatch's responder: the one it found, or the one it granted.
    let mut ours = current_grant(t);
    let result = (|| -> Result<(), JsValue> {
        // An event that could not be built fails like a throwing handler:
        // the lifted touches' paths and a terminal responder are still
        // cleaned up below.
        let e = e?;
        let raw = match phase {
            TouchPhase::Start => "onTouchStart",
            TouchPhase::Move => "onTouchMove",
            TouchPhase::End => "onTouchEnd",
            TouchPhase::Cancel => "onTouchCancel",
        };
        two_phase(cx, &path, raw, e)?;
        // A raw handler may have removed the responder. Negotiating on
        // the old path would immediately grant it again.
        if current_grant(t) != ours {
            return Ok(());
        }
        set(cx, e, c"stopped", qjs::JS_FALSE);
        // A pan the platform activated: its view takes the touches.
        if let Some(id) = touch.activated
            && dom::pan_gated(cx, id)
            && dom::listens_to_touches(cx, id)
            && touches(cx).responder.get() != Some(id)
        {
            take_over(cx, id, e, &mut ours)?;
        }
        match phase {
            TouchPhase::Start => negotiate(cx, "onStartShouldSetResponder", &path, e, &mut ours)?,
            TouchPhase::Move => negotiate(cx, "onMoveShouldSetResponder", &path, e, &mut ours)?,
            _ => {}
        }
        if let Some(r) = touches(cx).responder.get() {
            if phase == TouchPhase::Cancel {
                release(cx)?;
                run(cx, r, index("onResponderTerminate"), e)?;
            } else {
                let handler = match phase {
                    TouchPhase::Start => "onResponderStart",
                    TouchPhase::Move => "onResponderMove",
                    _ => "onResponderEnd",
                };
                run(cx, r, index(handler), e)?;
                if terminal && current_grant(t) == ours {
                    release(cx)?;
                    run(cx, r, index("onResponderRelease"), e)?;
                }
            }
        }
        Ok(())
    })();
    if let Ok(e) = e {
        free(cx, e);
    }
    if lifted {
        let mut paths = touches(cx).paths.borrow_mut();
        for p in &changed {
            paths.remove(&p.id);
        }
    }
    // A handler threw before the gesture's responder was released
    // (`onTouchEnd`, `onResponderEnd`, `onResponderTerminate`...): it is
    // released all the same, or it would keep the next gestures' touches
    // and native scroll views blocked. Not one granted since by a dispatch
    // a handler re-entered: that gesture goes on.
    if terminal && result.is_err() && ours.is_some() && current_grant(t) == ours {
        release_after_throw(cx);
    }
    result
}

// --- PanResponder -----------------------------------------------------------------

/// The pan handlers, by magic.
const PAN_HANDLERS: [&CStr; 12] = [
    c"onStartShouldSetResponderCapture",
    c"onStartShouldSetResponder",
    c"onMoveShouldSetResponderCapture",
    c"onMoveShouldSetResponder",
    c"onResponderGrant",
    c"onResponderReject",
    c"onResponderStart",
    c"onResponderMove",
    c"onResponderEnd",
    c"onResponderRelease",
    c"onResponderTerminate",
    c"onResponderTerminationRequest",
];

/// `PanResponder.create(config)`: `{ panHandlers }` tracking a pan's
/// gesture state (`dx`, `vx`, ...) across the responder's events.
unsafe extern "C" fn pan_create(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let config = arg(argc, argv, 0);
    let t = touches(cx);
    let id = t.pan_states.get() + 1;
    t.pan_states.set(id);
    // SAFETY: new objects; the handlers keep dups of `data`.
    unsafe {
        let gs = qjs::JS_NewObject(cx);
        set(cx, gs, c"stateID", number(id as f64));
        for key in [
            c"moveX",
            c"moveY",
            c"x0",
            c"y0",
            c"dx",
            c"dy",
            c"vx",
            c"vy",
            c"numberActiveTouches",
        ] {
            set(cx, gs, key, number(0.0));
        }
        // The centroid, time and touch count of the last update.
        let last = qjs::JS_NewObject(cx);
        let handlers = qjs::JS_NewObject(cx);
        for (magic, name) in PAN_HANDLERS.iter().enumerate() {
            let mut data = [config, gs, last];
            let f = qjs::JS_NewCFunctionData(
                cx,
                Some(pan_handler),
                1,
                magic as c_int,
                3,
                data.as_mut_ptr(),
            );
            set(cx, handlers, name, f);
        }
        free(cx, gs);
        free(cx, last);
        let r = qjs::JS_NewObject(cx);
        set(cx, r, c"panHandlers", handlers);
        r
    }
}

/// The centroid of `e.touches`; `None` (an exception pending) when the
/// array's length throws or is longer than [`dom::MAX_ARRAY_ITEMS`] (the
/// app may call the handlers with an event of its own).
fn centroid(cx: *mut JsContext, e: JsValue) -> Option<(f64, f64, usize)> {
    let list = get(cx, e, c"touches");
    let mut len = 0;
    let (mut x, mut y) = (0.0, 0.0);
    // SAFETY: reads of live values, freed after.
    unsafe {
        if qjs::JS_IsArray(list) {
            // Read natively: a sparse array is as long as it says.
            let Some(n) = dom::checked_len(cx, list) else {
                qjs::JS_FreeValue(cx, list);
                return None;
            };
            len = n;
            for i in 0..len {
                let p = qjs::JS_GetPropertyUint32(cx, list, i);
                x += get_number(cx, p, c"pageX");
                y += get_number(cx, p, c"pageY");
                qjs::JS_FreeValue(cx, p);
            }
        }
        qjs::JS_FreeValue(cx, list);
    }
    let n = f64::from(len.max(1));
    Some((x / n, y / n, len as usize))
}

fn remember(cx: *mut JsContext, last: JsValue, x: f64, y: f64, time: f64, count: usize) {
    set(cx, last, c"x", number(x));
    set(cx, last, c"y", number(y));
    set(cx, last, c"t", number(time));
    set(cx, last, c"n", number(count as f64));
}

/// A grant or a first finger: the gesture starts here; `None` (an
/// exception pending) as [`centroid`].
fn reset(cx: *mut JsContext, gs: JsValue, last: JsValue, e: JsValue) -> Option<()> {
    let (x, y, n) = centroid(cx, e)?;
    for (k, v) in [
        (c"moveX", x),
        (c"moveY", y),
        (c"x0", x),
        (c"y0", y),
        (c"dx", 0.0),
        (c"dy", 0.0),
        (c"vx", 0.0),
        (c"vy", 0.0),
    ] {
        set(cx, gs, k, number(v));
    }
    set(cx, gs, c"numberActiveTouches", number(n as f64));
    remember(cx, last, x, y, get_number(cx, e, c"timestamp"), n);
    Some(())
}

/// Moves the gesture to `e`'s touches (a finger going down or up makes
/// the centroid jump, which is no movement); `None` (an exception
/// pending) as [`centroid`].
fn update(cx: *mut JsContext, gs: JsValue, last: JsValue, e: JsValue) -> Option<()> {
    let time = get_number(cx, e, c"timestamp");
    let (lx, ly, lt, ln) = (
        get_number(cx, last, c"x"),
        get_number(cx, last, c"y"),
        get_number(cx, last, c"t"),
        get_number(cx, last, c"n") as usize,
    );
    let (x, y, n) = centroid(cx, e)?;
    if time == lt && n == ln {
        return Some(());
    }
    set(cx, gs, c"numberActiveTouches", number(n as f64));
    if n == 0 {
        // The last finger lifted: no centroid is left to follow, so the
        // gesture ends where the fingers were (the release reads it).
        remember(cx, last, lx, ly, time, 0);
        return Some(());
    }
    if n == ln {
        // Timestamps are milliseconds, velocities per second.
        let dt = (time - lt).max(1.0) / 1000.0;
        set(cx, gs, c"dx", number(get_number(cx, gs, c"dx") + x - lx));
        set(cx, gs, c"dy", number(get_number(cx, gs, c"dy") + y - ly));
        // Smoothed over a few samples.
        set(
            cx,
            gs,
            c"vx",
            number(get_number(cx, gs, c"vx") * 0.3 + (x - lx) / dt * 0.7),
        );
        set(
            cx,
            gs,
            c"vy",
            number(get_number(cx, gs, c"vy") * 0.3 + (y - ly) / dt * 0.7),
        );
    }
    set(cx, gs, c"moveX", number(x));
    set(cx, gs, c"moveY", number(y));
    remember(cx, last, x, y, time, n);
    Some(())
}

/// Calls the config's `name(e, gs)`; `None` when it has none.
fn callback(
    cx: *mut JsContext,
    config: JsValue,
    name: &CStr,
    e: JsValue,
    gs: JsValue,
) -> Option<JsValue> {
    let f = get(cx, config, name);
    // SAFETY: an inline check; the call's arguments are borrowed.
    unsafe {
        if !qjs::JS_IsFunction(cx, f) {
            qjs::JS_FreeValue(cx, f);
            return None;
        }
        let mut args = [e, gs];
        let r = qjs::JS_Call(cx, f, UNDEFINED, 2, args.as_mut_ptr());
        qjs::JS_FreeValue(cx, f);
        Some(r)
    }
}

/// The config's answer, or `default` without a callback.
fn answer(r: Option<JsValue>, default: bool) -> JsValue {
    match r {
        Some(v) => v,
        None => {
            if default {
                qjs::JS_TRUE
            } else {
                qjs::JS_FALSE
            }
        }
    }
}

fn next_state(cx: *mut JsContext, gs: JsValue) {
    let t = touches(cx);
    let id = t.pan_states.get() + 1;
    t.pan_states.set(id);
    set(cx, gs, c"stateID", number(id as f64));
}

unsafe extern "C" fn pan_handler(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: three data values (`pan_create`).
    let (config, gs, last) = unsafe { (*data, *data.add(1), *data.add(2)) };
    let e = arg(argc, argv, 0);
    let ignore = |r: Option<JsValue>| match r {
        Some(v) => v,
        None => UNDEFINED,
    };
    match magic {
        // onStartShouldSetResponderCapture
        0 => {
            let Some((_, _, n)) = centroid(cx, e) else {
                return qjs::JS_EXCEPTION;
            };
            if n == 1 && reset(cx, gs, last, e).is_none() {
                return qjs::JS_EXCEPTION;
            }
            set(cx, gs, c"numberActiveTouches", number(n as f64));
            let r = callback(cx, config, c"onStartShouldSetPanResponderCapture", e, gs);
            answer(r, false)
        }
        1 => answer(
            callback(cx, config, c"onStartShouldSetPanResponder", e, gs),
            false,
        ),
        2 => {
            if update(cx, gs, last, e).is_none() {
                return qjs::JS_EXCEPTION;
            }
            answer(
                callback(cx, config, c"onMoveShouldSetPanResponderCapture", e, gs),
                false,
            )
        }
        3 => {
            if update(cx, gs, last, e).is_none() {
                return qjs::JS_EXCEPTION;
            }
            answer(
                callback(cx, config, c"onMoveShouldSetPanResponder", e, gs),
                false,
            )
        }
        // onResponderGrant: the gesture starts at the grant.
        4 => {
            if reset(cx, gs, last, e).is_none() {
                return qjs::JS_EXCEPTION;
            }
            if let Some(r) = callback(cx, config, c"onPanResponderGrant", e, gs) {
                // SAFETY: an inline tag check.
                if unsafe { qjs::JS_IsException(r) } {
                    return r;
                }
                free(cx, r);
            }
            answer(
                callback(cx, config, c"onShouldBlockNativeResponder", e, gs),
                true,
            )
        }
        5 => ignore(callback(cx, config, c"onPanResponderReject", e, gs)),
        6..=8 => {
            if update(cx, gs, last, e).is_none() {
                return qjs::JS_EXCEPTION;
            }
            let name = match magic {
                6 => c"onPanResponderStart",
                7 => c"onPanResponderMove",
                _ => c"onPanResponderEnd",
            };
            ignore(callback(cx, config, name, e, gs))
        }
        9 | 10 => {
            let name = if magic == 9 {
                c"onPanResponderRelease"
            } else {
                c"onPanResponderTerminate"
            };
            let r = ignore(callback(cx, config, name, e, gs));
            next_state(cx, gs);
            r
        }
        _ => answer(
            callback(cx, config, c"onPanResponderTerminationRequest", e, gs),
            true,
        ),
    }
}

fn pan_responder(cx: *mut JsContext) -> JsValue {
    // SAFETY: a new object taking the function.
    let o = unsafe { qjs::JS_NewObject(cx) };
    set(
        cx,
        o,
        c"create",
        reactive::new_function(cx, c"create", pan_create, 1),
    );
    o
}

/// `nsh/gesture`.
pub(crate) const GESTURE_EXPORTS: &[Item] = &[(
    "PanResponder",
    Export::Value(pan_responder),
    Ts::value(
        "Pan gestures on top of the responder system (React Native's\n`PanResponder`).",
        "{ create(config: PanResponderCallbacks): PanResponderInstance }",
    ),
)];

/// The touch events' types (part of every element's props: `types.d.ts`).
pub(crate) const TOUCH_TYPES: &str = r#"/** A finger of a touch event (points). */
export interface TouchPoint {
  /** Identifies the finger while it is down. */
  identifier: number;
  /** Position in the view the finger went down on (`target`). */
  locationX: number;
  locationY: number;
  /** Position in the surface. */
  pageX: number;
  pageY: number;
  /** Id of the view the finger went down on. */
  target: number;
  /** Milliseconds. */
  timestamp: number;
  /** What touches: `"touch"` (a finger), `"pen"` or `"mouse"`. */
  pointerType: PointerType;
  /** How hard it presses, 0 to 1 (`PointerEvent.pressure`): 0.5 while down
   * and 0 once lifted on a device without pressure. */
  pressure: number;
  /** A pen's tilt in degrees, -90 to 90 (`PointerEvent.tiltX` / `tiltY`);
   * 0 when the device does not report it. */
  tiltX: number;
  tiltY: number;
  /** A pen used with its eraser end (`pointerType` stays `"pen"`). */
  eraser: boolean;
  /** A pen's barrel (side) button is held. */
  barrel: boolean;
  /** The samples the platform merged into this event, oldest first, as
   * `PointerEvent.getCoalescedEvents()` without the last one (this point):
   * a pen moves at 120-240 Hz, and a slow frame only gets its latest
   * position. Draw them before this point for a smooth stroke. Empty when
   * nothing was merged. */
  coalesced: CoalescedSample[];
}

/** A pointer sample merged into a `TouchPoint` (points). */
export interface CoalescedSample {
  pageX: number;
  pageY: number;
  locationX: number;
  locationY: number;
  pressure: number;
  tiltX: number;
  tiltY: number;
  /** When the device took it, in milliseconds (the clock of `timestamp`). */
  timestamp: number;
}

/** A touch or responder event: the finger it is about, the fingers down
 * and those that changed (React Native's `nativeEvent`, which it also is). */
export interface GestureResponderEvent extends TouchPoint {
  touches: TouchPoint[];
  changedTouches: TouchPoint[];
  nativeEvent: GestureResponderEvent;
  /** The modifier keys held when the finger (or mouse button) went down,
   * as `PressEvent`'s: an Alt-drag or a Shift-click reads them in the
   * responder grant. On every target the touch events and the responder
   * grant come before the same press's `onPressDown` (which waits ~130 ms
   * in a scroll view, as the touch may start a scroll). */
  modifiers: Modifiers;
  /** Touch handlers (`onTouchStart`…): views further out do not see it. */
  stopPropagation(): void;
}

/** A gesture followed through touch events: the fingers' centroid, how far
 * it moved and how fast (React Native's `PanResponderGestureState`). The
 * `…ShouldSetResponder` handlers get it since the first finger went down. */
export interface ResponderGestureState {
  /** Latest position of the touches' centroid (surface points). */
  moveX: number;
  moveY: number;
  /** Where the centroid was when the gesture began. */
  x0: number;
  y0: number;
  /** Distance moved since then. */
  dx: number;
  dy: number;
  /** Velocity (points per second). */
  vx: number;
  vy: number;
  numberActiveTouches: number;
}
"#;

/// `nsh/gesture`'s types.
pub(crate) const GESTURE_TYPES: &str = r#"/** The state of a pan gesture (React Native's `PanResponderGestureState`):
 * since the grant once the view is the responder. */
export interface PanResponderGestureState extends ResponderGestureState {
  stateID: number;
}

/** A `PanResponder.create` callback. */
export type PanHandler<R = void> = (e: GestureResponderEvent, gestureState: PanResponderGestureState) => R;

/** `PanResponder.create` callbacks. */
export interface PanResponderCallbacks {
  onStartShouldSetPanResponder?: PanHandler<boolean>;
  onStartShouldSetPanResponderCapture?: PanHandler<boolean>;
  onMoveShouldSetPanResponder?: PanHandler<boolean>;
  onMoveShouldSetPanResponderCapture?: PanHandler<boolean>;
  onPanResponderGrant?: PanHandler;
  onPanResponderReject?: PanHandler;
  onPanResponderStart?: PanHandler;
  onPanResponderMove?: PanHandler;
  onPanResponderEnd?: PanHandler;
  onPanResponderRelease?: PanHandler;
  onPanResponderTerminate?: PanHandler;
  onPanResponderTerminationRequest?: PanHandler<boolean>;
  /** Keep native scroll views and pans around it from taking the touches (default true). */
  onShouldBlockNativeResponder?: PanHandler<boolean>;
}

/** What `PanResponder.create` returns: spread `panHandlers` on a view. */
export interface PanResponderInstance {
  panHandlers: TouchProps;
}
"#;

#[cfg(test)]
mod tests {
    use nsh_core::{
        EventKind, EventPayload, Op, TouchEvent, TouchPhase, TouchPoint,
        geometry::{point, px},
    };

    use crate::Host;

    fn touch(phase: TouchPhase, x: f32, y: f32, t: f64) -> EventPayload {
        EventPayload::Touch(Box::new(TouchEvent {
            phase,
            timestamp: t,
            modifiers: Default::default(),
            activated: None,
            points: vec![TouchPoint {
                id: 1,
                target: 4,
                path: vec![4, 2],
                page: point(px(x), px(y)),
                location: point(px(x), px(y)),
                changed: true,
                pointer_type: nsh_core::PointerType::Touch,
                pressure: 0.5,
                tilt_x: 0.0,
                tilt_y: 0.0,
                coalesced: Vec::new(),
                eraser: false,
                barrel: false,
            }],
        }))
    }

    #[test]
    fn touches_capture_bubble_and_a_pan_responder_tracks_the_gesture() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element, append, spread } from "nsh:rt";
            import { PanResponder } from "nsh";
            const log = [];
            globalThis.log = log;
            const outer = element("view");
            const inner = element("view");
            append(outer, inner);
            spread(outer, {
                onTouchStartCapture: () => log.push("outer capture"),
                onTouchStart: () => log.push("outer bubble"),
            });
            const pan = PanResponder.create({
                onStartShouldSetPanResponder: () => true,
                onPanResponderGrant: () => log.push("grant"),
                onPanResponderMove: (e, g) => log.push(`move ${g.dx},${g.dy}`),
                onPanResponderRelease: (e, g) => log.push(`release ${g.dx}`),
            });
            spread(inner, { ...pan.panHandlers, onTouchStart: () => log.push("inner bubble") });
            globalThis.keep = outer;
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let listens: Vec<_> = ops
            .iter()
            .filter(|o| {
                matches!(
                    o,
                    Op::Listen {
                        event: EventKind::Touch,
                        enabled: true,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(listens.len(), 2, "both views listen: {ops:?}");
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::Start, 10.0, 10.0, 0.0),
        );
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::Move, 30.0, 15.0, 16.0),
        );
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::End, 30.0, 15.0, 32.0),
        );
        host.eval_source(r#"import { text } from "nsh:rt"; text(globalThis.log.join("|"));"#)
            .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let log = ops
            .iter()
            .find_map(|o| match o {
                Op::CreateText { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            log,
            "outer capture|inner bubble|outer bubble|grant|move 20,5|release 20"
        );
        // The grant blocks native scroll views (the default), the release
        // lets go.
        assert!(ops.iter().any(|o| matches!(
            o,
            Op::Command {
                id: 4,
                command: nsh_core::Command::SetJsResponder { block: true }
            }
        )));
        assert!(ops.iter().any(|o| matches!(
            o,
            Op::Command {
                id: 1,
                command: nsh_core::Command::ClearJsResponder
            }
        )));
    }

    #[test]
    fn a_pan_responder_keeps_where_the_last_touch_lifted() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element, append, spread } from "nsh:rt";
            import { PanResponder } from "nsh";
            const log = [];
            globalThis.log = log;
            const outer = element("view");
            const inner = element("view");
            append(outer, inner);
            const state = (g) => [g.moveX, g.moveY, g.dx, g.dy, Math.round(g.vx * 100) / 100, Math.round(g.vy * 100) / 100, g.numberActiveTouches].join(",");
            const pan = PanResponder.create({
                onStartShouldSetPanResponder: () => true,
                onPanResponderEnd: (e, g) => log.push(`end ${state(g)}`),
                onPanResponderRelease: (e, g) => log.push(`release ${state(g)}`),
            });
            spread(inner, pan.panHandlers);
            globalThis.keep = outer;
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::Start, 10.0, 20.0, 0.0),
        );
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::Move, 60.0, 80.0, 16.0),
        );
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::End, 60.0, 80.0, 32.0),
        );
        host.eval_source(r#"import { text } from "nsh:rt"; text(globalThis.log.join("|"));"#)
            .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let log = ops
            .iter()
            .find_map(|o| match o {
                Op::CreateText { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            log, "end 60,80,50,60,2187.5,2625,0|release 60,80,50,60,2187.5,2625,0",
            "the end and the release read where the finger was"
        );
    }

    /// A touch event with fingers `(id, x, y, changed)` on view 4.
    fn positioned(phase: TouchPhase, fingers: &[(u32, f32, f32, bool)], t: f64) -> EventPayload {
        let EventPayload::Touch(mut e) = touch(phase, 10.0, 10.0, t) else {
            unreachable!()
        };
        let first = e.points.remove(0);
        e.points = fingers
            .iter()
            .map(|&(id, x, y, changed)| TouchPoint {
                id,
                page: point(px(x), px(y)),
                location: point(px(x), px(y)),
                changed,
                ..first.clone()
            })
            .collect();
        EventPayload::Touch(e)
    }

    #[test]
    fn a_pan_responder_keeps_the_last_finger_after_others_lift() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element, append, spread } from "nsh:rt";
            import { PanResponder } from "nsh";
            const log = [];
            globalThis.log = log;
            const outer = element("view");
            const inner = element("view");
            append(outer, inner);
            const state = (g) => [g.moveX, g.moveY, g.dx, g.dy,
                Math.round(g.vx * 100) / 100, Math.round(g.vy * 100) / 100,
                g.numberActiveTouches].join(",");
            const pan = PanResponder.create({
                onStartShouldSetPanResponder: () => true,
                onPanResponderEnd: (e, g) => log.push(`end ${state(g)}`),
                onPanResponderRelease: (e, g) => log.push(`release ${state(g)}`),
            });
            spread(inner, pan.panHandlers);
            globalThis.keep = outer;
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let send = |phase, fingers: &[(u32, f32, f32, bool)], t| {
            host.dispatch_event(4, EventKind::Touch, &positioned(phase, fingers, t));
        };
        send(TouchPhase::Start, &[(1, 10.0, 20.0, true)], 0.0);
        send(
            TouchPhase::Start,
            &[(1, 10.0, 20.0, false), (2, 110.0, 140.0, true)],
            128.0,
        );
        send(
            TouchPhase::Move,
            &[(1, 20.0, 30.0, true), (2, 120.0, 150.0, false)],
            256.0,
        );
        send(
            TouchPhase::End,
            &[(1, 20.0, 30.0, false), (2, 120.0, 150.0, true)],
            384.0,
        );
        send(TouchPhase::Move, &[(1, 50.0, 70.0, true)], 512.0);
        send(TouchPhase::End, &[(1, 50.0, 70.0, true)], 640.0);
        host.eval_source(r#"import { text } from "nsh:rt"; text(globalThis.log.join("|"));"#)
            .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let log = ops
            .iter()
            .find_map(|o| match o {
                Op::CreateText { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            log,
            "end 20,30,10,10,54.69,54.69,1|end 50,70,40,50,180.47,235.16,0|release 50,70,40,50,180.47,235.16,0",
            "one finger lifting keeps the other active; the last lifting freezes it"
        );
    }

    #[test]
    fn responder_events_carry_the_modifiers_held_at_the_press() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element, append, spread } from "nsh:rt";
            import { PanResponder } from "nsh";
            const log = [];
            globalThis.log = log;
            const outer = element("view");
            const inner = element("view");
            append(outer, inner);
            const mods = (e) => {
                const m = e.nativeEvent.modifiers;
                return [m.control, m.alt, m.shift, m.platform].map(Number).join("");
            };
            const pan = PanResponder.create({
                onStartShouldSetPanResponder: () => true,
                onPanResponderGrant: (e) => log.push(`grant ${mods(e)}`),
                onPanResponderRelease: (e) => log.push(`release ${mods(e)}`),
            });
            spread(inner, pan.panHandlers);
            globalThis.keep = outer;
            "#,
        )
        .unwrap();
        let alt = |phase| {
            let mut e = touch(phase, 10.0, 10.0, 0.0);
            if let EventPayload::Touch(t) = &mut e {
                t.modifiers.alt = true;
                t.modifiers.shift = true;
            }
            e
        };
        host.dispatch_event(4, EventKind::Touch, &alt(TouchPhase::Start));
        host.dispatch_event(4, EventKind::Touch, &alt(TouchPhase::End));
        host.eval_source(r#"import { text } from "nsh:rt"; text(globalThis.log.join("|"));"#)
            .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let log = ops
            .iter()
            .rev()
            .find_map(|o| match o {
                Op::CreateText { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(log, "grant 0110|release 0110");
    }

    /// A touch event with fingers `(id, changed)` on view 4.
    fn fingers(phase: TouchPhase, fingers: &[(u32, bool)], t: f64) -> EventPayload {
        let EventPayload::Touch(mut e) = touch(phase, 10.0, 10.0, t) else {
            unreachable!()
        };
        let first = e.points.remove(0);
        e.points = fingers
            .iter()
            .map(|&(id, changed)| TouchPoint {
                id,
                changed,
                ..first.clone()
            })
            .collect();
        EventPayload::Touch(e)
    }

    #[test]
    fn removing_a_responder_during_handoff() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { signal } from "nsh";
            import { element, insert, spread } from "nsh:rt";
            const shown = signal(true);
            const outer = globalThis.outer = element("view");
            const inner = globalThis.inner = element("view");
            const log = globalThis.log = [];
            spread(outer, {
                onMoveShouldSetResponder: () => true,
                onResponderGrant: () => log.push("outer"),
            });
            spread(inner, {
                onStartShouldSetResponder: () => true,
                onResponderGrant: () => log.push("inner"),
                onResponderTerminate: () => { log.push("terminate"); shown.set(false); },
            });
            insert(outer, () => shown() ? inner : null);
        "#,
        )
        .unwrap();
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::Start, 5.0, 1.0, 0.0),
        );
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::Move, 15.0, 1.0, 1.0),
        );
        assert!(
            host.eval_script("handoff.js", "log.join('|') === 'inner|terminate|outer'")
                .unwrap()
        );
    }

    #[test]
    fn removing_a_responder_granted_after_an_earlier_removal() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { signal } from "nsh";
            import { element, insert, spread } from "nsh:rt";
            const showOuter = signal(true);
            const showInner = signal(true);
            const outer = globalThis.outer = element("view");
            const inner = globalThis.inner = element("view");
            const root = globalThis.root = element("view");
            const log = globalThis.log = [];
            spread(outer, {
                onMoveShouldSetResponderCapture: () => { showInner.set(false); return true; },
                onResponderGrant: () => log.push("outer"),
                onResponderTerminate: (e) => log.push("outer-term:" + e.pageX),
            });
            spread(inner, {
                onStartShouldSetResponder: () => true,
                onResponderGrant: () => log.push("inner"),
                onResponderTerminate: () => log.push("inner-term"),
            });
            insert(outer, () => showInner() ? inner : null);
            insert(root, () => showOuter() ? outer : null);
            globalThis.hideOuter = () => showOuter.set(false);
        "#,
        )
        .unwrap();
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::Start, 5.0, 1.0, 0.0),
        );
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::Move, 15.0, 1.0, 1.0),
        );
        host.eval_script("hide-outer.js", "hideOuter();").unwrap();
        assert!(
            host.eval_script(
                "check.js",
                "log.join('|') === 'inner|inner-term|outer|outer-term:15'"
            )
            .unwrap()
        );
    }

    #[test]
    fn removing_a_responder_subtree_terminates_with_the_last_point() {
        use nsh_core::PointerType;

        for (pointer, remove, expected) in [
            (
                PointerType::Pen,
                TouchPhase::Move,
                "grant|move|pen,7,25,15,26,true,0",
            ),
            (
                PointerType::Touch,
                TouchPhase::Move,
                "grant|touch,7,25,15,26,true,0",
            ),
            (
                PointerType::Touch,
                TouchPhase::End,
                "grant|move|end|touch,7,30,20,31,true,0",
            ),
            (
                PointerType::Touch,
                TouchPhase::Cancel,
                "grant|move|touch,7,30,20,31,true,0",
            ),
        ] {
            let host = Host::new().unwrap();
            host.eval_source(r#"
                import { signal } from "nsh";
                import { element, append, insert, spread } from "nsh:rt";
                const shown = signal(true);
                const root = globalThis.root = element("view");
                const branch = element("view");
                const drag = globalThis.drag = element("view");
                const log = globalThis.log = [];
                globalThis.hide = () => shown.set(false);
                append(branch, drag);
                spread(drag, {
                    onTouchMove: () => { if (globalThis.hideDuringMove) hide(); },
                    onStartShouldSetResponder: () => true,
                    onMoveShouldSetResponder: () => true,
                    onResponderGrant: () => (log.push("grant"), true),
                    onResponderMove: () => log.push("move"),
                    onResponderEnd: () => { log.push("end"); hide(); },
                    onResponderRelease: () => log.push("release"),
                    onResponderTerminate: e => {
                        log.push([e.pointerType, e.identifier, e.pageX, e.locationX, e.timestamp, e.modifiers.alt, e.touches.length].join(","));
                        hide();
                    },
                });
                insert(root, () => shown() ? branch : null);
            "#).unwrap();
            let mut ops = Vec::new();
            ops.extend(host.take_ops().ops);
            let id = ops
                .iter()
                .find_map(|op| match op {
                    Op::Listen {
                        id,
                        event: EventKind::Touch,
                        ..
                    } => Some(*id),
                    _ => None,
                })
                .unwrap();
            let send = |phase, x| {
                let mut payload = touch(phase, x, 10.0, x as f64 + 1.0);
                if let EventPayload::Touch(t) = &mut payload {
                    t.modifiers.alt = x > 10.0;
                    let p = &mut t.points[0];
                    p.target = id;
                    p.path = vec![id];
                    p.id = 7;
                    p.pointer_type = pointer;
                    p.location.x = px(x - 10.0);
                }
                host.dispatch_event(id, EventKind::Touch, &payload);
            };
            if remove == TouchPhase::Move && pointer == PointerType::Touch {
                host.eval_script("move.js", "globalThis.hideDuringMove = true")
                    .unwrap();
            }
            send(TouchPhase::Start, 10.0);
            send(TouchPhase::Move, 25.0);
            if remove == TouchPhase::Move {
                host.eval_script("remove.js", "hide()").unwrap();
                send(TouchPhase::Move, 35.0);
                send(TouchPhase::End, 45.0);
            } else {
                send(remove, 30.0);
            }
            assert!(
                host.eval_script("check.js", &format!("log.join('|') === '{expected}'"))
                    .unwrap()
            );
            ops.clear();
            ops.extend(host.take_ops().ops);
            assert_eq!(
                ops.iter()
                    .filter(|op| matches!(
                        op,
                        Op::Command {
                            command: nsh_core::Command::ClearJsResponder,
                            ..
                        }
                    ))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn a_responder_throwing_as_the_gesture_ends_is_released() {
        let mut host = Host::new().unwrap();
        let errors = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = errors.clone();
        host.set_error_handler(Box::new(move |e| seen.borrow_mut().push(e.message.clone())));
        host.eval_source(
            r#"
            import { element, append, spread } from "nsh:rt";
            const log = [];
            globalThis.log = log;
            const outer = element("view");
            const inner = element("view");
            append(outer, inner);
            spread(inner, {
                onStartShouldSetResponder: () => true,
                // Blocks native scroll views.
                onResponderGrant: () => (log.push("grant"), true),
                onResponderEnd: () => { throw new Error("end threw"); },
                onResponderRelease: () => log.push("release"),
                onResponderTerminate: () => { throw new Error("terminate threw"); },
            });
            globalThis.keep = outer;
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let clears = |host: &Host| {
            let mut ops = Vec::new();
            ops.extend(host.take_ops().ops);
            ops.iter()
                .filter(|o| {
                    matches!(
                        o,
                        Op::Command {
                            id: 1,
                            command: nsh_core::Command::ClearJsResponder
                        }
                    )
                })
                .count()
        };
        let send = |e: EventPayload| host.dispatch_event(4, EventKind::Touch, &e);

        // Two fingers: the first lifting ends nothing, though
        // `onResponderEnd` throws.
        send(fingers(TouchPhase::Start, &[(1, true), (2, true)], 0.0));
        send(fingers(TouchPhase::End, &[(1, true), (2, false)], 16.0));
        assert_eq!(clears(&host), 0, "the responder still has a finger");
        // The last one lifting ends the gesture: the responder lets go.
        send(fingers(TouchPhase::End, &[(2, true)], 32.0));
        assert_eq!(clears(&host), 1, "the final lift releases the responder");

        // So the next gesture gets a responder again, and a cancel whose
        // `onResponderTerminate` throws releases it too.
        send(touch(TouchPhase::Start, 10.0, 10.0, 48.0));
        send(touch(TouchPhase::Cancel, 10.0, 10.0, 64.0));
        assert_eq!(clears(&host), 1, "the cancel releases the responder");
        send(touch(TouchPhase::Start, 10.0, 10.0, 80.0));
        assert_eq!(clears(&host), 0);

        // Each error reported is the handler's own.
        let reported: Vec<_> = errors
            .borrow()
            .iter()
            .map(|m| {
                ["end threw", "terminate threw"]
                    .into_iter()
                    .find(|w| m.contains(*w))
                    .unwrap_or("another error")
            })
            .collect();
        assert_eq!(reported, ["end threw", "end threw", "terminate threw"]);
        host.eval_source(r#"import { text } from "nsh:rt"; text(globalThis.log.join("|"));"#)
            .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let log = ops
            .iter()
            .rev()
            .find_map(|o| match o {
                Op::CreateText { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        // No release: its `onResponderEnd` threw first.
        assert_eq!(log, "grant|grant|grant");
    }

    #[test]
    fn touch_event_native_event_and_stop_propagation_without_gc_cycle() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element, append, spread } from "nsh:rt";
            const log = [];
            globalThis.log = log;
            globalThis.moves = 0;
            globalThis.stopViaNative = false;
            const outer = element("view");
            const inner = element("view");
            append(outer, inner);
            spread(outer, {
                onTouchStart: () => log.push("outer"),
            });
            spread(inner, {
                onTouchStart: (e) => {
                    if (e.nativeEvent !== e) throw new Error("nativeEvent !== e");
                    if (e.nativeEvent.pageX !== e.pageX) throw new Error("pageX mismatch");
                    if (!("nativeEvent" in e) || !("stopPropagation" in e)) {
                        throw new Error("missing event properties");
                    }
                    log.push("inner");
                    if (globalThis.stopViaNative) {
                        e.nativeEvent.stopPropagation();
                    } else {
                        e.stopPropagation();
                    }
                },
                onTouchMove: (e) => {
                    if (e.nativeEvent !== e) throw new Error("move nativeEvent !== e");
                    if (e.nativeEvent.pageX !== e.pageX) throw new Error("move pageX mismatch");
                    globalThis.moves += 1;
                },
            });
            globalThis.keep = outer;
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);

        // `e.stopPropagation()` and `e.nativeEvent.stopPropagation()` both stop bubbling.
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::Start, 10.0, 20.0, 0.0),
        );
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::End, 10.0, 20.0, 1.0),
        );
        host.eval_script("mode.js", "globalThis.stopViaNative = true;")
            .unwrap();
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::Start, 15.0, 25.0, 2.0),
        );

        // Warm up one move so the shared prototype is cached, then dispatch 2,000
        // moves WITHOUT running cycle GC: QuickJS refcounting must free every
        // touch event immediately with zero leaked/cyclic objects.
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::Move, 16.0, 25.0, 3.0),
        );
        let before = host.object_count();
        for i in 0..2_000 {
            host.dispatch_event(
                4,
                EventKind::Touch,
                &touch(TouchPhase::Move, 20.0 + i as f32, 25.0, 4.0 + i as f64),
            );
        }
        let after = host.object_count();
        host.dispatch_event(
            4,
            EventKind::Touch,
            &touch(TouchPhase::End, 20.0, 25.0, 2005.0),
        );

        assert!(
            after <= before + 20,
            "touch events leaked cyclic objects without GC: {before} -> {after}"
        );

        host.eval_source(
            r#"import { text } from "nsh:rt"; text(`${globalThis.log.join("|")}:${globalThis.moves}`);"#,
        )
        .unwrap();
        ops.extend(host.take_ops().ops);
        let summary = ops
            .iter()
            .rev()
            .find_map(|o| match o {
                Op::CreateText { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(summary, "inner|inner:2001");
    }

    #[test]
    fn removing_an_active_responder_node_terminates_and_releases_it() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { signal } from "nsh";
            import { element, append, insert, spread } from "nsh:rt";
            const log = [];
            globalThis.log = log;
            const shown = signal(true);
            globalThis.shown = shown;
            const root = element("view");
            insert(root, () => {
                if (!shown()) return null;
                const branch = element("view");
                const drag = element("view");
                globalThis.retainedDrag = drag;
                append(branch, drag);
                spread(drag, {
                    onMoveShouldSetResponder: () => true,
                    onResponderGrant: () => (log.push("grant"), true),
                    onResponderMove: () => log.push("move"),
                    onResponderRelease: () => log.push("release"),
                    onResponderTerminate: () => log.push("terminate"),
                });
                return branch;
            });
            globalThis.keep = root;
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let drag_id = ops
            .iter()
            .find_map(|o| match o {
                Op::Listen {
                    id,
                    event: EventKind::Touch,
                    enabled: true,
                } => Some(*id),
                _ => None,
            })
            .expect("draggable node should listen to touches");

        let make_touch = |phase: TouchPhase, x: f32, t: f64| {
            EventPayload::Touch(Box::new(TouchEvent {
                phase,
                timestamp: t,
                points: vec![TouchPoint {
                    id: 1,
                    target: drag_id,
                    path: vec![drag_id],
                    page: point(nsh_core::Points(x), nsh_core::Points(10.0)),
                    location: point(nsh_core::Points(x), nsh_core::Points(10.0)),
                    changed: true,
                    pointer_type: nsh_core::PointerType::Mouse,
                    pressure: if matches!(phase, TouchPhase::End | TouchPhase::Cancel) {
                        0.0
                    } else {
                        0.5
                    },
                    tilt_x: 0.0,
                    tilt_y: 0.0,
                    coalesced: Vec::new(),
                    eraser: false,
                    barrel: false,
                }],
                modifiers: nsh_core::keymap::Modifiers::default(),
                activated: None,
            }))
        };

        host.dispatch_event(
            drag_id,
            EventKind::Touch,
            &make_touch(TouchPhase::Start, 10.0, 0.0),
        );
        host.dispatch_event(
            drag_id,
            EventKind::Touch,
            &make_touch(TouchPhase::Move, 25.0, 16.0),
        );
        ops.extend(host.take_ops().ops);

        // Unmounting an ancestor subtree mid-drag must immediately terminate and clear the responder.
        ops.clear();
        host.eval_script("unmount.js", "globalThis.shown.set(false);")
            .unwrap();
        ops.extend(host.take_ops().ops);
        let cleared = ops.iter().any(|o| {
            matches!(
                o,
                Op::Command {
                    id: 1,
                    command: nsh_core::Command::ClearJsResponder
                }
            )
        });
        assert!(
            cleared,
            "unmounting the responder subtree must emit ClearJsResponder"
        );

        // Continuing to move while the detached node is still retained in JS must
        // neither re-grant it as a zombie responder nor emit SetJsResponder.
        ops.clear();
        host.dispatch_event(
            drag_id,
            EventKind::Touch,
            &make_touch(TouchPhase::Move, 45.0, 24.0),
        );
        ops.extend(host.take_ops().ops);
        assert!(
            !ops.iter().any(|o| matches!(
                o,
                Op::Command {
                    command: nsh_core::Command::SetJsResponder { .. },
                    ..
                }
            )),
            "detached node must not be re-granted on subsequent move"
        );

        // A late TouchPhase::End after unmount must not double-fire release or terminate.
        host.dispatch_event(
            drag_id,
            EventKind::Touch,
            &make_touch(TouchPhase::End, 45.0, 32.0),
        );
        host.eval_source(r#"import { text } from "nsh:rt"; text(globalThis.log.join("|"));"#)
            .unwrap();
        ops.extend(host.take_ops().ops);
        let summary = ops
            .iter()
            .rev()
            .find_map(|o| match o {
                Op::CreateText { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(summary, "grant|move|terminate");
    }

    #[test]
    fn unmounting_inside_responder_cancel_or_end_does_not_double_fire() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { signal } from "nsh";
            import { element, append, insert, spread } from "nsh:rt";
            const log = [];
            globalThis.log = log;
            const shown = signal(true);
            globalThis.shown = shown;
            globalThis.unmountOnEnd = false;
            const root = element("view");
            insert(root, () => {
                if (!shown()) return null;
                const branch = element("view");
                const drag = element("view");
                append(branch, drag);
                spread(drag, {
                    onStartShouldSetResponder: () => true,
                    onResponderGrant: () => (log.push("grant"), true),
                    onResponderEnd: () => {
                        log.push("end");
                        if (globalThis.unmountOnEnd) shown.set(false);
                    },
                    onResponderRelease: () => log.push("release"),
                    onResponderTerminate: () => {
                        log.push("terminate");
                        shown.set(false);
                    },
                });
                return branch;
            });
            globalThis.keep = root;
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let drag_id = |ops: &[Op]| {
            ops.iter()
                .rev()
                .find_map(|o| match o {
                    Op::Listen {
                        id,
                        event: EventKind::Touch,
                        enabled: true,
                    } => Some(*id),
                    _ => None,
                })
                .expect("draggable node should listen to touches")
        };
        let make_touch = |id: nsh_core::NodeId, phase: TouchPhase, t: f64| {
            EventPayload::Touch(Box::new(TouchEvent {
                phase,
                timestamp: t,
                points: vec![TouchPoint {
                    id: 1,
                    target: id,
                    path: vec![id],
                    page: point(nsh_core::Points(10.0), nsh_core::Points(10.0)),
                    location: point(nsh_core::Points(10.0), nsh_core::Points(10.0)),
                    changed: true,
                    pointer_type: nsh_core::PointerType::Mouse,
                    pressure: if matches!(phase, TouchPhase::End | TouchPhase::Cancel) {
                        0.0
                    } else {
                        0.5
                    },
                    tilt_x: 0.0,
                    tilt_y: 0.0,
                    coalesced: Vec::new(),
                    eraser: false,
                    barrel: false,
                }],
                modifiers: nsh_core::keymap::Modifiers::default(),
                activated: None,
            }))
        };

        // 1. Unmounting inside onResponderTerminate during Cancel must fire terminate only once.
        let id1 = drag_id(&ops);
        host.dispatch_event(
            id1,
            EventKind::Touch,
            &make_touch(id1, TouchPhase::Start, 0.0),
        );
        host.dispatch_event(
            id1,
            EventKind::Touch,
            &make_touch(id1, TouchPhase::Cancel, 16.0),
        );

        // 2. Remount, then unmount inside onResponderEnd: must terminate once and skip release.
        host.eval_script(
            "remount.js",
            "globalThis.unmountOnEnd = true; globalThis.shown.set(true);",
        )
        .unwrap();
        ops.extend(host.take_ops().ops);
        let id2 = drag_id(&ops);
        host.dispatch_event(
            id2,
            EventKind::Touch,
            &make_touch(id2, TouchPhase::Start, 32.0),
        );
        host.dispatch_event(
            id2,
            EventKind::Touch,
            &make_touch(id2, TouchPhase::End, 48.0),
        );

        host.eval_source(r#"import { text } from "nsh:rt"; text(globalThis.log.join("|"));"#)
            .unwrap();
        ops.extend(host.take_ops().ops);
        let summary = ops
            .iter()
            .rev()
            .find_map(|o| match o {
                Op::CreateText { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(summary, "grant|terminate|grant|end|terminate");
    }
}
