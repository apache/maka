//! The renderer compiled JSX runs on: the natives of `nsh:rt` (internal:
//! only the bundler's JSX output imports it) and the parts of `nsh` built
//! on them (`context`, `mount`).
//!
//! A node is a JS object of a native class holding its id and what keeps
//! the tree alive: a parent holds its children's objects and a node holds
//! its event handlers, and the GC mark reports both, so the tree, the
//! handlers and whatever they capture are one heap the QuickJS collector
//! sees. The root view (id 1) is held by the renderer. A node nothing
//! refers to any more is collected and its native view released (a removed
//! node may be inserted again while JS holds it).
//!
//! Every change becomes an [`Op`] pushed straight into the host's op
//! queue. Dynamic children are kept by a
//! render effect whose value is the array of nodes it inserted, reconciled
//! with Solid's `reconcileArrays` against the parent's children, which the
//! renderer mirrors.
//!
//! Re-entrancy: freeing a JS value can finalize a node, whose finalizer
//! updates the renderer (`nodes`, the op queue). The renderer is only ever
//! reached by shared reference with short `RefCell` borrows, none held
//! across a call into JS, an allocation of a JS value or a free of one.

use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_int, c_void},
    ptr,
    rc::Rc,
};

use nsh_core::{EventKind, NodeId, Op, Tag, decl, platform::Os};
use rquickjs::{Ctx, Value, qjs};
use rustc_hash::FxHashMap;

use crate::{
    host::Shared,
    modules::{Export, Ts},
    reactive::{self, arg},
    web::js::{self, native},
};

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;
/// No parent.
const DETACHED: NodeId = 0;
/// The surface's root view.
const ROOT: NodeId = 1;
/// How deep nested arrays and accessors are unwrapped (and menus nested).
pub(crate) const MAX_DEPTH: u32 = 64;
/// Most array items the runtime reads natively from one value of the app's,
/// nested arrays counted together: one place's children, an `<Each>` list,
/// a menu with its submenus, a tray's title, `Animated.sequence` /
/// `parallel` / `stagger`'s animations, `split`'s keys, a navigation
/// stack's routes (and screens), a native component's names, a pan's
/// touches, a canvas call's arguments. Arrays the renderer makes itself
/// ([`own_items`]) are not the app's. Each index is read natively, where
/// the time budget cannot interrupt, and a sparse array is as long as it
/// says: without a
/// bound `new Array(2 ** 32 - 1)` held the engine thread for billions of
/// reads, and an array holding itself (`a.fill(a)`) multiplies its length
/// at each level of nesting.
pub(crate) const MAX_ARRAY_ITEMS: u32 = 1 << 20;

/// The host owns the surface: mount plain content without an implicit window.
pub(crate) struct InlineRoot;

/// The renderer's part of a context's state.
pub(crate) struct Dom {
    shared: Rc<Shared>,
    classes: Classes,
    /// The next id JS gives a node (even: the core gives odd ones).
    next_id: Cell<NodeId>,
    /// Live nodes by `id >> 1` (the root is 0); weak: a node's object owns
    /// its data.
    nodes: RefCell<nsh_core::id_table::IdTable<*mut NodeData>>,
    /// The root view's object (owned).
    root: Cell<JsValue>,
    inline_root: bool,
    /// The platform: `ios={{…}}` / `android={{…}}` / `web={{…}}` props
    /// apply on it only.
    os: Cell<Os>,
    /// Desktop behavior applies (`desktop={{…}}`; `Environment::desktop`).
    desktop: Cell<bool>,
    /// The layout direction sent to the root (`None`: nothing mounted yet).
    rtl: Cell<Option<bool>>,
    /// The `onDismiss` handlers of dialogs the app removed, kept until the
    /// platform reports their dismissal, oldest first (owned): an app
    /// removes a dialog in `onOpenChange` or `onCancel`, and the platform reports
    /// `onDismiss` once it has gone (after its animation).
    dismissed: RefCell<Vec<(NodeId, JsValue)>>,
    /// How many dialog nodes are alive: a removal looks for their
    /// `onDismiss` handlers only when some are.
    dialogs: Cell<usize>,
    /// Whether the user's language is written right to left.
    env_rtl: Cell<bool>,
    /// The tags (bits by `Tag as u32`; 63: the root) text was put in
    /// without being shown, each reported once.
    unshown_text: Cell<u64>,
    /// `<Each>` leaves new rows past its first as placeholders, which the
    /// core asks it to render as they come near (`Host::set_lazy_rows`).
    pub(crate) lazy_rows: Cell<bool>,
    /// The placeholders of rows not rendered yet and the each objects
    /// whose they are (not owned: a row taken out of its `each`, or the
    /// object's finalizer, takes its entry out).
    pending_rows: RefCell<FxHashMap<NodeId, JsValue>>,
    /// How many `<Window>` scenes the app root declared while it mounted,
    /// open or not (reset by `mount`): one that starts closed is still the
    /// app's window, not a plain root.
    declared_windows: Cell<u32>,
}

#[derive(Clone, Copy)]
struct Classes {
    node: qjs::JSClassID,
    each: qjs::JSClassID,
    context: qjs::JSClassID,
}

struct NodeData {
    id: NodeId,
    /// A text node.
    text: bool,
    /// An element's tag (`None`: a text node or the root).
    tag: Option<Tag>,
    /// A screen's callback for when the user popped it natively (owned).
    popped: JsValue,
    /// The parent in the mirror ([`DETACHED`]: none).
    parent: NodeId,
    /// The children in order (owned objects).
    children: Vec<JsValue>,
    /// Event handlers (owned).
    handlers: Vec<(EventKind, JsValue)>,
    /// Touch and responder handlers, by `touch::TOUCH_PROPS` index (owned).
    touch: Vec<(u8, JsValue)>,
    /// Has a `panActivation`: becomes the responder when the platform
    /// activates its pan, and is not asked before.
    pan_gated: bool,
    /// It was given a `selectionMenu`, whose functions go with it.
    selection_menu: bool,
    /// Values of props that may hold native animation nodes (`style`,
    /// `pan`, ...), kept alive with the view (owned).
    retained: Vec<(std::borrow::Cow<'static, str>, JsValue)>,
    /// A `<Scroll>`'s content container (`contentStyle` /
    /// `contentClass`), one of `children` that takes the others
    /// ([`DETACHED`]: none).
    content: NodeId,
    /// A Rust component's view or one of its slots (`component`,
    /// `componentSlot`): the component places what is put in it, text in
    /// a text of its own maybe.
    places: bool,
    /// The node's object (not owned: the data goes with it).
    object: JsValue,
    /// The owner it was made under (`reactive::owner_handle`): its
    /// listeners' failures go to that owner's error boundary.
    owner: (u32, u32),
}

/// The renderer of `cx`.
#[inline]
fn dom<'a>(cx: *mut JsContext) -> &'a Dom {
    // SAFETY: a projection of the state's field; the renderer is only ever
    // reached by shared reference.
    unsafe { &(*crate::state::state(cx)).dom }
}

/// Whether a plain app root mounts in the host surface.
pub(crate) fn inline_root(cx: *mut JsContext) -> bool {
    dom(cx).inline_root
}

/// Starts counting the app root's `<Window>` declarations.
pub(crate) fn reset_declared_windows(cx: *mut JsContext) {
    dom(cx).declared_windows.set(0);
}

/// The app root declared a `<Window>` (open or not).
pub(crate) fn note_declared_window(cx: *mut JsContext) {
    let d = dom(cx);
    d.declared_windows.set(d.declared_windows.get() + 1);
}

/// How many `<Window>` scenes the app root declared while it mounted.
pub(crate) fn declared_windows(cx: *mut JsContext) -> u32 {
    dom(cx).declared_windows.get()
}

/// The node data an object holds, or null for other values.
#[inline]
fn node_ptr(cx: *mut JsContext, v: JsValue) -> *mut NodeData {
    // SAFETY: reads the opaque pointer only for objects of the node class.
    unsafe { qjs::JS_GetOpaque(v, dom(cx).classes.node) as *mut NodeData }
}

/// Whether two values are the same object.
#[inline]
fn same(a: JsValue, b: JsValue) -> bool {
    // SAFETY: inline tag and pointer reads.
    unsafe {
        qjs::JS_VALUE_GET_TAG(a) == qjs::JS_TAG_OBJECT
            && qjs::JS_VALUE_GET_TAG(b) == qjs::JS_TAG_OBJECT
            && qjs::JS_VALUE_GET_PTR(a) == qjs::JS_VALUE_GET_PTR(b)
    }
}

#[inline]
fn ptr_of(v: JsValue) -> usize {
    // SAFETY: inline pointer read.
    unsafe { qjs::JS_VALUE_GET_PTR(v) as usize }
}

fn throw_type(cx: *mut JsContext, message: &str) -> JsValue {
    let message = std::ffi::CString::new(message).unwrap_or_default();
    // SAFETY: throws on a live context; `%s` keeps the message literal.
    unsafe { qjs::JS_ThrowTypeError(cx, c"%s".as_ptr(), message.as_ptr()) }
}

/// The length of the app's array `array` (borrowed, checked to be one),
/// read once, for a native loop over its items: `None` (an exception
/// pending) when reading it threw or it is longer than [`MAX_ARRAY_ITEMS`].
pub(crate) fn checked_len(cx: *mut JsContext, array: JsValue) -> Option<u32> {
    take_len(cx, array, &mut { MAX_ARRAY_ITEMS })
}

/// The length of array `array` (borrowed, checked to be one), read once
/// and taken from `budget` (the items left of [`MAX_ARRAY_ITEMS`] for the
/// value being read); `None` when reading it threw or it is longer than
/// what is left (an exception is pending either way).
pub(crate) fn take_len(cx: *mut JsContext, array: JsValue, budget: &mut u32) -> Option<u32> {
    let mut len: i64 = 0;
    // SAFETY: a length read of a live value.
    if unsafe { qjs::JS_GetLength(cx, array, &mut len) } != 0 {
        return None;
    }
    let len = len.max(0);
    if len > i64::from(*budget) {
        let message = std::ffi::CString::new(format!(
            "nsh: arrays of more than {MAX_ARRAY_ITEMS} items in all cannot be read \
             (one says it has {len})"
        ))
        .unwrap_or_default();
        // SAFETY: throws on a live context; `%s` keeps the message literal.
        unsafe { qjs::JS_ThrowRangeError(cx, c"%s".as_ptr(), message.as_ptr()) };
        return None;
    }
    let len = len as u32;
    *budget -= len;
    Some(len)
}

/// A JS value's string (`ToString`), or `None` when that throws.
pub(crate) fn string_arg(cx: *mut JsContext, v: JsValue) -> Option<String> {
    to_string(cx, v)
}

/// A JS value's string (`ToString`), or `None` when that throws.
fn to_string(cx: *mut JsContext, v: JsValue) -> Option<String> {
    with_str(cx, v, str::to_owned)
}

/// `f` with a JS value's string (`ToString`), borrowed; `None` when that
/// throws.
pub(crate) fn with_str<R>(cx: *mut JsContext, v: JsValue, f: impl FnOnce(&str) -> R) -> Option<R> {
    // SAFETY: a live value; the C string is freed after `f`.
    unsafe {
        let mut len = 0usize;
        let p = qjs::JS_ToCStringLen(cx, &mut len, v);
        if p.is_null() {
            return None;
        }
        let r = f(&String::from_utf8_lossy(std::slice::from_raw_parts(
            p.cast::<u8>(),
            len,
        )));
        qjs::JS_FreeCString(cx, p);
        Some(r)
    }
}

impl Dom {
    pub(crate) fn new(raw: *mut JsContext, shared: Rc<Shared>) -> Dom {
        // SAFETY: registering classes on the context's runtime.
        let classes = unsafe {
            let rt = qjs::JS_GetRuntime(raw);
            let class = |name: &'static CStr,
                         finalizer: qjs::JSClassFinalizer,
                         gc_mark: qjs::JSClassGCMark,
                         call: qjs::JSClassCall| {
                let mut id: qjs::JSClassID = 0;
                qjs::JS_NewClassID(rt, &mut id);
                let def = qjs::JSClassDef {
                    class_name: name.as_ptr(),
                    finalizer,
                    gc_mark,
                    call,
                    exotic: ptr::null_mut(),
                };
                qjs::JS_NewClass(rt, id, &def);
                id
            };
            let classes = Classes {
                node: class(c"Node", Some(node_finalize), Some(node_mark), None),
                each: class(c"EachRows", Some(each_finalize), Some(each_mark), None),
                context: class(
                    c"Context",
                    Some(context_finalize),
                    Some(context_mark),
                    Some(context_call),
                ),
            };
            // Calls of a context are function calls.
            qjs::JS_SetClassProto(raw, classes.context, qjs::JS_GetFunctionProto(raw));
            // A node's methods send commands to its view.
            let proto = qjs::JS_NewObject(raw);
            for (name, length, ..) in NODE_METHODS {
                let mut data = [qjs::JS_NewStringLen(
                    raw,
                    name.as_ptr().cast(),
                    name.len() as _,
                )];
                let f = qjs::JS_NewCFunctionData(
                    raw,
                    Some(node_method),
                    *length,
                    0,
                    1,
                    data.as_mut_ptr(),
                );
                qjs::JS_FreeValue(raw, data[0]);
                let cname = std::ffi::CString::new(*name).unwrap_or_default();
                qjs::JS_SetPropertyStr(raw, proto, cname.as_ptr(), f);
            }
            qjs::JS_SetClassProto(raw, classes.node, proto);
            classes
        };
        Dom {
            shared,
            classes,
            next_id: Cell::new(2),
            nodes: RefCell::new(nsh_core::id_table::IdTable::new()),
            root: Cell::new(UNDEFINED),
            inline_root: nsh_core::element::engine_context::<InlineRoot>().is_some(),
            os: Cell::new(Os::Ios),
            desktop: Cell::new(false),
            rtl: Cell::new(None),
            env_rtl: Cell::new(false),
            unshown_text: Cell::new(0),
            dismissed: RefCell::new(Vec::new()),
            dialogs: Cell::new(0),
            lazy_rows: Cell::new(false),
            pending_rows: RefCell::new(FxHashMap::default()),
            declared_windows: Cell::new(0),
        }
    }

    /// Frees the values the renderer holds (the state is unregistered).
    pub(crate) fn free_all(&mut self, raw: *mut JsContext) {
        // SAFETY: the renderer's own value; no JS runs from here on.
        unsafe { qjs::JS_FreeValue(raw, self.root.replace(UNDEFINED)) };
        for (_, v) in self.dismissed.take() {
            // SAFETY: values the renderer owned.
            unsafe { qjs::JS_FreeValue(raw, v) };
        }
    }

    /// The platform `ios={{…}}` / `android={{…}}` / `web={{…}}` props are
    /// for, and whether `desktop={{…}}` props apply.
    pub(crate) fn set_platform(&self, os: Os, desktop: bool) {
        self.os.set(os);
        self.desktop.set(desktop);
    }

    /// The platform the app runs on.
    pub(crate) fn os(&self) -> Os {
        self.os.get()
    }

    /// Queues the release of a collected animation node or composite (from
    /// a finalizer).
    pub(crate) fn queue_animation_release(&self, op: nsh_core::animation::AnimationOp) {
        self.shared.animation_releases.borrow_mut().push(op);
    }

    /// The surface's layout direction (sent once something is mounted).
    pub(crate) fn set_direction(&self, rtl: bool) {
        self.env_rtl.set(rtl);
        if self.rtl.get().is_some_and(|sent| sent != rtl) {
            self.send_direction();
        }
    }

    fn send_direction(&self) {
        let rtl = self.env_rtl.get();
        self.rtl.set(Some(rtl));
        self.shared.ops.borrow_mut().push(Op::SetProp {
            id: ROOT,
            prop: nsh_core::Prop::LayoutDirection(rtl),
        });
    }

    /// Queues `op`; `Err` (with a thrown error) over the VM's limit.
    fn push(&self, cx: *mut JsContext, op: Op) -> Result<(), JsValue> {
        let mut ops = self.shared.ops.borrow_mut();
        if ops.len() >= self.shared.limits.max_op_values {
            drop(ops);
            let reason = format!(
                "the app made more than {} changes at once and was stopped",
                self.shared.limits.max_op_values
            );
            self.shared.stop(reason.clone());
            // SAFETY: throws on a live context.
            return Err(unsafe {
                let message = std::ffi::CString::new(reason).unwrap_or_default();
                qjs::JS_ThrowRangeError(cx, c"%s".as_ptr(), message.as_ptr())
            });
        }
        ops.push(op);
        Ok(())
    }

    /// The live node `id`, or null. Only that node: JS's ids are even and
    /// index `nodes` halved, so an odd id (a Rust component's node, whose
    /// late events reach JS once the component no longer has it) would
    /// otherwise find the JS node one below it.
    fn by_id(&self, id: NodeId) -> *mut NodeData {
        let p = self
            .nodes
            .borrow()
            .get((id >> 1) as usize)
            .copied()
            .unwrap_or(ptr::null_mut());
        // SAFETY: a live node's data, read briefly.
        if p.is_null() || unsafe { (*p).id } != id {
            return ptr::null_mut();
        }
        p
    }
}

/// The methods of nodes (`ref` objects): each sends a command to the
/// node's view, in order with the ops before it. Name, `length`, signature
/// and documentation (declared on the refs of `declarations::REFS`).
pub(crate) const NODE_METHODS: &[(&str, c_int, &str, &str)] = &[
    (
        "focus",
        0,
        decl!("(): void"),
        decl!(
            "Focuses an `<Input>` (shows the keyboard), or gives a view that takes presses the keyboard focus where Tab stops at it (macOS, the web), as Tab does: `focus:` styles, `onFocus`. A view `focusable={false}`, disabled or hidden stays unfocused."
        ),
    ),
    (
        "blur",
        0,
        decl!("(): void"),
        decl!("Unfocuses an `<Input>`, or takes the keyboard focus off a view that takes presses."),
    ),
    (
        "clearSelection",
        0,
        decl!("(): void"),
        decl!(
            "Clears the selection of a `selectable` view, or of the selectable texts inside the view: the highlight goes and the selectable view hears `onSelectionChange` with `\"\"`."
        ),
    ),
    (
        "selectAll",
        0,
        decl!("(): void"),
        decl!(
            "Selects all the text of the `selectable` view this view is or is inside, as the selection menu's Select All does: the texts are highlighted (on phones with the handles and the edit menu) and the selectable view hears `onSelectionChange`."
        ),
    ),
    (
        "setSelection",
        2,
        decl!("(start: number, end?: number): void"),
        decl!("Inputs: selects `start..end` (UTF-16 units; a caret without `end`)."),
    ),
    (
        "insertText",
        1,
        decl!("(text: string): void"),
        decl!(
            "Inputs: inserts `text` in place of the selection as the user's edit: `maxLength` and the line rules apply, `onChange` reports it, and it is one step of the input's undo history where the platform keeps one (a new `value` is not). With `pasteBehavior=\"report\"`, a paste the app allows or rewrites in `onPaste` goes in this way."
        ),
    ),
    (
        "command",
        2,
        decl!("(name: string, args?: unknown): void"),
        decl!(
            "Calls command `name` of a registered native component (`nativeComponent` of `nsh`) with `args` (any JSON value)."
        ),
    ),
    (
        "scrollTo",
        1,
        decl!("(options: { x?: number; y?: number; animated?: boolean }): void"),
        decl!("Scrolls a `<Scroll>` or `List` to an offset."),
    ),
    (
        "zoomTo",
        1,
        decl!("(options: { scale: number; x?: number; y?: number; animated?: boolean }): void"),
        decl!(
            "A zoomable `<Scroll>` (`maximumZoomScale` above `minimumZoomScale`): zooms to `scale` (clamped to the limits), with the content point (`x`, `y`) (unzoomed points) in the middle of the viewport, or around the middle. E.g. double tap to zoom in on the tapped point."
        ),
    ),
    (
        "scrollToOffset",
        1,
        decl!("(options: { offset: number; animated?: boolean }): void"),
        decl!("`List`: scrolls to a content offset along the list's axis."),
    ),
    (
        "scrollToIndex",
        1,
        decl!(
            "(options: { index: number; animated?: boolean; automatic?: boolean; viewPosition?: number; viewOffset?: number }): void"
        ),
        decl!(
            "`List`: scrolls item `index` into view. `viewPosition` places it: 0 at the start of the viewport (default), 0.5 in the middle, 1 at the end; `viewOffset` shifts it further. Resolved natively with the current (measured or estimated) item sizes. On terminal backends, `automatic` retains only the latest target while native hover or keyboard focus is within the list, and resumes when idle."
        ),
    ),
    (
        "scrollToEnd",
        1,
        decl!("(options?: { animated?: boolean }): void"),
        decl!("`List`: scrolls to the end of the content (the start of an inverted list)."),
    ),
    (
        "measure",
        0,
        decl!("(): Promise<{ bounds: Bounds; pagePosition: Point } | null>"),
        decl!(
            "Where the view is once this turn's changes are laid out: `bounds` its frame in its parent (as `onLayout`), `pagePosition` its top left corner in the root view it is in (the surface, or its modal), the coordinates of touches' `pageX` / `pageY`: `event.pageX - m.pagePosition.x` is a touch's position in the view. Scroll offsets and zoom scales of the scroll views and lists around it are applied, transforms (animations included) are not. `null` when the view is not in the tree."
        ),
    ),
    (
        "measureScrollPosition",
        0,
        decl!("(): Promise<{ index: number; offset: number } | null>"),
        decl!(
            "`List`: where its viewport starts among its rows once this turn's changes are laid out, as the list lays them out (measured rows at their sizes, the others at their estimates): `index` the first item of the row there, `offset` how far past the row's start (negative in a header before the first row). Read it as the list scrolls (`onScroll`) to keep a reading position; `scrollToIndex({ index, viewOffset: -offset })` puts the viewport's start back there, in a list made anew too. Along the list's axis from the side item 0 is on (the bottom of an inverted list). `null` for a list without items."
        ),
    ),
    (
        "animateLayout",
        1,
        decl!("(transition?: LayoutAnimationAnimation): void"),
        decl!(
            "Animates the frames this view's change moves in this turn, with `transition` (a phase of `LayoutAnimation.configureNext`: `type`, `duration`, `delay`, `springDamping`, a physical spring's `stiffness` / `damping` / `mass`, `bezier`; easing in and out over 300 ms without one): its own frame and its subtree's, its siblings' and its ancestors' siblings' that it pushes, and the content of those that it resizes. The rest of the turn (a list that updates, live data) changes at once, as it would without it, and a view that gains or loses children does not carry the change into them. Insertions and removals are not animated. A `LayoutAnimation.configureNext` in the same turn animates every frame instead. E.g. a header that collapses over a list that keeps updating."
        ),
    ),
    (
        "reveal",
        1,
        decl!("(options?: RevealOptions): void"),
        decl!(
            "Scrolls the `<Scroll>`s around the view, innermost first, so it shows, once this turn's changes are laid out: `vertical` places it along vertical scroll views (`\"start\"` by default), `horizontal` along horizontal ones (`\"nearest\"` by default), `\"nearest\"` moving only what it must; `animated` defaults to `true`. `\"start\"` and `\"end\"` are physical (top / bottom, left / right). Each scroll view stops at its content's ends, past them by its `contentInset`. An unknown alignment throws a `TypeError`. A `List` keeps its own: use its `scrollToIndex`."
        ),
    ),
    (
        "reload",
        0,
        decl!("(): void"),
        decl!("`WebView`: reloads the page."),
    ),
    (
        "goBack",
        0,
        decl!("(): void"),
        decl!("`WebView`: goes back in its history."),
    ),
    (
        "goForward",
        0,
        decl!("(): void"),
        decl!("`WebView`: goes forward in its history."),
    ),
    (
        "stopLoading",
        0,
        decl!("(): void"),
        decl!("`WebView`: stops loading."),
    ),
    (
        "evaluate",
        2,
        decl!(
            "(script: string, options?: { timeout?: number }): Promise<{ value: null | boolean | number | string | unknown[] | { [key: string]: unknown } }>"
        ),
        decl!(
            "`WebView`: runs `script` in the page and resolves with its result, `{ value }`: the script's completion value, or what a Promise it returns settles to, as JSON (`null`, booleans, finite numbers, strings, arrays, plain objects). Rejects with `code` `ERR_NSH_WEBVIEW_SCRIPT` when the script throws, its Promise rejects or its value is not JSON; `ERR_NSH_WEBVIEW_ABORTED` when the page navigates or the web view goes away first; `ETIMEDOUT` after `options.timeout` milliseconds (30 000 by default); `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` where `WebView.evaluateAvailable()` resolves `false`. The value comes from the page: check it before trusting it."
        ),
    ),
    (
        "injectJavaScript",
        1,
        decl!("(script: string): void"),
        decl!("`WebView`: runs JavaScript in the page."),
    ),
    (
        "postMessage",
        1,
        decl!("(data: string): void"),
        decl!("`WebView`: sends `data` to the page (a `message` event on `window`)."),
    ),
    (
        "sendInput",
        1,
        decl!(
            "(input: { type: \"click\"; x: number; y: number } | { type: \"text\"; text: string } | { type: \"key\"; key: \"Enter\" | \"Tab\" | \"Escape\" | \"Backspace\" }): void"
        ),
        decl!(
            "`WebView`: gives the page input as the user's own, so its events are trusted (`isTrusted`), which `injectJavaScript` cannot do: a click at a point of the viewport in CSS pixels (as `getBoundingClientRect()` reports), text typed into what has the page's focus, or a key. A click's events can still be on their way when the next call starts: let it settle (a frame or so) before typing after it. It takes the keyboard focus for the web view. Needs `\"webview\": { \"input\": true }` in `nsh.json`'s capabilities, also when the app declares none. macOS only for now; elsewhere it does nothing (`WebView.inputAvailable()` tells)."
        ),
    ),
    (
        "load",
        1,
        decl!("(options: { src: string; headers?: Record<string, string> }): void"),
        decl!(
            "`WebView`: loads `src`, sending `headers` with the page's own request only, not with its images, scripts or other subresources, its later navigations or reloads; e.g. `Authorization` for a signed-in page, without putting the token in the URL. The page then shows as with `src` (a later change of the `src` prop loads that instead). Its host must be one `webview.hosts` allows, else nothing loads. A header whose name is not an HTTP token or whose value holds a line break throws. Header values are not logged. macOS, iOS, Android, Windows, Linux and the GPUI backend send them; the browser backend has no way to and does nothing."
        ),
    ),
    (
        "seek",
        1,
        decl!("(seconds: number): void"),
        decl!("`Video`: jumps to `seconds`."),
    ),
    (
        "captureFrame",
        1,
        decl!("(options?: { request?: string; time?: number }): void"),
        decl!(
            "`Video`: captures a PNG frame (at `time` seconds on macOS/iOS/Web, or the currently decoded frame on Windows/Linux/Android) and reports it to `onFrameCapture`."
        ),
    ),
];

/// A node method: `this` is the node, data the method's name.
unsafe extern "C" fn node_method(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (the name); arguments are borrowed; values
    // made here are freed.
    let Some(name) = to_string(cx, unsafe { *data }) else {
        return qjs::JS_EXCEPTION;
    };
    if name == "evaluate" {
        return crate::components::evaluate(
            cx,
            node_id(cx, this),
            arg(argc, argv, 0),
            arg(argc, argv, 1),
        );
    }
    let Some(id) = node_id(cx, this) else {
        return throw_type(cx, "nsh: not a node");
    };
    if name == "measure" {
        return crate::components::measure(cx, id);
    }
    if name == "measureScrollPosition" {
        return crate::components::measure_scroll_position(cx, id);
    }
    let a0 = arg(argc, argv, 0);
    let number = |v: JsValue| -> JsValue {
        let mut n = 0f64;
        unsafe { qjs::JS_ToFloat64(cx, &mut n, v) };
        qjs::JS_NewFloat64(n)
    };
    let field = |obj: JsValue, key: &CStr| -> JsValue {
        unsafe {
            if qjs::JS_IsObject(obj) {
                qjs::JS_GetPropertyStr(cx, obj, key.as_ptr())
            } else {
                UNDEFINED
            }
        }
    };
    let (command, argument) = unsafe {
        match name.as_str() {
            "setSelection" => {
                let o = qjs::JS_NewObject(cx);
                let start = number(a0);
                let a1 = arg(argc, argv, 1);
                let end = if qjs::JS_IsUndefined(a1) {
                    start
                } else {
                    number(a1)
                };
                qjs::JS_SetPropertyStr(cx, o, c"start".as_ptr(), start);
                qjs::JS_SetPropertyStr(cx, o, c"end".as_ptr(), end);
                ("setSelection", o)
            }
            "command" => {
                let o = qjs::JS_NewObject(cx);
                qjs::JS_SetPropertyStr(cx, o, c"name".as_ptr(), qjs::JS_DupValue(cx, a0));
                qjs::JS_SetPropertyStr(
                    cx,
                    o,
                    c"args".as_ptr(),
                    qjs::JS_DupValue(cx, arg(argc, argv, 1)),
                );
                ("native", o)
            }
            "scrollToOffset" => {
                let o = qjs::JS_NewObject(cx);
                let offset = field(a0, c"offset");
                qjs::JS_SetPropertyStr(cx, o, c"x".as_ptr(), qjs::JS_DupValue(cx, offset));
                qjs::JS_SetPropertyStr(cx, o, c"y".as_ptr(), offset);
                qjs::JS_SetPropertyStr(cx, o, c"animated".as_ptr(), field(a0, c"animated"));
                ("scrollTo", o)
            }
            // The phase `update` of a layout animation sent to this node.
            "animateLayout" => {
                let o = qjs::JS_NewObject(cx);
                let update = if qjs::JS_IsObject(a0) {
                    qjs::JS_DupValue(cx, a0)
                } else {
                    qjs::JS_NewObject(cx)
                };
                qjs::JS_SetPropertyStr(cx, o, c"update".as_ptr(), update);
                ("layoutAnimation", o)
            }
            "scrollToEnd" if qjs::JS_IsUndefined(a0) => ("scrollToEnd", qjs::JS_NewObject(cx)),
            other => (
                NODE_METHODS
                    .iter()
                    .find(|(n, ..)| *n == other)
                    .map_or("", |(n, ..)| *n),
                qjs::JS_DupValue(cx, a0),
            ),
        }
    };
    // SAFETY: a context reference for the decoder, which takes `argument`.
    let js_cx = unsafe { Ctx::from_raw(std::ptr::NonNull::new_unchecked(cx)) };
    let value = unsafe { Value::from_raw(js_cx, argument) };
    match crate::protocol::decode_command(command, value) {
        Ok(Some(command)) => dom(cx)
            .push(cx, Op::Command { id, command })
            .err()
            .unwrap_or(UNDEFINED),
        Ok(None) => UNDEFINED,
        Err(rquickjs::Error::Exception) => qjs::JS_EXCEPTION,
        Err(e) => throw_type(cx, &format!("nsh: {name}: {e}")),
    }
}

/// Makes the root view's object (after the state is installed).
pub(crate) fn init(raw: *mut JsContext) {
    let root = new_node(raw, ROOT, false, None);
    dom(raw).root.set(root);
}

/// A new node object for id `id` (owned).
fn new_node(cx: *mut JsContext, id: NodeId, text: bool, tag: Option<Tag>) -> JsValue {
    let d = dom(cx);
    if tag == Some(Tag::Modal) {
        d.dialogs.set(d.dialogs.get() + 1);
    }
    let data = Box::into_raw(Box::new(NodeData {
        id,
        text,
        tag,
        popped: UNDEFINED,
        touch: Vec::new(),
        pan_gated: false,
        selection_menu: false,
        retained: Vec::new(),
        parent: DETACHED,
        children: Vec::new(),
        handlers: Vec::new(),
        content: DETACHED,
        places: false,
        object: UNDEFINED,
        owner: reactive::owner_handle(cx),
    }));
    // SAFETY: a registered class; the opaque is the boxed data, freed by
    // the finalizer.
    let obj = unsafe {
        let obj = qjs::JS_NewObjectClass(cx, d.classes.node as _);
        qjs::JS_SetOpaque(obj, data as *mut c_void);
        (*data).object = obj;
        obj
    };
    let index = (id >> 1) as usize;
    d.nodes.borrow_mut().insert(index, data);
    obj
}

/// Logs `message` with the VM's warnings (once), as a host prop's.
pub(crate) fn warn(cx: *mut JsContext, message: String) {
    dom(cx).shared.warnings.borrow_mut().warn(message);
}

/// Logs what `warnings` collected, with the VM's (each once).
pub(crate) fn merge_warnings(cx: *mut JsContext, warnings: crate::protocol::Warnings) {
    dom(cx).shared.warnings.borrow_mut().merge(warnings);
}

/// Node `id`'s object (owned), or `null` once JS let it go.
pub(crate) fn node_value(cx: *mut JsContext, id: NodeId) -> JsValue {
    let p = dom(cx).by_id(id);
    if p.is_null() {
        return qjs::JS_NULL;
    }
    // SAFETY: live node data (it leaves the table when its object is
    // finalized); the object is live while it is there.
    unsafe { qjs::JS_DupValue(cx, (*p).object) }
}

/// The id of node object `v`, if it is one.
pub(crate) fn node_id(cx: *mut JsContext, v: JsValue) -> Option<NodeId> {
    let p = node_ptr(cx, v);
    // SAFETY: live node data.
    (!p.is_null()).then(|| unsafe { (*p).id })
}

/// Keeps `value` (borrowed; objects only) alive with node `node` under
/// `key`, replacing what it kept there: the animated values a view reads.
pub(crate) fn retain(cx: *mut JsContext, node: JsValue, key: &'static str, value: JsValue) {
    let p = node_ptr(cx, node);
    if !p.is_null() {
        retain_in(cx, p, key.into(), value);
    }
}

/// Whether the value the node keeps under `key` is an animated value.
fn retains_animated(cx: *mut JsContext, p: *mut NodeData, key: &str) -> bool {
    // SAFETY: live node data; the reader gets its own reference, so no
    // borrow is held while it reads (a getter may run JS).
    let kept = unsafe {
        (*p).retained
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| qjs::JS_DupValue(cx, *v))
    };
    let Some(kept) = kept else {
        return false;
    };
    // SAFETY: a context reference for the reader, which owns `kept`.
    let kept =
        unsafe { Value::from_raw(Ctx::from_raw(std::ptr::NonNull::new_unchecked(cx)), kept) };
    crate::protocol::animated_value(&kept).is_some()
}

fn retain_in(
    cx: *mut JsContext,
    p: *mut NodeData,
    key: std::borrow::Cow<'static, str>,
    value: JsValue,
) {
    // SAFETY: live node data; the node owns a dup; the old one is freed
    // after the borrow ends (its finalizer may run).
    let old = unsafe {
        let retained = &mut (*p).retained;
        let old = retained
            .iter()
            .position(|(k, _)| *k == key)
            .map(|i| retained.remove(i).1);
        if qjs::JS_IsObject(value) {
            retained.push((key, qjs::JS_DupValue(cx, value)));
        }
        old
    };
    if let Some(old) = old {
        // SAFETY: the value the node owned.
        unsafe { qjs::JS_FreeValue(cx, old) };
    }
}

/// The host's shared state.
pub(crate) fn shared(cx: *mut JsContext) -> Rc<Shared> {
    dom(cx).shared.clone()
}

/// `merge(...values)` (borrowed): a new object (owned).
pub(crate) fn merge_values(cx: *mut JsContext, values: &mut [JsValue]) -> JsValue {
    // SAFETY: borrowed arguments, as `merge` takes them.
    unsafe { merge(cx, UNDEFINED, values.len() as c_int, values.as_mut_ptr()) }
}

/// The surface's root node (borrowed).
pub(crate) fn root_value(cx: *mut JsContext) -> JsValue {
    dom(cx).root.get()
}

/// Queues `op` (for the components' glue).
pub(crate) fn push_op(cx: *mut JsContext, op: Op) -> Result<(), JsValue> {
    dom(cx).push(cx, op)
}

/// A new host element (owned).
pub(crate) fn create_element(cx: *mut JsContext, tag: Tag) -> Result<JsValue, JsValue> {
    let id = next_id(cx);
    dom(cx).push(cx, Op::Create { id, tag })?;
    Ok(new_node(cx, id, false, Some(tag)))
}

/// The tag of element `v`, if it is one.
pub(crate) fn node_tag(cx: *mut JsContext, v: JsValue) -> Option<Tag> {
    let p = node_ptr(cx, v);
    // SAFETY: live node data.
    if p.is_null() {
        None
    } else {
        unsafe { (*p).tag }
    }
}

/// Sets screen `v`'s callback for a native pop to `f` (borrowed).
pub(crate) fn set_popped(cx: *mut JsContext, v: JsValue, f: JsValue) {
    let p = node_ptr(cx, v);
    if p.is_null() {
        return;
    }
    // SAFETY: live node data; the node owns a dup; the old one is freed.
    unsafe {
        let old = std::mem::replace(&mut (*p).popped, qjs::JS_DupValue(cx, f));
        qjs::JS_FreeValue(cx, old);
    }
}

/// Screen `v`'s callback for a native pop (owned), if set.
pub(crate) fn popped(cx: *mut JsContext, v: JsValue) -> JsValue {
    let p = node_ptr(cx, v);
    if p.is_null() {
        return UNDEFINED;
    }
    // SAFETY: a dup of what the node owns.
    unsafe { qjs::JS_DupValue(cx, (*p).popped) }
}

/// [`spread`] of `props` onto `node` without the keys `skip`.
pub(crate) fn spread_except(
    cx: *mut JsContext,
    node: JsValue,
    props: JsValue,
    skip: &[&str],
) -> Result<(), JsValue> {
    let mut keys: Vec<JsValue> = skip
        .iter()
        // SAFETY: new strings the array takes.
        .map(|k| unsafe { qjs::JS_NewStringLen(cx, k.as_ptr().cast(), k.len() as _) })
        .collect();
    let skip = unsafe { qjs::JS_NewArrayFrom(cx, keys.len() as c_int, keys.as_mut_ptr()) };
    let mut data = [node, props, skip];
    // SAFETY: the function keeps dups of `data`; ours is freed.
    let func =
        unsafe { qjs::JS_NewCFunctionData(cx, Some(spread_run), 1, 1, 3, data.as_mut_ptr()) };
    unsafe { qjs::JS_FreeValue(cx, skip) };
    let r = reactive::render_effect(cx, func);
    unsafe { qjs::JS_FreeValue(cx, r) };
    let r = reactive::finish_value(cx, UNDEFINED);
    if unsafe { qjs::JS_IsException(r) } {
        Err(r)
    } else {
        Ok(())
    }
}

/// Sets prop `name` of `node` (borrowed values) to `value`.
pub(crate) fn set_prop_value(
    cx: *mut JsContext,
    node: JsValue,
    name: &str,
    value: JsValue,
) -> Result<(), JsValue> {
    set_prop(cx, node, name, value, UNDEFINED)
}

/// Sets prop `name` of `node` from `prev` to `value` (borrowed values).
pub(crate) fn set_prop_with_prev(
    cx: *mut JsContext,
    node: JsValue,
    name: &str,
    value: JsValue,
    prev: JsValue,
) -> Result<(), JsValue> {
    set_prop(cx, node, name, value, prev)
}

/// Sets node `id`'s handler of `event` to `f` (borrowed; not a function:
/// none).
pub(crate) fn set_handler(
    cx: *mut JsContext,
    id: NodeId,
    event: EventKind,
    f: JsValue,
) -> Result<(), JsValue> {
    let p = dom(cx).by_id(id);
    if p.is_null() {
        return Ok(());
    }
    set_event(cx, p, event, f)
}

/// Inserts `value` into `parent` before `marker` (as `insert`).
pub(crate) fn insert_value_at(
    cx: *mut JsContext,
    parent: JsValue,
    value: JsValue,
    marker: Option<JsValue>,
) -> Result<(), JsValue> {
    insert_value(cx, parent, value, marker)
}

/// Removes node `child` from `parent`.
pub(crate) fn remove_node(
    cx: *mut JsContext,
    parent: JsValue,
    child: JsValue,
) -> Result<(), JsValue> {
    remove_child(cx, parent, child)
}

/// Moves node `child` into `parent` before `before`.
pub(crate) fn insert_node(
    cx: *mut JsContext,
    parent: JsValue,
    child: JsValue,
    before: Option<JsValue>,
) -> Result<(), JsValue> {
    insert_before(cx, parent, child, before)
}

/// How many removed dialogs' `onDismiss` handlers wait for their dismissal
/// at most (a dialog removed before it was presented never gets one).
const MAX_DISMISSED: usize = 16;

fn next_id(cx: *mut JsContext) -> NodeId {
    let d = dom(cx);
    let id = d.next_id.get();
    d.next_id.set(id + 2);
    id
}

unsafe extern "C" fn node_finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: the opaque of a node object is its boxed data.
    let p = unsafe { qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)) } as *mut NodeData;
    if p.is_null() {
        return;
    }
    let data = unsafe { Box::from_raw(p) };
    if let Some(state) = crate::state::of_runtime(rt) {
        // SAFETY: a projection of the live state's renderer.
        let d = unsafe { &(*state).dom };
        let index = (data.id >> 1) as usize;
        let mut nodes = d.nodes.borrow_mut();
        if nodes.get(index) == Some(&p) {
            nodes.remove(index);
        }
        drop(nodes);
        if data.id != ROOT {
            // Not the op queue: a finalizer may run while it is borrowed.
            d.shared.releases.borrow_mut().push(data.id);
        }
        // Header bar handlers live as long as the page, a
        // selection menu's as long as its view.
        if data.tag == Some(Tag::Screen) || data.selection_menu {
            crate::desktop::clear_header_rt(rt, data.id);
        }
        if data.tag == Some(Tag::Modal) {
            d.dialogs.set(d.dialogs.get().saturating_sub(1));
        }
    }
    for v in data.children {
        // SAFETY: values the node owned.
        unsafe { qjs::JS_FreeValueRT(rt, v) };
    }
    for v in data
        .handlers
        .into_iter()
        .map(|(_, v)| v)
        .chain(data.touch.into_iter().map(|(_, v)| v))
        .chain(data.retained.into_iter().map(|(_, v)| v))
    {
        unsafe { qjs::JS_FreeValueRT(rt, v) };
    }
    unsafe { qjs::JS_FreeValueRT(rt, data.popped) };
}

unsafe extern "C" fn node_mark(rt: *mut qjs::JSRuntime, obj: JsValue, mark: qjs::JS_MarkFunc) {
    // SAFETY: as in the finalizer; marking reads only.
    let p = unsafe { qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)) } as *const NodeData;
    if p.is_null() {
        return;
    }
    let data = unsafe { &*p };
    for &v in &data.children {
        unsafe { qjs::JS_MarkValue(rt, v, mark) };
    }
    for &(_, v) in &data.handlers {
        unsafe { qjs::JS_MarkValue(rt, v, mark) };
    }
    for v in data
        .touch
        .iter()
        .map(|&(_, v)| v)
        .chain(data.retained.iter().map(|&(_, v)| v))
    {
        unsafe { qjs::JS_MarkValue(rt, v, mark) };
    }
    unsafe { qjs::JS_MarkValue(rt, data.popped, mark) };
}

// --- The tree mirror ----------------------------------------------------------

/// The node after `child` in its parent (`None`: the last one, or not a
/// child).
fn next_sibling(cx: *mut JsContext, child: JsValue) -> Option<JsValue> {
    let c = node_ptr(cx, child);
    if c.is_null() {
        return None;
    }
    // SAFETY: live node data, read without other references to it.
    let parent = unsafe { (*c).parent };
    let p = dom(cx).by_id(parent);
    if p.is_null() {
        return None;
    }
    let children = unsafe { &(*p).children };
    let i = children.iter().position(|&v| same(v, child))?;
    children.get(i + 1).copied()
}

/// Whether `node` is `of` or one of its ancestors.
fn is_ancestor(cx: *mut JsContext, node: NodeId, of: NodeId) -> bool {
    let d = dom(cx);
    let mut at = of;
    while at != DETACHED {
        if at == node {
            return true;
        }
        let p = d.by_id(at);
        if p.is_null() {
            return false;
        }
        // SAFETY: live node data.
        at = unsafe { (*p).parent };
    }
    false
}

/// Reports text put in an element of `tag` (`None`: the root), which does
/// not show it, once per tag: only a `<Text>` shows text. Text the source
/// holds is a compile error; this is a string an expression gives
/// (`<View>{name}</View>`).
#[cold]
fn report_unshown_text(cx: *mut JsContext, tag: Option<Tag>) {
    let d = dom(cx);
    let bit = 1u64 << tag.map_or(63, |t| t as u32);
    if d.unshown_text.get() & bit != 0 {
        return;
    }
    d.unshown_text.set(d.unshown_text.get() | bit);
    let place = match tag {
        None => "the root".to_owned(),
        Some(Tag::Cell) => "a <List> row".to_owned(),
        Some(tag) => format!("a <{tag:?}>"),
    };
    d.shared.warnings.borrow_mut().warn(format!(
        "a string in {place} is not shown: text shows in a <Text> (`<Text>{{name}}</Text>`)"
    ));
}

/// The tags text was put in unshown ([`report_unshown_text`]'s bits).
#[cfg(test)]
pub(crate) fn unshown_text_tags(cx: *mut JsContext) -> u64 {
    dom(cx).unshown_text.get()
}

/// Moves node `child` into `parent` before `before` (`None`: at the end).
fn insert_before(
    cx: *mut JsContext,
    parent: JsValue,
    child: JsValue,
    before: Option<JsValue>,
) -> Result<(), JsValue> {
    let parent = content_of(cx, parent, child);
    let (p, c) = (node_ptr(cx, parent), node_ptr(cx, child));
    if p.is_null() || c.is_null() {
        return Err(throw_type(cx, "nsh: not a node"));
    }
    if before.is_some_and(|b| same(b, child)) {
        return Ok(());
    }
    // Already there: no move.
    // SAFETY: live node data.
    if unsafe { (*c).parent == (*p).id } {
        let next = next_sibling(cx, child);
        let in_place = match (next, before) {
            (None, None) => true,
            (Some(n), Some(b)) => same(n, b),
            _ => false,
        };
        if in_place {
            return Ok(());
        }
    }
    // SAFETY: live node data; `p` and `c` differ (no node is its own
    // parent: checked below), each reached briefly.
    let (parent_id, child_id) = unsafe { ((*p).id, (*c).id) };
    if is_ancestor(cx, child_id, parent_id) {
        return Err(throw_type(cx, "nsh: a node cannot be inserted into itself"));
    }
    // SAFETY: live node data, read briefly.
    if unsafe { (*c).text && !(*p).places && (*p).tag != Some(Tag::Text) } {
        report_unshown_text(cx, unsafe { (*p).tag });
    }
    let d = dom(cx);
    // Out of its current parent (the core moves the view itself).
    let mut held = None;
    let old = unsafe { (*c).parent };
    if old != DETACHED {
        let op = d.by_id(old);
        if !op.is_null() {
            let children = unsafe { &mut (*op).children };
            if let Some(i) = children.iter().position(|&v| same(v, child)) {
                held = Some(children.remove(i));
            }
        }
    }
    let children = unsafe { &mut (*p).children };
    let (pos, before_id) = match before {
        Some(b) => match children.iter().position(|&v| same(v, b)) {
            Some(i) => (i, Some(unsafe { (*node_ptr(cx, b)).id })),
            None => (children.len(), None),
        },
        None => (children.len(), None),
    };
    // SAFETY: a dup the parent owns from now on.
    let owned = held.unwrap_or_else(|| unsafe { qjs::JS_DupValue(cx, child) });
    children.insert(pos, owned);
    unsafe { (*c).parent = parent_id };
    if old == DETACHED {
        forget_dismissals(cx, child);
    }
    d.push(
        cx,
        Op::Insert {
            parent: parent_id,
            child: child_id,
            before: before_id,
        },
    )
}

/// Where `parent`'s child `child` lives: the content container of a
/// `<Scroll>` that has one (for any child but the container), else
/// `parent` (borrowed values).
fn content_of(cx: *mut JsContext, parent: JsValue, child: JsValue) -> JsValue {
    let p = node_ptr(cx, parent);
    // SAFETY: live node data, read briefly.
    if p.is_null() || unsafe { (*p).content } == DETACHED {
        return parent;
    }
    let content = unsafe { (*p).content };
    if node_id(cx, child) == Some(content) {
        return parent;
    }
    unsafe { &(*p).children }
        .iter()
        .copied()
        .find(|&v| node_id(cx, v) == Some(content))
        .unwrap_or(parent)
}

/// The content container of `<Scroll>` `node` (borrowed), made on first
/// use: a view the scroll view's children move into, styled by
/// `contentStyle` / `contentClass` (React Native's
/// content container: `flexGrow: 1` with `justifyContent: "center"`
/// centers what is shorter than the viewport and still scrolls what is
/// longer). The browser runtime's renderer has its own
/// (`nsh-platform-web`'s `browser/dom.rs`): a change here goes there too.
fn scroll_content(cx: *mut JsContext, node: JsValue) -> Result<JsValue, JsValue> {
    let p = node_ptr(cx, node);
    // SAFETY: live node data, read briefly.
    let existing = unsafe { (*p).content };
    if existing != DETACHED {
        return Ok(content_of(cx, node, UNDEFINED));
    }
    let id = next_id(cx);
    dom(cx).push(cx, Op::Create { id, tag: Tag::View })?;
    let content = new_node(cx, id, false, Some(Tag::View));
    // The children so far move in, in order.
    let children: Vec<JsValue> = unsafe { &(*p).children }
        .iter()
        // SAFETY: dups held while they move.
        .map(|&v| unsafe { qjs::JS_DupValue(cx, v) })
        .collect();
    let first = children.first().copied();
    let mut result = insert_before(cx, node, content, first);
    unsafe { (*p).content = id };
    for &child in &children {
        if result.is_ok() {
            result = insert_before(cx, content, child, None);
        }
    }
    free_values(cx, children);
    // The scroll view owns it now (as its child).
    unsafe { qjs::JS_FreeValue(cx, content) };
    result.map(|()| content_of(cx, node, UNDEFINED))
}

/// A state or part style prop's value (borrowed) as the core takes it:
/// its declarations, none when it has none.
fn part_style(
    cx: *mut JsContext,
    name: &str,
    value: JsValue,
) -> Result<Option<std::rc::Rc<nsh_core::StylePatch>>, JsValue> {
    // SAFETY: a context reference for the decoder, which reads a dup.
    let js_cx = unsafe { Ctx::from_raw(std::ptr::NonNull::new_unchecked(cx)) };
    let v = unsafe { Value::from_raw(js_cx, qjs::JS_DupValue(cx, value)) };
    let mut warnings = crate::protocol::Warnings::deferred();
    let patch = crate::protocol::style_patch(&v, &mut warnings);
    dom(cx).shared.warnings.borrow_mut().merge(warnings);
    match patch {
        Ok(patch) => Ok((!patch.is_empty()).then(|| std::rc::Rc::new(patch))),
        Err(rquickjs::Error::Exception) => Err(qjs::JS_EXCEPTION),
        Err(e) => Err(throw_type(cx, &format!("nsh: prop `{name}`: {e}"))),
    }
}

/// Removes node `child` from `parent` (nothing when it is not a child).
fn remove_child(cx: *mut JsContext, parent: JsValue, child: JsValue) -> Result<(), JsValue> {
    let parent = content_of(cx, parent, child);
    let (p, c) = (node_ptr(cx, parent), node_ptr(cx, child));
    if p.is_null() || c.is_null() {
        return Ok(());
    }
    // SAFETY: live node data, reached briefly.
    let (parent_id, child_id) = unsafe { ((*p).id, (*c).id) };
    if unsafe { (*c).parent } != parent_id {
        return Ok(());
    }
    let children = unsafe { &mut (*p).children };
    let Some(i) = children.iter().position(|&v| same(v, child)) else {
        return Ok(());
    };
    let owned = children.remove(i);
    unsafe { (*c).parent = DETACHED };
    if dom(cx).dialogs.get() > 0 {
        keep_dismissals(cx, child);
    }
    let pushed = dom(cx).push(
        cx,
        Op::Remove {
            parent: parent_id,
            child: child_id,
        },
    );
    // Last: this may finalize the child.
    unsafe { qjs::JS_FreeValue(cx, owned) };
    pushed
}

/// Hands the `onDismiss` handlers of the dialogs in detached subtree
/// `node` (borrowed) to the renderer, so a removed dialog still hears its
/// dismissal (after its animation). Done here, while no collection runs,
/// not in the node's finalizer: a finalizer run by QuickJS's cycle
/// collection must not keep a value of the cycle it frees (#1643).
fn keep_dismissals(cx: *mut JsContext, node: JsValue) {
    let p = node_ptr(cx, node);
    if p.is_null() {
        return;
    }
    // SAFETY: live node data, read briefly; the handler is dup'd.
    let (id, kept) = unsafe {
        let handler = ((*p).tag == Some(Tag::Modal))
            .then(|| {
                (*p).handlers
                    .iter()
                    .find(|&&(e, _)| e == EventKind::Dismiss)
            })
            .flatten()
            .map(|&(_, h)| qjs::JS_DupValue(cx, h));
        ((*p).id, handler)
    };
    let d = dom(cx);
    if let Some(handler) = kept {
        let freed = {
            let mut dismissed = d.dismissed.borrow_mut();
            let mut freed: Vec<JsValue> = Vec::new();
            if let Some(i) = dismissed.iter().position(|&(n, _)| n == id) {
                freed.push(dismissed.remove(i).1);
            }
            dismissed.push((id, handler));
            if dismissed.len() > MAX_DISMISSED {
                freed.push(dismissed.remove(0).1);
            }
            freed
        };
        // After the borrow: freeing may finalize nodes.
        free_values(cx, freed);
    }
    // SAFETY: live node data; dups held while walking.
    let children: Vec<JsValue> = unsafe { &(*p).children }
        .iter()
        .map(|&v| unsafe { qjs::JS_DupValue(cx, v) })
        .collect();
    for &child in &children {
        keep_dismissals(cx, child);
    }
    free_values(cx, children);
}

/// Drops what [`keep_dismissals`] kept for the dialogs in subtree `node`
/// (borrowed), inserted again.
fn forget_dismissals(cx: *mut JsContext, node: JsValue) {
    let d = dom(cx);
    if d.dismissed.borrow().is_empty() {
        return;
    }
    let mut ids = Vec::new();
    collect_ids(cx, node, &mut ids);
    let freed: Vec<JsValue> = {
        let mut dismissed = d.dismissed.borrow_mut();
        let (gone, kept): (Vec<_>, Vec<_>) =
            dismissed.drain(..).partition(|(n, _)| ids.contains(n));
        *dismissed = kept;
        gone.into_iter().map(|(_, v)| v).collect()
    };
    free_values(cx, freed);
}

fn collect_ids(cx: *mut JsContext, node: JsValue, ids: &mut Vec<NodeId>) {
    let p = node_ptr(cx, node);
    if p.is_null() {
        return;
    }
    // SAFETY: live node data, read only (no JS runs).
    unsafe {
        ids.push((*p).id);
        for &child in &(*p).children {
            collect_ids(cx, child, ids);
        }
    }
}

// --- Elements, text, props -----------------------------------------------------

/// `element(tag)`: a new host element.
unsafe extern "C" fn element(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let Some(name) = to_string(cx, arg(argc, argv, 0)) else {
        return qjs::JS_EXCEPTION;
    };
    let tag = Tag::from_name(&name).unwrap_or_else(|| {
        dom(cx)
            .shared
            .warnings
            .borrow_mut()
            .warn(format!("unknown element <{name}>, rendering it as <view>"));
        Tag::View
    });
    let id = next_id(cx);
    if let Err(e) = dom(cx).push(cx, Op::Create { id, tag }) {
        return e;
    }
    new_node(cx, id, false, Some(tag))
}

/// A new text node showing `text`.
fn text_node(cx: *mut JsContext, text: String) -> Result<JsValue, JsValue> {
    let id = next_id(cx);
    dom(cx).push(cx, Op::CreateText { id, text })?;
    Ok(new_node(cx, id, true, None))
}

/// `text(value)`: a new text node.
unsafe extern "C" fn text(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let Some(s) = to_string(cx, arg(argc, argv, 0)) else {
        return qjs::JS_EXCEPTION;
    };
    text_node(cx, s).unwrap_or_else(|e| e)
}

/// `append(parent, child)`: a static child at the end.
unsafe extern "C" fn append(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let (parent, child) = (arg(argc, argv, 0), arg(argc, argv, 1));
    let result = if node_ptr(cx, child).is_null() {
        insert_value(cx, parent, child, None)
    } else {
        insert_before(cx, parent, child, None)
    };
    result.err().unwrap_or(UNDEFINED)
}

/// Sets prop `name` of node `node` to `value` (all borrowed): an event
/// handler, the platform props, the ref, or a host prop the core decodes.
fn set_prop(
    cx: *mut JsContext,
    node: JsValue,
    name: &str,
    value: JsValue,
    prev: JsValue,
) -> Result<(), JsValue> {
    let p = node_ptr(cx, node);
    if p.is_null() {
        return Err(throw_type(cx, "nsh: not a node"));
    }
    // SAFETY: live node data.
    let id = unsafe { (*p).id };
    match name {
        "children" => return Ok(()),
        "ref" => {
            apply_ref(cx, value, node)?;
            return Ok(());
        }
        // SAFETY: live node data.
        "component" | "componentSlot" => unsafe { (*p).places = true },
        "ios" | "android" | "macos" | "windows" | "desktop" | "web" => {
            return platform_props(cx, node, name, value, prev);
        }
        "contentStyle" | "contentClass" if unsafe { (*p).tag } == Some(Tag::Scroll) => {
            let content = scroll_content(cx, node)?;
            let name = if name == "contentStyle" {
                "style"
            } else {
                "class"
            };
            return set_prop(cx, content, name, value, prev);
        }
        "tooltip" if followed(cx, name, value) => return bind_prop_with(cx, node, name, value),
        _ => {}
    }
    if name == "selectionMenu" {
        // SAFETY: live node data.
        unsafe { (*p).selection_menu = true };
        return crate::desktop::set_selection_menu(cx, id, value);
    }
    if name == "headerLeftItems" || name == "headerRightItems" {
        return crate::desktop::set_header_items(cx, id, name == "headerLeftItems", value);
    }
    if let Some(prop) = nsh_core::js::host::style_patch_prop(name) {
        let prop = prop(part_style(cx, name, value)?);
        return dom(cx).push(cx, Op::SetProp { id, prop });
    }
    // SAFETY: live node data.
    if let Some(prop) = nsh_core::js::host::part_class_prop(name, unsafe { (*p).tag }) {
        // SAFETY: an inline tag check.
        let names: Box<str> = if unsafe { qjs::JS_IsString(value) } {
            string_arg(cx, value).unwrap_or_default().into()
        } else {
            Box::default()
        };
        return dom(cx).push(
            cx,
            Op::SetProp {
                id,
                prop: prop(names),
            },
        );
    }
    if let Some(prop) = crate::touch::touch_prop(name) {
        return set_touch(cx, p, prop, value);
    }
    if name == "panActivation" {
        // SAFETY: live node data; an inline check of a borrowed value.
        unsafe { (*p).pan_gated = qjs::JS_IsObject(value) };
    }
    if name.len() > 2
        && name.starts_with("on")
        && name.as_bytes()[2].is_ascii_uppercase()
        && let Some(event) = EventKind::from_handler(name)
    {
        return set_event(cx, p, event, value);
    }
    // Native animation nodes these props use (a shader's `uniforms`
    // hold them inside), and a `tooltip`'s element, stay alive with the view.
    if let Some(&key) = [
        "style",
        "pan",
        "pinch",
        "rotation",
        "scrollValue",
        "pullValue",
        "stickyHeaderOffset",
        "uniforms",
        "tooltip",
    ]
    .iter()
    .find(|k| **k == name)
    {
        retain_in(cx, p, key.into(), value);
    }
    // A native component's prop may be an animated value (an object): kept
    // under its own name until the prop changes or the view goes. Whether
    // the value it replaces was one is read from what the node kept, so the
    // binding goes whoever sets the prop (`nsh:rt`'s `prop` passes no
    // previous value).
    let was_bound = name.starts_with('$') && {
        let bound = retains_animated(cx, p, name);
        retain_in(cx, p, name.to_owned().into(), value);
        bound
    };
    // SAFETY: a context reference for the decoder, which reads `value`.
    let js_cx = unsafe { Ctx::from_raw(std::ptr::NonNull::new_unchecked(cx)) };
    let v = unsafe { Value::from_raw(js_cx, qjs::JS_DupValue(cx, value)) };
    // Decoding may run JS (getters): no borrow is held meanwhile.
    let mut warnings = crate::protocol::Warnings::deferred();
    // SAFETY: live node data.
    let tag = unsafe { (*p).tag };
    let mut decoded = crate::protocol::decode_prop(id, tag, name, v, &mut warnings);
    dom(cx).shared.warnings.borrow_mut().merge(warnings);
    if let Ok(Some(Op::SetProp { prop, .. })) = &mut decoded {
        // A `blob:` URL's bytes are in this VM: they go with the source.
        crate::web::blob::resolve_image_source(cx, prop);
    }
    // A native component's prop that was an animated value and is not any
    // more is unbound first (its new value is sent, not kept for later).
    if was_bound
        && let Ok(Some(Op::SetProp {
            prop: nsh_core::Prop::ComponentProp(key, _),
            ..
        })) = &decoded
    {
        dom(cx).push(
            cx,
            Op::SetProp {
                id,
                prop: nsh_core::Prop::ComponentPropBinding(key.clone(), None),
            },
        )?;
    }
    match decoded {
        Ok(Some(op)) => dom(cx).push(cx, op),
        Ok(None) => Ok(()),
        Err(rquickjs::Error::Exception) => Err(qjs::JS_EXCEPTION),
        Err(e) => Err(throw_type(cx, &format!("nsh: prop `{name}`: {e}"))),
    }
}

/// Whether `set_prop` follows `value` (borrowed) of prop `name` with a
/// bound prop of its own: a `tooltip` given by a function (in a development
/// bundle a component's element is its hot proxy's memo). That binding goes
/// when the computation that set the prop runs again, so such a value is
/// set again on every run, even unchanged.
fn followed(cx: *mut JsContext, name: &str, value: JsValue) -> bool {
    // SAFETY: an inline check of a borrowed value.
    name == "tooltip" && unsafe { qjs::JS_IsFunction(cx, value) } && node_ptr(cx, value).is_null()
}

/// Sets the handler of `event` on node `p` to `value` (borrowed; not a
/// function: none) and tells the core whether the node listens.
fn set_event(
    cx: *mut JsContext,
    p: *mut NodeData,
    event: EventKind,
    value: JsValue,
) -> Result<(), JsValue> {
    // SAFETY: live node data; an inline check, then a dup the node owns.
    let id = unsafe { (*p).id };
    let handler =
        unsafe { qjs::JS_IsFunction(cx, value) }.then(|| unsafe { qjs::JS_DupValue(cx, value) });
    let handlers = unsafe { &mut (*p).handlers };
    let at = handlers.iter().position(|&(e, _)| e == event);
    let (was, old) = match (at, handler) {
        (Some(i), Some(h)) => (true, Some(std::mem::replace(&mut handlers[i].1, h))),
        (Some(i), None) => (true, Some(handlers.remove(i).1)),
        (None, Some(h)) => {
            handlers.push((event, h));
            (false, None)
        }
        (None, None) => (false, None),
    };
    let now = handler.is_some();
    let pushed = if was != now {
        dom(cx).push(
            cx,
            Op::Listen {
                id,
                event,
                enabled: now,
            },
        )
    } else {
        Ok(())
    };
    if let Some(old) = old {
        unsafe { qjs::JS_FreeValue(cx, old) };
    }
    pushed
}

/// Sets touch handler `prop` of node `p` to `value` (borrowed; not a
/// function: none); the view listens to touches while it has any.
fn set_touch(
    cx: *mut JsContext,
    p: *mut NodeData,
    prop: u8,
    value: JsValue,
) -> Result<(), JsValue> {
    // SAFETY: live node data; an inline check, then a dup the node owns.
    let id = unsafe { (*p).id };
    let handler =
        unsafe { qjs::JS_IsFunction(cx, value) }.then(|| unsafe { qjs::JS_DupValue(cx, value) });
    let touch = unsafe { &mut (*p).touch };
    let before = !touch.is_empty();
    let old = touch
        .iter()
        .position(|&(i, _)| i == prop)
        .map(|at| touch.remove(at).1);
    if let Some(h) = handler {
        touch.push((prop, h));
    }
    let after = !touch.is_empty();
    let pushed = if before != after {
        dom(cx).push(
            cx,
            Op::Listen {
                id,
                event: EventKind::Touch,
                enabled: after,
            },
        )
    } else {
        Ok(())
    };
    if let Some(old) = old {
        unsafe { qjs::JS_FreeValue(cx, old) };
    }
    pushed
}

/// Node `id`'s touch handler `prop` (owned), if it has one.
pub(crate) fn touch_handler(cx: *mut JsContext, id: NodeId, prop: u8) -> Option<JsValue> {
    let p = dom(cx).by_id(id);
    if p.is_null() {
        return None;
    }
    // SAFETY: live node data; a dup of the handler.
    unsafe { &(*p).touch }
        .iter()
        .find(|&&(i, _)| i == prop)
        .map(|&(_, h)| unsafe { qjs::JS_DupValue(cx, h) })
}

/// Whether node `id` has touch handler `prop`.
pub(crate) fn touch_handler_exists(cx: *mut JsContext, id: NodeId, prop: u8) -> bool {
    let p = dom(cx).by_id(id);
    // SAFETY: live node data.
    !p.is_null() && unsafe { &(*p).touch }.iter().any(|&(i, _)| i == prop)
}

/// Whether node `id` has any touch handler.
pub(crate) fn listens_to_touches(cx: *mut JsContext, id: NodeId) -> bool {
    let p = dom(cx).by_id(id);
    // SAFETY: live node data.
    !p.is_null() && !unsafe { &(*p).touch }.is_empty()
}

/// Whether node `id` waits for its pan (`panActivation`).
pub(crate) fn pan_gated(cx: *mut JsContext, id: NodeId) -> bool {
    let p = dom(cx).by_id(id);
    // SAFETY: live node data.
    !p.is_null() && unsafe { (*p).pan_gated }
}

/// Whether `node` is `of` or an ancestor of it.
pub(crate) fn is_ancestor_of(cx: *mut JsContext, node: NodeId, of: NodeId) -> bool {
    is_ancestor(cx, node, of)
}

/// `ios={{…}}` / `android={{…}}` / `macos={{…}}` / `windows={{…}}` /
/// `web={{…}}` / `desktop={{…}}`: the props of this platform only, each set (or cleared)
/// on its own. Desktop props apply on the desktop OSes and in
/// desktop-class browsers.
fn platform_props(
    cx: *mut JsContext,
    node: JsValue,
    name: &str,
    value: JsValue,
    prev: JsValue,
) -> Result<(), JsValue> {
    let dom = dom(cx);
    let applies = match name {
        "desktop" => dom.desktop.get(),
        other => other == dom.os.get().name(),
    };
    if !applies {
        return Ok(());
    }
    // SAFETY: property reads of live values; every value got is freed.
    unsafe {
        let keys = |obj: JsValue| -> Vec<String> {
            let mut out = Vec::new();
            if !qjs::JS_IsObject(obj) {
                return out;
            }
            let mut tab: *mut qjs::JSPropertyEnum = ptr::null_mut();
            let mut len: u32 = 0;
            if qjs::JS_GetOwnPropertyNames(
                cx,
                &mut tab,
                &mut len,
                obj,
                (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_ENUM_ONLY) as c_int,
            ) != 0
            {
                return out;
            }
            for i in 0..len as usize {
                let atom = (*tab.add(i)).atom;
                let s = qjs::JS_AtomToCStringLen(cx, std::ptr::null_mut(), atom);
                if !s.is_null() {
                    out.push(CStr::from_ptr(s).to_string_lossy().into_owned());
                    qjs::JS_FreeCString(cx, s);
                }
            }
            qjs::JS_FreePropertyEnum(cx, tab, len);
            out
        };
        let get = |obj: JsValue, key: &str| -> JsValue {
            if !qjs::JS_IsObject(obj) {
                return UNDEFINED;
            }
            let k = std::ffi::CString::new(key).unwrap_or_default();
            qjs::JS_GetPropertyStr(cx, obj, k.as_ptr())
        };
        let set = |key: &str, value, old| {
            if name == "windows" {
                set_prop(cx, node, &format!("windows.{key}"), value, old)
            } else {
                set_prop(cx, node, key, value, old)
            }
        };
        let next_keys = keys(value);
        for key in keys(prev) {
            if !next_keys.contains(&key) {
                let old = get(prev, &key);
                let r = set(&key, UNDEFINED, old);
                qjs::JS_FreeValue(cx, old);
                r?;
            }
        }
        for key in next_keys {
            let (v, old) = (get(value, &key), get(prev, &key));
            let r = set(&key, v, old);
            qjs::JS_FreeValue(cx, v);
            qjs::JS_FreeValue(cx, old);
            r?;
        }
    }
    Ok(())
}

/// `prop(node, name, value)`: a static prop.
unsafe extern "C" fn prop(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let Some(name) = to_string(cx, arg(argc, argv, 1)) else {
        return qjs::JS_EXCEPTION;
    };
    set_prop(cx, arg(argc, argv, 0), &name, arg(argc, argv, 2), UNDEFINED)
        .err()
        .unwrap_or(UNDEFINED)
}

/// A prop `name` of `node` following `get()` (all borrowed).
pub(crate) fn bind_prop_with(
    cx: *mut JsContext,
    node: JsValue,
    name: &str,
    get: JsValue,
) -> Result<(), JsValue> {
    let name = unsafe { qjs::JS_NewStringLen(cx, name.as_ptr().cast(), name.len() as _) };
    let mut args = [node, name, get];
    // SAFETY: borrowed arguments, as `bindProp` takes them.
    let r = unsafe { bind_prop(cx, UNDEFINED, 3, args.as_mut_ptr()) };
    unsafe { qjs::JS_FreeValue(cx, name) };
    if unsafe { qjs::JS_IsException(r) } {
        Err(r)
    } else {
        Ok(())
    }
}

/// `bindProp(node, name, get)`: a prop following `get()`.
unsafe extern "C" fn bind_prop(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let mut data = [arg(argc, argv, 0), arg(argc, argv, 1), arg(argc, argv, 2)];
    // SAFETY: the function keeps dups of `data`.
    let func =
        unsafe { qjs::JS_NewCFunctionData(cx, Some(bind_prop_run), 1, 0, 3, data.as_mut_ptr()) };
    let r = reactive::render_effect(cx, func);
    unsafe { qjs::JS_FreeValue(cx, r) };
    reactive::finish_value(cx, UNDEFINED)
}

/// A run of a bound prop: `prev` in, the new value out (kept by the graph).
unsafe extern "C" fn bind_prop_run(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: three data values (`bind_prop`).
    let (node, name, get) = unsafe { (*data, *data.add(1), *data.add(2)) };
    let prev = arg(argc, argv, 0);
    let next = unsafe { qjs::JS_Call(cx, get, UNDEFINED, 0, ptr::null_mut()) };
    if unsafe { qjs::JS_IsException(next) } {
        return next;
    }
    // The name is read only for an unchanged function ([`followed`]).
    if unsafe { qjs::JS_IsStrictEqual(cx, prev, next) }
        && !(unsafe { qjs::JS_IsFunction(cx, next) }
            && to_string(cx, name).is_some_and(|name| followed(cx, &name, next)))
    {
        return next;
    }
    let Some(name) = to_string(cx, name) else {
        unsafe { qjs::JS_FreeValue(cx, next) };
        return qjs::JS_EXCEPTION;
    };
    match set_prop(cx, node, &name, next, prev) {
        Ok(()) => next,
        Err(e) => {
            unsafe { qjs::JS_FreeValue(cx, next) };
            e
        }
    }
}

/// `spread(node, props)`: every prop of `props` (an object, possibly with
/// getters), followed.
unsafe extern "C" fn spread(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let mut data = [arg(argc, argv, 0), arg(argc, argv, 1)];
    // SAFETY: the function keeps dups of `data`.
    let func =
        unsafe { qjs::JS_NewCFunctionData(cx, Some(spread_run), 1, 0, 2, data.as_mut_ptr()) };
    let r = reactive::render_effect(cx, func);
    unsafe { qjs::JS_FreeValue(cx, r) };
    reactive::finish_value(cx, UNDEFINED)
}

/// A run of a spread: the previous values (an object) in, the new ones
/// out.
unsafe extern "C" fn spread_run(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: two data values (`spread`), three with magic 1
    // (`spread_except`); every value got is freed.
    unsafe {
        let (node, props) = (*data, *data.add(1));
        // A third value: keys to leave out (`spread_except`).
        let skip: Vec<String> = if magic == 1 {
            own_items(cx, *data.add(2))
                .into_iter()
                .map(|k| {
                    let s = to_string(cx, k).unwrap_or_default();
                    qjs::JS_FreeValue(cx, k);
                    s
                })
                .collect()
        } else {
            Vec::new()
        };
        let prev = arg(argc, argv, 0);
        let next = qjs::JS_NewObject(cx);
        let mut tab: *mut qjs::JSPropertyEnum = ptr::null_mut();
        let mut len: u32 = 0;
        if !qjs::JS_IsObject(props)
            || qjs::JS_GetOwnPropertyNames(
                cx,
                &mut tab,
                &mut len,
                props,
                (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_ENUM_ONLY) as c_int,
            ) != 0
        {
            return next;
        }
        let mut failed = None;
        for i in 0..len as usize {
            let atom = (*tab.add(i)).atom;
            let name = qjs::JS_AtomToCStringLen(cx, std::ptr::null_mut(), atom);
            if name.is_null() {
                failed = Some(qjs::JS_EXCEPTION);
                break;
            }
            let name_str = CStr::from_ptr(name).to_string_lossy().into_owned();
            qjs::JS_FreeCString(cx, name);
            // Left-out keys are never read: `children` is a getter that
            // builds the content, which the component renders itself (and a
            // read here would also make this effect track the content).
            if skip.contains(&name_str) {
                continue;
            }
            let v = qjs::JS_GetProperty(cx, props, atom);
            if qjs::JS_IsException(v) {
                failed = Some(v);
                break;
            }
            let old = if qjs::JS_IsObject(prev) {
                qjs::JS_GetProperty(cx, prev, atom)
            } else {
                UNDEFINED
            };
            let r = if qjs::JS_IsStrictEqual(cx, old, v) && !followed(cx, &name_str, v) {
                Ok(())
            } else {
                set_prop(cx, node, &name_str, v, old)
            };
            qjs::JS_FreeValue(cx, old);
            qjs::JS_SetProperty(cx, next, atom, v);
            if let Err(e) = r {
                failed = Some(e);
                break;
            }
        }
        qjs::JS_FreePropertyEnum(cx, tab, len);
        match failed {
            Some(e) => {
                qjs::JS_FreeValue(cx, next);
                e
            }
            None => next,
        }
    }
}

// --- Children -------------------------------------------------------------------

/// What a child value renders as.
enum Item {
    Node(JsValue),
    Text(String),
}

/// Collects what `value` (borrowed) renders as into `out` (node values
/// borrowed from `keep`, which owns what calls returned). Functions are
/// called (tracked by the running computation).
fn resolve(
    cx: *mut JsContext,
    value: JsValue,
    out: &mut Vec<Item>,
    keep: &mut Vec<JsValue>,
    depth: u32,
) -> Result<(), JsValue> {
    resolve_within(cx, value, out, keep, depth, &mut { MAX_ARRAY_ITEMS })
}

/// [`resolve`] with `budget` array items left to read.
fn resolve_within(
    cx: *mut JsContext,
    value: JsValue,
    out: &mut Vec<Item>,
    keep: &mut Vec<JsValue>,
    depth: u32,
    budget: &mut u32,
) -> Result<(), JsValue> {
    if depth > MAX_DEPTH {
        return Err(throw_type(cx, "nsh: children nested too deeply"));
    }
    // SAFETY: inline tag checks and reads of live values; returned values
    // are kept in `keep` (freed by the caller).
    unsafe {
        let tag = qjs::JS_VALUE_GET_TAG(value);
        if tag == qjs::JS_TAG_UNDEFINED || tag == qjs::JS_TAG_NULL || tag == qjs::JS_TAG_BOOL {
            return Ok(());
        }
        if qjs::JS_IsString(value) || qjs::JS_IsNumber(value) || tag == qjs::JS_TAG_BIG_INT {
            let Some(s) = to_string(cx, value) else {
                return Err(qjs::JS_EXCEPTION);
            };
            out.push(Item::Text(s));
            return Ok(());
        }
        if !node_ptr(cx, value).is_null() {
            out.push(Item::Node(value));
            return Ok(());
        }
        if qjs::JS_IsFunction(cx, value) {
            let r = qjs::JS_Call(cx, value, UNDEFINED, 0, ptr::null_mut());
            if qjs::JS_IsException(r) {
                return Err(r);
            }
            keep.push(r);
            return resolve_within(cx, r, out, keep, depth + 1, budget);
        }
        if qjs::JS_IsArray(value) {
            let Some(len) = take_len(cx, value, budget) else {
                return Err(qjs::JS_EXCEPTION);
            };
            for i in 0..len {
                let item = qjs::JS_GetPropertyUint32(cx, value, i);
                if qjs::JS_IsException(item) {
                    return Err(item);
                }
                keep.push(item);
                resolve_within(cx, item, out, keep, depth + 1, budget)?;
            }
            return Ok(());
        }
    }
    dom(cx)
        .shared
        .warnings
        .borrow_mut()
        .warn("a child that is not an element, text, array or function is not rendered".into());
    Ok(())
}

/// Turns items into node values (owned): text becomes new text nodes,
/// except a lone text over a lone text node `reuse`, which is updated.
fn materialize(
    cx: *mut JsContext,
    items: Vec<Item>,
    reuse: Option<JsValue>,
) -> Result<Vec<JsValue>, JsValue> {
    let reuse = reuse.filter(|&n| {
        let p = node_ptr(cx, n);
        // SAFETY: live node data.
        !p.is_null() && unsafe { (*p).text }
    });
    if let (Some(node), [Item::Text(_)]) = (reuse, items.as_slice()) {
        let Some(Item::Text(text)) = items.into_iter().next() else {
            unreachable!()
        };
        // SAFETY: a live text node's data.
        let id = unsafe { (*node_ptr(cx, node)).id };
        dom(cx).push(cx, Op::SetText { id, text })?;
        return Ok(vec![unsafe { qjs::JS_DupValue(cx, node) }]);
    }
    let mut nodes = Vec::with_capacity(items.len());
    for item in items {
        match item {
            // SAFETY: a dup of a live node.
            Item::Node(v) => nodes.push(unsafe { qjs::JS_DupValue(cx, v) }),
            Item::Text(text) => match text_node(cx, text) {
                Ok(v) => nodes.push(v),
                Err(e) => {
                    free_values(cx, nodes);
                    return Err(e);
                }
            },
        }
    }
    Ok(nodes)
}

fn free_values(cx: *mut JsContext, values: Vec<JsValue>) {
    for v in values {
        // SAFETY: owned values.
        unsafe { qjs::JS_FreeValue(cx, v) };
    }
}

/// Whether `value` holds a function (directly or in nested arrays): its
/// children change over time.
fn is_dynamic(cx: *mut JsContext, value: JsValue, depth: u32) -> bool {
    is_dynamic_within(cx, value, depth, &mut { MAX_ARRAY_ITEMS })
}

/// [`is_dynamic`] with `budget` array items left to read.
fn is_dynamic_within(cx: *mut JsContext, value: JsValue, depth: u32, budget: &mut u32) -> bool {
    // SAFETY: inline checks and reads of live values, each freed.
    unsafe {
        if qjs::JS_IsFunction(cx, value) {
            return true;
        }
        if depth > MAX_DEPTH || !qjs::JS_IsArray(value) {
            return false;
        }
        // Too long (or a throwing length): not dynamic; rendering it
        // reports the error.
        let Some(len) = take_len(cx, value, budget) else {
            qjs::JS_FreeValue(cx, qjs::JS_GetException(cx));
            return false;
        };
        for i in 0..len {
            let item = qjs::JS_GetPropertyUint32(cx, value, i);
            let dynamic = is_dynamic_within(cx, item, depth + 1, budget);
            qjs::JS_FreeValue(cx, item);
            if dynamic {
                return true;
            }
        }
    }
    false
}

/// Inserts `value` (borrowed) into `parent` before `marker`: once for a
/// static value, kept up to date by a render effect for a dynamic one.
fn insert_value(
    cx: *mut JsContext,
    parent: JsValue,
    value: JsValue,
    marker: Option<JsValue>,
) -> Result<(), JsValue> {
    if is_dynamic(cx, value, 0) {
        // What the insert shows now, which its effects update.
        let shown = new_array(cx, Vec::new());
        let r = if unsafe { qjs::JS_IsFunction(cx, value) } {
            insert_effect(
                cx,
                insert_run,
                [parent, marker.unwrap_or(UNDEFINED), value, shown],
            )
        } else {
            insert_items(cx, parent, marker.unwrap_or(UNDEFINED), value, shown)
        };
        unsafe { qjs::JS_FreeValue(cx, shown) };
        r?;
        // A throw in the effect is the round's error.
        let r = reactive::finish_value(cx, UNDEFINED);
        return if unsafe { qjs::JS_IsException(r) } {
            Err(r)
        } else {
            Ok(())
        };
    }
    let mut items = Vec::new();
    let mut keep = Vec::new();
    let resolved = resolve(cx, value, &mut items, &mut keep, 0);
    let result = resolved.and_then(|()| {
        let nodes = materialize(cx, items, None)?;
        let mut result = Ok(());
        for &n in &nodes {
            result = insert_before(cx, parent, n, marker);
            if result.is_err() {
                break;
            }
        }
        free_values(cx, nodes);
        result
    });
    free_values(cx, keep);
    result
}

/// A render effect of an insert running `run` with `data` (borrowed:
/// the parent, the marker, the value and the array of the nodes shown).
fn insert_effect(
    cx: *mut JsContext,
    run: unsafe extern "C" fn(
        *mut JsContext,
        JsValue,
        c_int,
        *mut JsValue,
        c_int,
        *mut JsValue,
    ) -> JsValue,
    mut data: [JsValue; 4],
) -> Result<(), JsValue> {
    // SAFETY: the function keeps dups of `data`.
    let func = unsafe { qjs::JS_NewCFunctionData(cx, Some(run), 0, 0, 4, data.as_mut_ptr()) };
    if unsafe { qjs::JS_IsException(func) } {
        return Err(func);
    }
    let r = reactive::render_effect(cx, func);
    unsafe { qjs::JS_FreeValue(cx, r) };
    Ok(())
}

/// The insert of an array holding functions (`items`, borrowed): each
/// function gets a memo of its own, so a change in one runs only that one
/// and the others' nodes stay (not made again), and one render effect
/// shows them all.
fn insert_items(
    cx: *mut JsContext,
    parent: JsValue,
    marker: JsValue,
    items: JsValue,
    shown: JsValue,
) -> Result<(), JsValue> {
    let memos = memoize_run(cx, items);
    let r = insert_effect(
        cx,
        insert_items_run,
        [parent, marker, memos.unwrap_or(items), shown],
    );
    if let Some(memos) = memos {
        unsafe { qjs::JS_FreeValue(cx, memos) };
    }
    r
}

/// For an array of children holding functions, a copy with a memo for each
/// function (owned), made under the running owner; `None` otherwise.
fn memoize_run(cx: *mut JsContext, value: JsValue) -> Option<JsValue> {
    // SAFETY: reads of a live value.
    if unsafe { !qjs::JS_IsArray(value) } {
        return None;
    }
    let Some(items) = array_items(cx, value) else {
        // Too long: left as it is, and rendering it reports the error.
        // SAFETY: frees the pending exception.
        unsafe { qjs::JS_FreeValue(cx, qjs::JS_GetException(cx)) };
        return None;
    };
    // SAFETY: borrowed values checked.
    let functions = items
        .iter()
        .filter(|&&v| unsafe { qjs::JS_IsFunction(cx, v) } && node_ptr(cx, v).is_null())
        .count();
    if items.len() < 2 || functions == 0 {
        free_values(cx, items);
        return None;
    }
    let items = items
        .into_iter()
        .map(|v| {
            // SAFETY: a borrowed check of an owned value.
            if unsafe { qjs::JS_IsFunction(cx, v) } && node_ptr(cx, v).is_null() {
                item_memo(cx, v)
            } else {
                v
            }
        })
        .collect();
    Some(new_array(cx, items))
}

/// A memo of `func` (owned), one function of an array of children, made
/// under the running owner (owned; an exception value when it throws).
fn item_memo(cx: *mut JsContext, func: JsValue) -> JsValue {
    let mut data = [func];
    // SAFETY: the function keeps a dup of `func`, which is then freed.
    let run = unsafe { qjs::JS_NewCFunctionData(cx, Some(item_run), 0, 0, 1, data.as_mut_ptr()) };
    unsafe { qjs::JS_FreeValue(cx, func) };
    if unsafe { qjs::JS_IsException(run) } {
        return run;
    }
    // The memo takes the function.
    reactive::memo(cx, run, false)
}

/// A run of an [`item_memo`]: calls its function, and gives a function it
/// returns (an `<If>` whose branch is an expression returns one) a memo of
/// its own, under this one. Called by the array's effect instead, that
/// function would run again, and make its nodes again, whenever any other
/// item of the array changes; called by this memo, a change in what it
/// reads would run this function again too (a component's `children`
/// getter: the component made again).
unsafe extern "C" fn item_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`item_memo`).
    let r = unsafe { qjs::JS_Call(cx, *data, UNDEFINED, 0, ptr::null_mut()) };
    // SAFETY: inline checks of a live value.
    if unsafe { !qjs::JS_IsException(r) && qjs::JS_IsFunction(cx, r) } && node_ptr(cx, r).is_null()
    {
        return item_memo(cx, r);
    }
    // An array holding functions (a component's `children` shown beside a
    // branch of its own, `{cond ? a : b}{props.children}`): each gets a memo
    // too, as `insert_run` gives them, or the array's effect would call
    // them all, and make their nodes again, when any one of them changes.
    if unsafe { qjs::JS_IsArray(r) }
        && let Some(memos) = memoize_run(cx, r)
    {
        // SAFETY: the copy holds what it needs of `r`.
        unsafe { qjs::JS_FreeValue(cx, r) };
        return memos;
    }
    r
}

/// `insert(parent, value, marker)`: children before `marker` (or at the
/// end).
unsafe extern "C" fn insert(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let marker = arg(argc, argv, 2);
    let marker = (!node_ptr(cx, marker).is_null()).then_some(marker);
    insert_value(cx, arg(argc, argv, 0), arg(argc, argv, 1), marker)
        .err()
        .unwrap_or(UNDEFINED)
}

/// The values of the app's array `array` (owned), empty for other values;
/// `None` (an exception pending) when its length throws or is longer than
/// [`MAX_ARRAY_ITEMS`].
fn array_items(cx: *mut JsContext, array: JsValue) -> Option<Vec<JsValue>> {
    // SAFETY: a type check of a live value.
    if unsafe { !qjs::JS_IsArray(array) } {
        return Some(Vec::new());
    }
    // The length is read once: a proxy's could change between reads.
    let len = take_len(cx, array, &mut { MAX_ARRAY_ITEMS })?;
    // SAFETY: reads of a live array.
    Some(
        (0..len)
            .map(|i| unsafe { qjs::JS_GetPropertyUint32(cx, array, i) })
            .collect(),
    )
}

/// The values of array `array` (owned), empty for other values: for arrays
/// the renderer made itself (what a place shows), as long as what they
/// hold.
fn own_items(cx: *mut JsContext, array: JsValue) -> Vec<JsValue> {
    let mut out = Vec::new();
    // SAFETY: reads of a live array.
    unsafe {
        if !qjs::JS_IsArray(array) {
            return out;
        }
        let mut len: i64 = 0;
        if qjs::JS_GetLength(cx, array, &mut len) != 0 {
            qjs::JS_FreeValue(cx, qjs::JS_GetException(cx));
            return out;
        }
        for i in 0..len.max(0) as u32 {
            out.push(qjs::JS_GetPropertyUint32(cx, array, i));
        }
    }
    out
}

/// A new array of `values` (taken).
fn new_array(cx: *mut JsContext, mut values: Vec<JsValue>) -> JsValue {
    // SAFETY: the array takes the values.
    unsafe { qjs::JS_NewArrayFrom(cx, values.len() as c_int, values.as_mut_ptr()) }
}

/// A run of a dynamic insert of a function: calls it, tracked by this
/// effect. A function it returns (what a component whose root is an
/// `<If>` returns) gets a render effect of its own under this one, as
/// Solid's `insertExpression` does: a change in what that function reads
/// runs only it, never this one, which would call the expression again
/// and make the component again. An array holding functions gets an
/// effect of its own likewise ([`insert_items`]): a component's
/// `children` getter makes every node of the array, and a change in one
/// of its functions (an `<If>`, a ternary) must run only that one, not
/// the getter.
unsafe extern "C" fn insert_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: four data values (`insert_effect`).
    let (parent, marker, value, shown) =
        unsafe { (*data, *data.add(1), *data.add(2), *data.add(3)) };
    // SAFETY: a dup of a live value; the call's result replaces it.
    let mut value = unsafe { qjs::JS_DupValue(cx, value) };
    if unsafe { qjs::JS_IsFunction(cx, value) } && node_ptr(cx, value).is_null() {
        let r = unsafe { qjs::JS_Call(cx, value, UNDEFINED, 0, ptr::null_mut()) };
        unsafe { qjs::JS_FreeValue(cx, value) };
        if unsafe { qjs::JS_IsException(r) } {
            return r;
        }
        value = r;
        if unsafe { qjs::JS_IsFunction(cx, value) } && node_ptr(cx, value).is_null() {
            // The nested effect shows what the function gives, in this
            // insert's place; it goes when this effect runs again.
            let nested = insert_effect(cx, insert_run, [parent, marker, value, shown]);
            unsafe { qjs::JS_FreeValue(cx, value) };
            return nested.err().unwrap_or(UNDEFINED);
        }
    }
    let r = if unsafe { qjs::JS_IsArray(value) } && is_dynamic(cx, value, 0) {
        insert_items(cx, parent, marker, value, shown)
    } else {
        show(cx, parent, marker, value, shown)
    };
    unsafe { qjs::JS_FreeValue(cx, value) };
    r.err().unwrap_or(UNDEFINED)
}

/// A run of the effect of [`insert_items`]: shows the array, its functions
/// called (tracked by this effect).
unsafe extern "C" fn insert_items_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: four data values (`insert_effect`).
    let (parent, marker, items, shown) =
        unsafe { (*data, *data.add(1), *data.add(2), *data.add(3)) };
    show(cx, parent, marker, items, shown)
        .err()
        .unwrap_or(UNDEFINED)
}

/// Shows `value` (borrowed; its functions are called) in `parent` before
/// `marker` in place of the nodes `shown` holds, which then holds the new
/// ones.
fn show(
    cx: *mut JsContext,
    parent: JsValue,
    marker: JsValue,
    value: JsValue,
    shown: JsValue,
) -> Result<(), JsValue> {
    let marker = (!node_ptr(cx, marker).is_null()).then_some(marker);
    let mut items = Vec::new();
    let mut keep = Vec::new();
    if let Err(e) = resolve(cx, value, &mut items, &mut keep, 0) {
        free_values(cx, keep);
        return Err(e);
    }
    let old = own_items(cx, shown);
    // A lone text node shown again as text is updated in place.
    let reuse = match old.as_slice() {
        [only] => Some(*only),
        _ => None,
    };
    let lone_text = matches!(items.as_slice(), [Item::Text(_)]);
    let new = match materialize(cx, items, reuse.filter(|_| lone_text)) {
        Ok(new) => new,
        Err(e) => {
            free_values(cx, keep);
            free_values(cx, old);
            return Err(e);
        }
    };
    free_values(cx, keep);
    let result = reconcile(cx, parent, &old, &new, marker);
    // The old nodes are freed after the reconcile: a node it removes stays
    // alive until then.
    free_values(cx, old);
    match result {
        Ok(()) => {
            set_shown(cx, shown, new);
            Ok(())
        }
        Err(e) => {
            free_values(cx, new);
            Err(e)
        }
    }
}

/// Makes array `shown` hold `nodes` (taken) alone.
fn set_shown(cx: *mut JsContext, shown: JsValue, nodes: Vec<JsValue>) {
    // SAFETY: writes to a live array, which takes the values.
    unsafe {
        let len = qjs::JS_NewFloat64(0.0);
        qjs::JS_SetPropertyStr(cx, shown, c"length".as_ptr(), len);
        for (i, node) in nodes.into_iter().enumerate() {
            qjs::JS_SetPropertyUint32(cx, shown, i as u32, node);
        }
    }
}

/// Solid's `reconcileArrays`: changes `parent`'s children from `old` to
/// `new` (the nodes of one insert, before `marker`) with few moves.
fn reconcile(
    cx: *mut JsContext,
    parent: JsValue,
    old: &[JsValue],
    new: &[JsValue],
    marker: Option<JsValue>,
) -> Result<(), JsValue> {
    let mut a: Vec<JsValue> = old.to_vec();
    let b = new;
    let b_len = b.len();
    let (mut a_start, mut b_start) = (0usize, 0usize);
    let (mut a_end, mut b_end) = (a.len(), b_len);
    let after = match a.last() {
        Some(&last) => next_sibling(cx, last).or(marker),
        None => marker,
    };
    let mut map: Option<FxHashMap<usize, usize>> = None;
    while a_start < a_end || b_start < b_end {
        if a_start < a_end && b_start < b_end && same(a[a_start], b[b_start]) {
            a_start += 1;
            b_start += 1;
            continue;
        }
        while a_end > a_start && b_end > b_start && same(a[a_end - 1], b[b_end - 1]) {
            a_end -= 1;
            b_end -= 1;
        }
        if a_end == a_start {
            // Appends, before the first node of the placed tail. (Solid
            // takes the sibling after `b[b_start - 1]`, but a node kept
            // in place below can sit there.)
            let node = if b_end < b_len { Some(b[b_end]) } else { after };
            while b_start < b_end {
                insert_before(cx, parent, b[b_start], node)?;
                b_start += 1;
            }
        } else if b_end == b_start {
            // Removals.
            while a_start < a_end {
                if map
                    .as_ref()
                    .is_none_or(|m| !m.contains_key(&ptr_of(a[a_start])))
                {
                    remove_child(cx, parent, a[a_start])?;
                }
                a_start += 1;
            }
        } else if same(a[a_start], b[b_end - 1]) && same(b[b_start], a[a_end - 1]) {
            // A swap.
            a_end -= 1;
            let node = next_sibling(cx, a[a_end]);
            let first_next = next_sibling(cx, a[a_start]);
            insert_before(cx, parent, b[b_start], first_next)?;
            b_start += 1;
            a_start += 1;
            b_end -= 1;
            insert_before(cx, parent, b[b_end], node)?;
            a[a_end] = b[b_end];
        } else {
            let map =
                map.get_or_insert_with(|| (b_start..b_end).map(|i| (ptr_of(b[i]), i)).collect());
            match map.get(&ptr_of(a[a_start])).copied() {
                Some(index) if b_start < index && index < b_end => {
                    let mut i = a_start;
                    let mut sequence = 1;
                    loop {
                        i += 1;
                        if !(i < a_end && i < b_end) {
                            break;
                        }
                        match map.get(&ptr_of(a[i])) {
                            Some(&t) if t == index + sequence => sequence += 1,
                            _ => break,
                        }
                    }
                    if sequence > index - b_start {
                        let node = a[a_start];
                        while b_start < index {
                            insert_before(cx, parent, b[b_start], Some(node))?;
                            b_start += 1;
                        }
                    } else {
                        // Replaces a[a_start] with b[b_start]; a node that
                        // comes again later stays (it is moved then, not
                        // removed and inserted: the core would remake its
                        // view).
                        insert_before(cx, parent, b[b_start], Some(a[a_start]))?;
                        if !map.contains_key(&ptr_of(a[a_start])) {
                            remove_child(cx, parent, a[a_start])?;
                        }
                        b_start += 1;
                        a_start += 1;
                    }
                }
                Some(_) => a_start += 1,
                None => {
                    remove_child(cx, parent, a[a_start])?;
                    a_start += 1;
                }
            }
        }
    }
    Ok(())
}

// --- Components and control flow ------------------------------------------------

/// `merge(...sources)`: a new object with the own enumerable properties of
/// each source, later ones winning; getters stay getters (props spread
/// into a component stay live).
unsafe extern "C" fn merge(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    // SAFETY: property reads and definitions on live objects; descriptor
    // values are freed after use.
    unsafe {
        let target = qjs::JS_NewObject(cx);
        for i in 0..argc.max(0) as usize {
            let source = *argv.add(i);
            if !qjs::JS_IsObject(source) {
                continue;
            }
            let mut tab: *mut qjs::JSPropertyEnum = ptr::null_mut();
            let mut len: u32 = 0;
            if qjs::JS_GetOwnPropertyNames(
                cx,
                &mut tab,
                &mut len,
                source,
                (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_SYMBOL_MASK | qjs::JS_GPN_ENUM_ONLY)
                    as c_int,
            ) != 0
            {
                qjs::JS_FreeValue(cx, target);
                return qjs::JS_EXCEPTION;
            }
            for j in 0..len as usize {
                copy_property(cx, target, source, (*tab.add(j)).atom);
            }
            qjs::JS_FreePropertyEnum(cx, tab, len);
        }
        target
    }
}

/// Defines `source`'s own property `atom` on `target` as it is: a getter
/// stays a getter (props keep following what they read).
///
/// # Safety
///
/// Live objects and atom.
unsafe fn copy_property(cx: *mut JsContext, target: JsValue, source: JsValue, atom: qjs::JSAtom) {
    // SAFETY: per the contract; descriptor values are freed after use.
    unsafe {
        let mut desc = qjs::JSPropertyDescriptor {
            flags: 0,
            value: UNDEFINED,
            getter: UNDEFINED,
            setter: UNDEFINED,
        };
        if qjs::JS_GetOwnProperty(cx, &mut desc, source, atom) <= 0 {
            return;
        }
        let flags = if desc.flags & qjs::JS_PROP_GETSET as c_int != 0 {
            qjs::JS_PROP_HAS_GET | qjs::JS_PROP_HAS_SET
        } else {
            qjs::JS_PROP_HAS_VALUE | qjs::JS_PROP_HAS_WRITABLE | qjs::JS_PROP_WRITABLE
        } | qjs::JS_PROP_HAS_ENUMERABLE
            | qjs::JS_PROP_ENUMERABLE
            | qjs::JS_PROP_HAS_CONFIGURABLE
            | qjs::JS_PROP_CONFIGURABLE;
        qjs::JS_DefineProperty(
            cx,
            target,
            atom,
            desc.value,
            desc.getter,
            desc.setter,
            flags as c_int,
        );
        qjs::JS_FreeValue(cx, desc.value);
        qjs::JS_FreeValue(cx, desc.getter);
        qjs::JS_FreeValue(cx, desc.setter);
    }
}

/// `split(props, keys)`: `[picked, rest]`, the props named in `keys` and
/// the others, getters kept (a component passing the rest on).
pub(crate) unsafe extern "C" fn split(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let (source, keys) = (arg(argc, argv, 0), arg(argc, argv, 1));
    // SAFETY: reads and definitions on live objects; what is made is
    // returned or freed.
    unsafe {
        let mut names = Vec::new();
        if qjs::JS_IsArray(keys) {
            // Read natively: a sparse array is as long as it says.
            let Some(n) = checked_len(cx, keys) else {
                return qjs::JS_EXCEPTION;
            };
            for i in 0..n {
                let k = qjs::JS_GetPropertyUint32(cx, keys, i);
                let atom = qjs::JS_ValueToAtom(cx, k);
                qjs::JS_FreeValue(cx, k);
                names.push(atom);
            }
        }
        // Looked up once per property of `source`: sorted, so neither count
        // multiplies the other.
        names.sort_unstable();
        let picked = qjs::JS_NewObject(cx);
        let rest = qjs::JS_NewObject(cx);
        if qjs::JS_IsObject(source) {
            let mut tab: *mut qjs::JSPropertyEnum = ptr::null_mut();
            let mut len: u32 = 0;
            let flags = (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_SYMBOL_MASK | qjs::JS_GPN_ENUM_ONLY)
                as c_int;
            if qjs::JS_GetOwnPropertyNames(cx, &mut tab, &mut len, source, flags) == 0 {
                for j in 0..len as usize {
                    let atom = (*tab.add(j)).atom;
                    let target = if names.binary_search(&atom).is_ok() {
                        picked
                    } else {
                        rest
                    };
                    copy_property(cx, target, source, atom);
                }
                qjs::JS_FreePropertyEnum(cx, tab, len);
            }
        }
        for atom in names {
            qjs::JS_FreeAtom(cx, atom);
        }
        let mut items = [picked, rest];
        qjs::JS_NewArrayFrom(cx, 2, items.as_mut_ptr())
    }
}

/// `component(Comp, props)`: renders a component (untracked).
unsafe extern "C" fn component(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let (comp, props) = (arg(argc, argv, 0), arg(argc, argv, 1));
    let mut args = [props];
    // SAFETY: a borrowed function and argument.
    reactive::untracked_with(cx, || unsafe {
        qjs::JS_Call(cx, comp, UNDEFINED, 1, args.as_mut_ptr())
    })
}

/// `cond(when, then, otherwise)`: what `then()` renders while `when()` is
/// truthy, else what `otherwise()` renders (each branch rendered once per
/// change of truthiness, under its own owner).
unsafe extern "C" fn cond(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    // SAFETY: dups the memos and functions own.
    let when = unsafe { qjs::JS_DupValue(cx, arg(argc, argv, 0)) };
    let condition = reactive::memo(cx, when, true);
    let mut data = [condition, arg(argc, argv, 1), arg(argc, argv, 2)];
    let func = unsafe { qjs::JS_NewCFunctionData(cx, Some(cond_run), 0, 0, 3, data.as_mut_ptr()) };
    unsafe { qjs::JS_FreeValue(cx, condition) };
    let branch = reactive::memo(cx, func, false);
    reactive::finish_value(cx, branch)
}

/// `cond(when, then)` (borrowed values): `then()` while `when()` is truthy,
/// nothing otherwise (owned; an exception value when it throws).
pub(crate) fn cond_value(cx: *mut JsContext, when: JsValue, then: JsValue) -> JsValue {
    let mut args = [when, then, UNDEFINED];
    // SAFETY: borrowed arguments, as `cond` takes them.
    unsafe { cond(cx, UNDEFINED, 3, args.as_mut_ptr()) }
}

unsafe extern "C" fn cond_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: three data values (`cond`).
    let (condition, then, otherwise) = unsafe { (*data, *data.add(1), *data.add(2)) };
    let c = unsafe { qjs::JS_Call(cx, condition, UNDEFINED, 0, ptr::null_mut()) };
    if unsafe { qjs::JS_IsException(c) } {
        return c;
    }
    let truthy = unsafe { qjs::JS_ToBool(cx, c) } == 1;
    unsafe { qjs::JS_FreeValue(cx, c) };
    let branch = if truthy { then } else { otherwise };
    if !unsafe { qjs::JS_IsFunction(cx, branch) } {
        return UNDEFINED;
    }
    reactive::untracked_with(cx, || unsafe {
        qjs::JS_Call(cx, branch, UNDEFINED, 0, ptr::null_mut())
    })
}

/// A key rows are matched by: objects by identity, primitives by value.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Object(usize),
    Text(Box<str>),
    Number(u64),
    Other(i32, i64),
}

impl Key {
    fn of(cx: *mut JsContext, v: JsValue) -> Key {
        // SAFETY: inline reads of a live value.
        unsafe {
            let tag = qjs::JS_VALUE_GET_TAG(v);
            if tag == qjs::JS_TAG_OBJECT {
                Key::Object(ptr_of(v))
            } else if qjs::JS_IsString(v) {
                Key::Text(to_string(cx, v).unwrap_or_default().into())
            } else if qjs::JS_IsNumber(v) {
                let mut n = 0f64;
                qjs::JS_ToFloat64(cx, &mut n, v);
                // SameValueZero: -0 is 0, NaN is NaN.
                let n = if n == 0.0 {
                    0.0
                } else if n.is_nan() {
                    f64::NAN
                } else {
                    n
                };
                Key::Number(n.to_bits())
            } else {
                Key::Other(tag, qjs::JS_VALUE_GET_INT(v) as i64)
            }
        }
    }
}

/// How many rows an `<Each>` renders as it is made wherever they are: a
/// short one is never lazy, and a long one's first rows need no request.
const EAGER_ROWS: usize = 32;

/// A row of `each`.
struct Row {
    key: Key,
    /// The key value (owned: an object key stays alive while it names the
    /// row).
    key_value: JsValue,
    /// Signals of the row's item and index (owned); a pending row's item
    /// and index themselves.
    item: JsValue,
    index: JsValue,
    /// The row's owner.
    owner: u32,
    /// What the row rendered, or its placeholder (owned).
    output: JsValue,
    /// Not rendered yet: the id of its placeholder ([`Op::Placeholder`]),
    /// in [`Dom::pending_rows`]; 0 once rendered.
    placeholder: NodeId,
}

struct EachData {
    rows: Vec<Row>,
    /// The render function (owned), for the rows rendered later.
    render: JsValue,
    /// Read by what shows the rows, bumped when pending rows were rendered
    /// (a signal, owned).
    version: JsValue,
    /// The rows' memo and its error boundary's handle: what rows rendered
    /// later are owned under.
    owner: u32,
    boundary: (u32, u32),
    /// Runs of the rows' memo: what it returns.
    runs: u32,
}

unsafe extern "C" fn each_finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: the opaque of an each object is its boxed data.
    let p = unsafe { qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)) } as *mut EachData;
    if p.is_null() {
        return;
    }
    let data = unsafe { Box::from_raw(p) };
    if let Some(state) = crate::state::of_runtime(rt) {
        // SAFETY: a projection of the live state's renderer.
        let d = unsafe { &(*state).dom };
        let mut pending = d.pending_rows.borrow_mut();
        for row in data.rows.iter().filter(|r| r.placeholder != 0) {
            if pending.get(&row.placeholder).is_some_and(|&e| same(e, obj)) {
                pending.remove(&row.placeholder);
            }
        }
    }
    for row in data.rows {
        for v in [row.key_value, row.item, row.index, row.output] {
            unsafe { qjs::JS_FreeValueRT(rt, v) };
        }
    }
    unsafe {
        qjs::JS_FreeValueRT(rt, data.render);
        qjs::JS_FreeValueRT(rt, data.version);
    }
}

unsafe extern "C" fn each_mark(rt: *mut qjs::JSRuntime, obj: JsValue, mark: qjs::JS_MarkFunc) {
    // SAFETY: as in the finalizer; marking reads only.
    let p = unsafe { qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)) } as *const EachData;
    if p.is_null() {
        return;
    }
    let data = unsafe { &*p };
    for row in &data.rows {
        for v in [row.key_value, row.item, row.index, row.output] {
            unsafe { qjs::JS_MarkValue(rt, v, mark) };
        }
    }
    unsafe {
        qjs::JS_MarkValue(rt, data.render, mark);
        qjs::JS_MarkValue(rt, data.version, mark);
    }
}

/// `each(list, render, key)`: `render(item, index)` for each item of
/// `list()` (both accessors), one row per key (`key(item, index)`, the
/// index for `key` `"index"`, or the item itself) kept while the key
/// stays. With lazy rows ([`Dom::lazy_rows`]) a new row past the first
/// [`EAGER_ROWS`] is a placeholder until the core asks for it
/// ([`render_rows`]).
pub(crate) unsafe extern "C" fn each(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let version = reactive::new_signal(cx, qjs::JS_NewFloat64(0.0));
    // SAFETY: a new object of the each class owning its boxed data.
    let rows = unsafe {
        let obj = qjs::JS_NewObjectClass(cx, dom(cx).classes.each as _);
        let data = EachData {
            rows: Vec::new(),
            render: qjs::JS_DupValue(cx, arg(argc, argv, 1)),
            version,
            owner: 0,
            boundary: (0, 0),
            runs: 0,
        };
        qjs::JS_SetOpaque(obj, Box::into_raw(Box::new(data)) as *mut c_void);
        obj
    };
    // The rows go with the owner `each` is called under.
    let mut cleanup_data = [rows];
    let cleanup = unsafe {
        qjs::JS_NewCFunctionData(cx, Some(each_dispose), 0, 0, 1, cleanup_data.as_mut_ptr())
    };
    let mut args = [cleanup];
    let r = unsafe { reactive::on_cleanup(cx, UNDEFINED, 1, args.as_mut_ptr()) };
    unsafe {
        qjs::JS_FreeValue(cx, r);
        qjs::JS_FreeValue(cx, cleanup);
    }
    let mut data = [
        arg(argc, argv, 0),
        arg(argc, argv, 1),
        arg(argc, argv, 2),
        rows,
    ];
    let func = unsafe { qjs::JS_NewCFunctionData(cx, Some(each_run), 0, 0, 4, data.as_mut_ptr()) };
    let rows_memo = reactive::memo(cx, func, false);
    // What shows the rows: their outputs, read again when pending rows
    // are rendered, without keying the items again.
    let mut data = [rows_memo, rows];
    let func =
        unsafe { qjs::JS_NewCFunctionData(cx, Some(each_outputs), 0, 0, 2, data.as_mut_ptr()) };
    unsafe {
        qjs::JS_FreeValue(cx, rows_memo);
        qjs::JS_FreeValue(cx, rows);
    }
    let memo = reactive::memo(cx, func, false);
    reactive::finish_value(cx, memo)
}

fn each_data(cx: *mut JsContext, rows: JsValue) -> *mut EachData {
    // SAFETY: the opaque of an each object.
    unsafe { qjs::JS_GetOpaque(rows, dom(cx).classes.each) as *mut EachData }
}

/// Disposes a row (taken).
fn dispose_row(cx: *mut JsContext, row: Row) {
    if row.placeholder == 0 {
        reactive::dispose_owner(cx, row.owner);
    } else {
        dom(cx).pending_rows.borrow_mut().remove(&row.placeholder);
    }
    for v in [row.key_value, row.item, row.index, row.output] {
        // SAFETY: values the row owned.
        unsafe { qjs::JS_FreeValue(cx, v) };
    }
}

unsafe extern "C" fn each_dispose(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`each`).
    let p = each_data(cx, unsafe { *data });
    if !p.is_null() {
        let rows = std::mem::take(unsafe { &mut (*p).rows });
        for row in rows {
            dispose_row(cx, row);
        }
    }
    UNDEFINED
}

/// The placeholder of a row of `rows` (borrowed) not rendered yet, and its
/// id (owned).
fn placeholder(cx: *mut JsContext, rows: JsValue) -> Result<(JsValue, NodeId), JsValue> {
    let node = create_element(cx, Tag::View)?;
    let id = node_id(cx, node).unwrap_or(DETACHED);
    if let Err(e) = push_op(cx, Op::Placeholder { id }) {
        // SAFETY: ours.
        unsafe { qjs::JS_FreeValue(cx, node) };
        return Err(e);
    }
    dom(cx).pending_rows.borrow_mut().insert(id, rows);
    Ok((node, id))
}

/// The rows' memo: keys the items, keeps the rows of the keys that stay,
/// renders the new ones (or makes their placeholders); returns its count of
/// runs.
unsafe extern "C" fn each_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: four data values (`each`).
    let (list, render, key_fn, rows) = unsafe { (*data, *data.add(1), *data.add(2), *data.add(3)) };
    let items = unsafe { qjs::JS_Call(cx, list, UNDEFINED, 0, ptr::null_mut()) };
    if unsafe { qjs::JS_IsException(items) } {
        return items;
    }
    let items_v = array_items(cx, items);
    unsafe { qjs::JS_FreeValue(cx, items) };
    let Some(items_v) = items_v else {
        return qjs::JS_EXCEPTION;
    };
    let keyed = unsafe { qjs::JS_IsFunction(cx, key_fn) };
    // SAFETY: a borrowed value, read when it is a string.
    let by_index = !keyed
        && unsafe { qjs::JS_IsString(key_fn) }
        && to_string(cx, key_fn).as_deref() == Some("index");
    let lazy = dom(cx).lazy_rows.get();
    {
        let p = each_data(cx, rows);
        // SAFETY: live data, reached briefly.
        unsafe {
            (*p).owner = reactive::current_owner(cx);
            (*p).boundary = reactive::owner_handle(cx);
        }
    }
    let result = reactive::untracked_with(cx, || {
        let p = each_data(cx, rows);
        let old = std::mem::take(unsafe { &mut (*p).rows });
        let mut old: Vec<Option<Row>> = old.into_iter().map(Some).collect();
        let mut by_key: FxHashMap<Key, Vec<usize>> = FxHashMap::default();
        for (i, row) in old.iter().enumerate().rev() {
            let row = row.as_ref().expect("all present");
            by_key.entry(row.key.clone()).or_default().push(i);
        }
        let mut new_rows = Vec::with_capacity(items_v.len());
        let mut failed = None;
        for (i, &item) in items_v.iter().enumerate() {
            // SAFETY: calls of borrowed functions with live values; the
            // values got are owned by the row or freed.
            let key_value = if by_index {
                qjs::JS_NewFloat64(i as f64)
            } else if keyed {
                let mut args = [item, qjs::JS_NewFloat64(i as f64)];
                let k = unsafe { qjs::JS_Call(cx, key_fn, UNDEFINED, 2, args.as_mut_ptr()) };
                if unsafe { qjs::JS_IsException(k) } {
                    failed = Some(k);
                    break;
                }
                k
            } else {
                unsafe { qjs::JS_DupValue(cx, item) }
            };
            let key = Key::of(cx, key_value);
            let reused = by_key
                .get_mut(&key)
                .and_then(|v| v.pop())
                .and_then(|at| old[at].take());
            match reused {
                // Not rendered yet: its item and index as they are now.
                Some(mut row) if row.placeholder != 0 => {
                    unsafe {
                        qjs::JS_FreeValue(cx, key_value);
                        qjs::JS_FreeValue(cx, row.item);
                    }
                    row.item = unsafe { qjs::JS_DupValue(cx, item) };
                    row.index = qjs::JS_NewFloat64(i as f64);
                    new_rows.push(row);
                }
                Some(row) => {
                    unsafe { qjs::JS_FreeValue(cx, key_value) };
                    if !unsafe { qjs::JS_IsStrictEqual(cx, reactive::peek(cx, row.item), item) } {
                        reactive::set_signal(cx, row.item, unsafe { qjs::JS_DupValue(cx, item) });
                    }
                    let index = qjs::JS_NewFloat64(i as f64);
                    if !unsafe { qjs::JS_IsStrictEqual(cx, reactive::peek(cx, row.index), index) } {
                        reactive::set_signal(cx, row.index, index);
                    }
                    new_rows.push(row);
                }
                None if lazy && i >= EAGER_ROWS => match placeholder(cx, rows) {
                    Ok((output, placeholder)) => new_rows.push(Row {
                        key,
                        key_value,
                        item: unsafe { qjs::JS_DupValue(cx, item) },
                        index: qjs::JS_NewFloat64(i as f64),
                        owner: 0,
                        output,
                        placeholder,
                    }),
                    Err(e) => {
                        unsafe { qjs::JS_FreeValue(cx, key_value) };
                        failed = Some(e);
                        break;
                    }
                },
                None => {
                    let item_signal = reactive::new_signal(cx, item);
                    let index_signal = reactive::new_signal(cx, qjs::JS_NewFloat64(i as f64));
                    let (owner, output) = reactive::with_root(cx, || {
                        let mut args = [item_signal, index_signal];
                        unsafe { qjs::JS_Call(cx, render, UNDEFINED, 2, args.as_mut_ptr()) }
                    });
                    let row = Row {
                        key,
                        key_value,
                        item: item_signal,
                        index: index_signal,
                        owner,
                        output: UNDEFINED,
                        placeholder: 0,
                    };
                    if unsafe { qjs::JS_IsException(output) } {
                        dispose_row(cx, row);
                        failed = Some(output);
                        break;
                    }
                    new_rows.push(Row { output, ..row });
                }
            }
        }
        for row in old.into_iter().flatten() {
            dispose_row(cx, row);
        }
        let p = each_data(cx, rows);
        // SAFETY: live data, reached briefly.
        let runs = unsafe {
            (*p).rows = new_rows;
            (*p).runs = (*p).runs.wrapping_add(1);
            (*p).runs
        };
        failed.unwrap_or(qjs::JS_NewFloat64(runs as f64))
    });
    free_values(cx, items_v);
    result
}

/// What shows the rows of `each`: their outputs (placeholders for rows not
/// rendered yet), after the rows' memo and whenever pending rows were
/// rendered.
unsafe extern "C" fn each_outputs(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: two data values (`each`); calls of live functions, the values
    // got freed.
    unsafe {
        let (rows_memo, rows) = (*data, *data.add(1));
        let r = qjs::JS_Call(cx, rows_memo, UNDEFINED, 0, ptr::null_mut());
        if qjs::JS_IsException(r) {
            return r;
        }
        qjs::JS_FreeValue(cx, r);
        let p = each_data(cx, rows);
        if p.is_null() {
            return new_array(cx, Vec::new());
        }
        let version = qjs::JS_DupValue(cx, (*p).version);
        let r = qjs::JS_Call(cx, version, UNDEFINED, 0, ptr::null_mut());
        qjs::JS_FreeValue(cx, version);
        if qjs::JS_IsException(r) {
            return r;
        }
        qjs::JS_FreeValue(cx, r);
        let p = each_data(cx, rows);
        let outputs: Vec<JsValue> = (*p)
            .rows
            .iter()
            .map(|r| qjs::JS_DupValue(cx, r.output))
            .collect();
        new_array(cx, outputs)
    }
}

/// Renders the rows whose placeholders the core would make now
/// (`JsEvent::Rows`), in one batch: each `<Each>` shows its new rows in
/// their placeholders' places once, at the end. A row's failure goes to
/// the error boundary around its `<Each>`; `Err` (pending) when none
/// catches it.
pub(crate) fn render_rows(cx: *mut JsContext, ids: &[NodeId]) -> Result<(), JsValue> {
    // The each objects and the placeholders of theirs asked for.
    let mut groups: Vec<(JsValue, Vec<NodeId>)> = Vec::new();
    {
        let mut pending = dom(cx).pending_rows.borrow_mut();
        for &id in ids {
            let Some(each) = pending.remove(&id) else {
                continue;
            };
            match groups.iter_mut().find(|(e, _)| same(*e, each)) {
                Some((_, ids)) => ids.push(id),
                None => groups.push((each, vec![id])),
            }
        }
    }
    for (each, _) in &groups {
        // SAFETY: kept alive while its rows render.
        unsafe { qjs::JS_DupValue(cx, *each) };
    }
    // Failures with the boundaries that may catch them, taken at once so
    // the other rows render.
    let mut failures = Vec::new();
    reactive::batch_with(cx, || {
        for (each, ids) in &groups {
            for &id in ids {
                if let Err(boundary) = render_pending(cx, *each, id) {
                    // SAFETY: the exception pending, taken.
                    failures.push((unsafe { qjs::JS_GetException(cx) }, boundary));
                }
            }
            let p = each_data(cx, *each);
            if !p.is_null() {
                // SAFETY: live data; the signal is the each object's.
                let version = unsafe { (*p).version };
                let n = reactive::peek_number(cx, version).unwrap_or(0.0);
                reactive::set_signal(cx, version, qjs::JS_NewFloat64(n + 1.0));
            }
        }
    });
    free_values(cx, groups.into_iter().map(|(each, _)| each).collect());
    let r = reactive::finish_value(cx, UNDEFINED);
    if unsafe { qjs::JS_IsException(r) } {
        free_values(cx, failures.into_iter().map(|(e, _)| e).collect());
        return Err(r);
    }
    let mut uncaught = None;
    for (e, boundary) in failures {
        if uncaught.is_some() {
            // SAFETY: ours; the first one uncaught is pending.
            unsafe { qjs::JS_FreeValue(cx, e) };
            continue;
        }
        // SAFETY: the throw takes the exception.
        let thrown = unsafe { qjs::JS_Throw(cx, e) };
        if !reactive::catch_pending(cx, boundary) {
            uncaught = Some(thrown);
        }
    }
    uncaught.map_or(Ok(()), Err)
}

/// Renders the row of `each` (borrowed) whose placeholder is `id`, if it
/// is still there; `Err`: its render threw (the exception pending), with
/// the handle of the boundary that may catch it.
fn render_pending(cx: *mut JsContext, each: JsValue, id: NodeId) -> Result<(), (u32, u32)> {
    let p = each_data(cx, each);
    if p.is_null() {
        return Ok(());
    }
    // SAFETY: live data, reached briefly; the values got are dups.
    let (item, index, render, owner, boundary) = unsafe {
        let d = &*p;
        let Some(row) = d.rows.iter().find(|r| r.placeholder == id) else {
            return Ok(());
        };
        (
            qjs::JS_DupValue(cx, row.item),
            qjs::JS_DupValue(cx, row.index),
            qjs::JS_DupValue(cx, d.render),
            d.owner,
            d.boundary,
        )
    };
    let item_signal = reactive::new_signal(cx, item);
    let index_signal = reactive::new_signal(cx, index);
    // SAFETY: dups the signals hold their own of.
    unsafe {
        qjs::JS_FreeValue(cx, item);
        qjs::JS_FreeValue(cx, index);
    }
    let (root, output) = reactive::untracked_with(cx, || {
        reactive::with_root_under(cx, owner, || {
            let mut args = [item_signal, index_signal];
            // SAFETY: a call of the live render function.
            unsafe { qjs::JS_Call(cx, render, UNDEFINED, 2, args.as_mut_ptr()) }
        })
    });
    unsafe { qjs::JS_FreeValue(cx, render) };
    let failed = unsafe { qjs::JS_IsException(output) };
    // The row as it is now: what the render ran may have changed the rows.
    let p = each_data(cx, each);
    // SAFETY: live data, reached briefly; what it held is freed after.
    let replaced = unsafe {
        (*p).rows
            .iter_mut()
            .find(|r| r.placeholder == id)
            .filter(|_| !failed)
            .map(|row| {
                row.placeholder = 0;
                row.owner = root;
                [
                    std::mem::replace(&mut row.item, item_signal),
                    std::mem::replace(&mut row.index, index_signal),
                    std::mem::replace(&mut row.output, output),
                ]
            })
    };
    match replaced {
        Some(old) => {
            free_values(cx, old.to_vec());
            Ok(())
        }
        None => {
            reactive::dispose_owner(cx, root);
            // SAFETY: ours (the output an exception value when it failed).
            unsafe {
                qjs::JS_FreeValue(cx, item_signal);
                qjs::JS_FreeValue(cx, index_signal);
                if !failed {
                    qjs::JS_FreeValue(cx, output);
                }
            }
            if failed { Err(boundary) } else { Ok(()) }
        }
    }
}

// --- Context ----------------------------------------------------------------------

/// A context's default value (owned).
struct ContextData {
    default: JsValue,
}

unsafe extern "C" fn context_finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: the opaque of a context object is its boxed data.
    let p = unsafe { qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)) } as *mut ContextData;
    if !p.is_null() {
        let data = unsafe { Box::from_raw(p) };
        unsafe { qjs::JS_FreeValueRT(rt, data.default) };
    }
}

unsafe extern "C" fn context_mark(rt: *mut qjs::JSRuntime, obj: JsValue, mark: qjs::JS_MarkFunc) {
    // SAFETY: as in the finalizer.
    let p = unsafe { qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)) } as *const ContextData;
    if !p.is_null() {
        unsafe { qjs::JS_MarkValue(rt, (*p).default, mark) };
    }
}

/// Calling a context: its nearest provided value, else the default.
unsafe extern "C" fn context_call(
    cx: *mut JsContext,
    func: JsValue,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _flags: c_int,
) -> JsValue {
    if let Some(v) = reactive::lookup(cx, func) {
        return v;
    }
    // SAFETY: the opaque of a context object.
    let p = unsafe { qjs::JS_GetOpaque(func, dom(cx).classes.context) } as *const ContextData;
    if p.is_null() {
        return UNDEFINED;
    }
    unsafe { qjs::JS_DupValue(cx, (*p).default) }
}

/// Gives context `kept` the default of context `from` (development
/// updates keep a context's identity).
pub(crate) fn set_context_default(cx: *mut JsContext, kept: JsValue, from: JsValue) {
    let class = dom(cx).classes.context;
    // SAFETY: the opaques of context objects; the old default is freed.
    unsafe {
        let (k, f) = (
            qjs::JS_GetOpaque(kept, class) as *mut ContextData,
            qjs::JS_GetOpaque(from, class) as *const ContextData,
        );
        if k.is_null() || f.is_null() || std::ptr::eq(k, f) {
            return;
        }
        let old = std::mem::replace(&mut (*k).default, qjs::JS_DupValue(cx, (*f).default));
        qjs::JS_FreeValue(cx, old);
    }
}

/// `context(default)`: a context, read by calling it; `<Ctx.Provider
/// value={…}>` provides a value to what it renders.
pub(crate) unsafe extern "C" fn context(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    // SAFETY: a new object of the context class owning its boxed data; the
    // provider function keeps a dup of it.
    unsafe {
        let obj = qjs::JS_NewObjectClass(cx, dom(cx).classes.context as _);
        let data = Box::new(ContextData {
            default: qjs::JS_DupValue(cx, arg(argc, argv, 0)),
        });
        qjs::JS_SetOpaque(obj, Box::into_raw(data) as *mut c_void);
        let mut fdata = [obj];
        let provider = qjs::JS_NewCFunctionData(cx, Some(provider), 1, 0, 1, fdata.as_mut_ptr());
        qjs::JS_SetPropertyStr(cx, obj, c"Provider".as_ptr(), provider);
        obj
    }
}

/// A provider component: `{ value, children }`.
unsafe extern "C" fn provider(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`context`); the function keeps dups.
    let mut fdata = [unsafe { *data }, arg(argc, argv, 0)];
    let func =
        unsafe { qjs::JS_NewCFunctionData(cx, Some(provider_run), 0, 0, 2, fdata.as_mut_ptr()) };
    let rendered = reactive::render_effect(cx, func);
    reactive::finish_value(cx, rendered)
}

/// The provider's owner: sets the value, then renders the children in a
/// memo under it (so functions among them run with the value in reach).
unsafe extern "C" fn provider_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: two data values (`provider`); values got are freed.
    let (key, props) = unsafe { (*data, *data.add(1)) };
    reactive::untracked_with(cx, || unsafe {
        let value = qjs::JS_GetPropertyStr(cx, props, c"value".as_ptr());
        if qjs::JS_IsException(value) {
            return value;
        }
        reactive::provide(cx, key, value);
        qjs::JS_FreeValue(cx, value);
        let children = qjs::JS_GetPropertyStr(cx, props, c"children".as_ptr());
        if qjs::JS_IsException(children) {
            return children;
        }
        let mut fdata = [children];
        let func = qjs::JS_NewCFunctionData(cx, Some(children_run), 0, 0, 1, fdata.as_mut_ptr());
        qjs::JS_FreeValue(cx, children);
        reactive::memo(cx, func, false)
    })
}

/// Unwraps children: functions called (tracked), arrays flattened.
unsafe extern "C" fn children_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value.
    let children = unsafe { *data };
    let mut items = Vec::new();
    let mut keep = Vec::new();
    let resolved = resolve(cx, children, &mut items, &mut keep, 0);
    // Text stays text (the insert makes its nodes); nodes are kept.
    let out = resolved.map(|()| {
        items
            .into_iter()
            .map(|item| match item {
                // SAFETY: a dup for the array.
                Item::Node(v) => unsafe { qjs::JS_DupValue(cx, v) },
                Item::Text(t) => unsafe {
                    qjs::JS_NewStringLen(cx, t.as_ptr().cast(), t.len() as _)
                },
            })
            .collect::<Vec<_>>()
    });
    free_values(cx, keep);
    match out {
        Ok(values) => new_array(cx, values),
        Err(e) => e,
    }
}

// --- Mounting -----------------------------------------------------------------------

/// `mount(App, props)`: renders `App` into the surface; returns a function
/// that removes it.
pub(crate) unsafe extern "C" fn mount(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let d = dom(cx);
    if d.rtl.get().is_none() {
        d.send_direction();
    }
    let (app, props) = (arg(argc, argv, 0), arg(argc, argv, 1));
    // A hot update running the module again keeps what it mounted.
    if let Some(dispose) = crate::hot::reuse(cx, app, props) {
        return dispose;
    }
    let root = d.root.get();
    let windowed = {
        let env = crate::env::current(cx);
        !crate::window::is_embedded(cx)
            && !d.inline_root
            && env.os.is_desktop()
            && env.idiom != nsh_core::platform::Idiom::Terminal
    };
    // SAFETY: reads of the root's children; dups for the dispose function.
    let before: Vec<JsValue> = unsafe { &(*node_ptr(cx, root)).children }
        .iter()
        .map(|&v| unsafe { qjs::JS_DupValue(cx, v) })
        .collect();
    let (owner, result) = reactive::with_root(
        cx,
        || -> Result<Option<crate::window::Implicit>, JsValue> {
            // A standalone desktop app root is a host: its content is top-level
            // `<Window>` scenes, each with a root of its own. A released
            // app that returns views instead is the content of its first
            // window, as it was the main window's before: the runtime
            // opens that window (`main`) around it, unless the root turns
            // out to declare windows of its own.
            let mut implicit = if windowed {
                Some(crate::window::begin_implicit(cx)?)
            } else {
                None
            };
            reset_declared_windows(cx);
            // The first window's node joins the app root before the root
            // renders: what the root inserts, and the effects its dynamics
            // make, go into it rather than the invisible host. A root that
            // declares windows keeps the node as their home, unopened.
            let joined = match implicit.as_ref() {
                Some(implicit) => insert_value(cx, root, implicit.node, None),
                None => Ok(()),
            };
            if let Err(e) = joined {
                if let Some(implicit) = implicit.take() {
                    crate::window::discard_implicit(cx, implicit);
                }
                return Err(e);
            }
            let props = if unsafe { qjs::JS_IsObject(props) } {
                unsafe { qjs::JS_DupValue(cx, props) }
            } else {
                unsafe { qjs::JS_NewObject(cx) }
            };
            let mut args = [props];
            let out = reactive::untracked_with(cx, || unsafe {
                qjs::JS_Call(cx, app, UNDEFINED, 1, args.as_mut_ptr())
            });
            unsafe { qjs::JS_FreeValue(cx, props) };
            if unsafe { qjs::JS_IsException(out) } {
                if let Some(implicit) = implicit.take() {
                    crate::window::discard_implicit(cx, implicit);
                }
                return Err(out);
            }
            let parent = implicit.as_ref().map_or(root, |implicit| implicit.node);
            let r = insert_value(cx, parent, out, None);
            unsafe { qjs::JS_FreeValue(cx, out) };
            if let Err(e) = r {
                if let Some(implicit) = implicit.take() {
                    crate::window::discard_implicit(cx, implicit);
                }
                return Err(e);
            }
            Ok(implicit)
        },
    );
    let implicit = match result {
        Ok(implicit) => implicit,
        Err(e) => {
            free_values(cx, before);
            reactive::dispose_owner(cx, owner);
            return e;
        }
    };
    if let Some(implicit) = implicit {
        if declared_windows(cx) > 0 {
            // The root declares the app's windows: they live in its node,
            // which stays unopened. The old model's main window was not
            // one of an app's windows either.
            if let Err(e) = crate::window::forget_implicit(cx, implicit) {
                free_values(cx, before);
                reactive::dispose_owner(cx, owner);
                return e;
            }
        } else {
            // Views and text, or nothing: the main window a released app
            // rendered in, opened around its content.
            crate::window::finish_implicit(cx, implicit, owner);
        }
    }
    let mut data = [qjs::JS_NewFloat64(owner as f64), new_array(cx, before)];
    // SAFETY: the function keeps dups of `data`.
    let dispose =
        unsafe { qjs::JS_NewCFunctionData(cx, Some(unmount), 0, 0, 2, data.as_mut_ptr()) };
    unsafe { qjs::JS_FreeValue(cx, data[1]) };
    crate::hot::rendered(cx, app, dispose);
    reactive::finish_value(cx, dispose)
}

unsafe extern "C" fn unmount(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: two data values (`mount`).
    let (owner, before) = unsafe { (*data, *data.add(1)) };
    let mut id = 0f64;
    unsafe { qjs::JS_ToFloat64(cx, &mut id, owner) };
    reactive::dispose_owner(cx, id as u32);
    let before = own_items(cx, before);
    let root = dom(cx).root.get();
    let current: Vec<JsValue> = unsafe { &(*node_ptr(cx, root)).children }
        .iter()
        .map(|&v| unsafe { qjs::JS_DupValue(cx, v) })
        .collect();
    let mut result = UNDEFINED;
    for &c in &current {
        if !before.iter().any(|&b| same(b, c))
            && let Err(e) = remove_child(cx, root, c)
        {
            result = e;
            break;
        }
    }
    free_values(cx, current);
    free_values(cx, before);
    result
}

/// `setup(tailwind, theme, appearance, statusBar, app)`: the app's Tailwind
/// theme and the theme of the Rust components (JSON strings, or null), its
/// appearance (`"light"` / `"dark"`, or null), the status bar's default
/// (`nsh.json` `"statusBar"` as a JSON string, or null) and what `appInfo()`
/// reports (JSON, or null), before anything renders.
unsafe extern "C" fn setup(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let app = arg(argc, argv, 4);
    // SAFETY: an inline tag check.
    if unsafe { qjs::JS_IsString(app) }
        && let Some(json) = string_arg(cx, app)
    {
        crate::env::set_app_info(cx, &json);
    }
    let root = dom(cx).root.get();
    for (i, name) in ["tailwindTheme", "uiTheme"].into_iter().enumerate() {
        let v = arg(argc, argv, i);
        // SAFETY: an inline tag check.
        if unsafe { qjs::JS_IsString(v) }
            && let Err(e) = set_prop(cx, root, name, v, UNDEFINED)
        {
            return e;
        }
    }
    // The core makes the theme's tokens when the op above reaches it, after
    // this turn; the first render, in this turn, reads them already.
    let theme = arg(argc, argv, 1);
    // SAFETY: an inline tag check.
    if unsafe { qjs::JS_IsString(theme) }
        && let Some(json) = string_arg(cx, theme)
    {
        crate::env::take_theme(cx, &json);
    }
    // What this runtime cannot read (a newer NSH's) is left out.
    let status_bar = arg(argc, argv, 3);
    // SAFETY: an inline tag check.
    let status_bar = (unsafe { qjs::JS_IsString(status_bar) })
        .then(|| string_arg(cx, status_bar))
        .flatten()
        .and_then(|json| serde_json::from_str(&json).ok())
        .map(|v| nsh_core::StatusBarSetting::from_json(&v));
    if let Some(setting) = status_bar
        && let Err(e) = push_op(
            cx,
            Op::Command {
                id: nsh_core::ROOT_ID,
                command: nsh_core::Command::SetStatusBar(setting),
            },
        )
    {
        return e;
    }
    let appearance =
        crate::env::parse_appearance(&string_arg(cx, arg(argc, argv, 2)).unwrap_or_default());
    match appearance {
        Some(a) => crate::env::set_appearance(cx, a),
        None => UNDEFINED,
    }
}

// --- Events ---------------------------------------------------------------------

/// The handler node `id` has for `event` (owned), if any.
pub(crate) fn handler(cx: *mut JsContext, id: NodeId, event: EventKind) -> Option<JsValue> {
    let d = dom(cx);
    let p = d.by_id(id);
    if p.is_null() {
        // A removed dialog's dismissal: its handler, given away (owned).
        if event != EventKind::Dismiss {
            return None;
        }
        let mut dismissed = d.dismissed.borrow_mut();
        let i = dismissed.iter().position(|&(n, _)| n == id)?;
        return Some(dismissed.remove(i).1);
    }
    if event == EventKind::Dismiss {
        // A removed dialog still alive: what was kept for it goes.
        let kept = {
            let mut dismissed = d.dismissed.borrow_mut();
            dismissed
                .iter()
                .position(|&(n, _)| n == id)
                .map(|i| dismissed.remove(i).1)
        };
        if let Some(v) = kept {
            // SAFETY: a value the renderer owned, freed after the borrow.
            unsafe { qjs::JS_FreeValue(cx, v) };
        }
    }
    // SAFETY: live node data; a dup of the handler.
    unsafe { &(*p).handlers }
        .iter()
        .find(|&&(e, _)| e == event)
        .map(|&(_, h)| unsafe { qjs::JS_DupValue(cx, h) })
}

// --- The primitives as components -----------------------------------------------------

/// A component rendering host element `tag` with its props (children too
/// when `children`): what `nsh`'s `View`, `WebView`, ...
/// are as values. Their tags are made in place by the compiler; this is
/// the path of `<C />` where `C` holds one.
pub(crate) fn host_component(cx: *mut JsContext, tag: &str, children: bool) -> JsValue {
    let name = new_string(cx, tag);
    let mut data = [
        name,
        if children {
            qjs::JS_TRUE
        } else {
            qjs::JS_FALSE
        },
    ];
    // SAFETY: the function keeps dups of `data`; ours is freed.
    unsafe {
        let f = qjs::JS_NewCFunctionData(cx, Some(render_host), 1, 0, 2, data.as_mut_ptr());
        qjs::JS_FreeValue(cx, name);
        f
    }
}

fn new_string(cx: *mut JsContext, s: &str) -> JsValue {
    // SAFETY: a new string.
    unsafe { qjs::JS_NewStringLen(cx, s.as_ptr().cast(), s.len() as _) }
}

unsafe extern "C" fn render_host(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    let props = arg(argc, argv, 0);
    // SAFETY: two data values (`host_component`).
    let (tag, children) = unsafe { (*data, qjs::JS_ToBool(cx, *data.add(1)) == 1) };
    let Some(tag) = string_arg(cx, tag).and_then(|t| Tag::from_name(&t)) else {
        return UNDEFINED;
    };
    let node = match create_element(cx, tag) {
        Ok(node) => node,
        Err(e) => return e,
    };
    let skip: &[&str] = if children { &[] } else { &["children"] };
    let r = spread_except(cx, node, props, skip).and_then(|()| {
        if !children {
            return Ok(());
        }
        let reader = prop_reader(cx, props, "children");
        let r = insert_value_at(cx, node, reader, None);
        // SAFETY: ours.
        unsafe { qjs::JS_FreeValue(cx, reader) };
        r
    });
    match r {
        Ok(()) => reactive::finish_value(cx, node),
        Err(e) => {
            // SAFETY: ours.
            unsafe { qjs::JS_FreeValue(cx, node) };
            e
        }
    }
}

/// A function returning `props[key]` when called (owned).
pub(crate) fn prop_reader(cx: *mut JsContext, props: JsValue, key: &str) -> JsValue {
    let k = new_string(cx, key);
    let mut data = [props, k];
    // SAFETY: the function keeps dups of `data`; ours is freed.
    unsafe {
        let f = qjs::JS_NewCFunctionData(cx, Some(read_prop), 0, 0, 2, data.as_mut_ptr());
        qjs::JS_FreeValue(cx, k);
        f
    }
}

unsafe extern "C" fn read_prop(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: two data values (props, key); the atom is freed.
    unsafe {
        if !qjs::JS_IsObject(*data) {
            return UNDEFINED;
        }
        let key = qjs::JS_ValueToAtom(cx, *data.add(1));
        let v = qjs::JS_GetProperty(cx, *data, key);
        qjs::JS_FreeAtom(cx, key);
        v
    }
}

/// The global `If` (`<If when else>` called as a component: the compiler
/// compiles the tag itself to `cond`).
unsafe extern "C" fn if_component(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let props = arg(argc, argv, 0);
    let mut args = [
        prop_reader(cx, props, "when"),
        prop_reader(cx, props, "children"),
        prop_reader(cx, props, "else"),
    ];
    // SAFETY: `cond` keeps dups of what it uses; ours are freed.
    unsafe {
        let r = cond(cx, UNDEFINED, 3, args.as_mut_ptr());
        for v in args {
            qjs::JS_FreeValue(cx, v);
        }
        r
    }
}

/// The global `Each` (`<Each of key>` called as a component: the compiler
/// compiles the tag itself to `each`).
unsafe extern "C" fn each_component(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let props = arg(argc, argv, 0);
    // SAFETY: values got are owned; `each` keeps dups of what it uses.
    unsafe {
        let mut args = [
            prop_reader(cx, props, "of"),
            qjs::JS_GetPropertyStr(cx, props, c"children".as_ptr()),
            qjs::JS_GetPropertyStr(cx, props, c"key".as_ptr()),
        ];
        let r = if args[1..].iter().any(|v| qjs::JS_IsException(*v)) {
            qjs::JS_EXCEPTION
        } else {
            each(cx, UNDEFINED, 3, args.as_mut_ptr())
        };
        for v in args {
            qjs::JS_FreeValue(cx, v);
        }
        r
    }
}

/// The owner node `id` was made under, if it is still live: what is
/// rendered into the node later sees that owner's context.
pub(crate) fn owner_of_node(cx: *mut JsContext, id: NodeId) -> u32 {
    let p = dom(cx).by_id(id);
    if p.is_null() {
        return reactive::NONE_OWNER;
    }
    // SAFETY: live node data.
    reactive::live_owner(cx, unsafe { (*p).owner })
}

/// Hands the pending exception of a listener of node `id` to the error
/// boundary the node was made under: whether one caught it (else it stays
/// pending, as before).
pub(crate) fn catch_listener_failure(cx: *mut JsContext, id: NodeId) -> bool {
    let p = dom(cx).by_id(id);
    if p.is_null() {
        return false;
    }
    // SAFETY: live node data.
    let owner = unsafe { (*p).owner };
    reactive::catch_pending(cx, owner)
}

// --- Error boundaries -------------------------------------------------------------

/// `ErrorBoundary({ fallback, children })`: its children, or its fallback
/// once something under them failed (a component's body, a binding, an
/// effect, a listener). A function `fallback` is called with the thrown
/// value and what renders the children again (`fallback(error, reset)`),
/// whatever parameters it declares; any other fallback (an element) is
/// shown as is. What fails in the fallback goes to the
/// boundary above.
///
/// A memo shows one or the other, reading the boundary's signal (`[error]`
/// while failed): the children render in a memo of their own under it,
/// whose context names the signal (`reactive::boundary_key`), so failures
/// under it reach the boundary; the outer memo running again disposes it.
pub(crate) unsafe extern "C" fn error_boundary(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let failed = reactive::new_signal(cx, UNDEFINED);
    let mut data = [failed, arg(argc, argv, 0)];
    // SAFETY: the function keeps dups of `data`; ours is freed.
    let func =
        unsafe { qjs::JS_NewCFunctionData(cx, Some(boundary_run), 0, 0, 2, data.as_mut_ptr()) };
    unsafe { qjs::JS_FreeValue(cx, failed) };
    if unsafe { qjs::JS_IsException(func) } {
        return func;
    }
    let view = reactive::memo(cx, func, false);
    reactive::finish_value(cx, view)
}

/// A run of an `ErrorBoundary`'s memo: the fallback while its signal holds
/// an error, else a memo rendering the children.
unsafe extern "C" fn boundary_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: two data values (`error_boundary`); values got are freed.
    let (failed, props) = unsafe { (*data, *data.add(1)) };
    let state = unsafe { qjs::JS_Call(cx, failed, UNDEFINED, 0, ptr::null_mut()) };
    if unsafe { qjs::JS_IsException(state) } {
        return state;
    }
    // SAFETY: inline checks; values got are owned.
    unsafe {
        if !qjs::JS_IsArray(state) {
            qjs::JS_FreeValue(cx, state);
            let mut fdata = [failed, props];
            let func =
                qjs::JS_NewCFunctionData(cx, Some(boundary_view), 0, 0, 2, fdata.as_mut_ptr());
            if qjs::JS_IsException(func) {
                return func;
            }
            return reactive::memo(cx, func, false);
        }
        let error = qjs::JS_GetPropertyUint32(cx, state, 0);
        qjs::JS_FreeValue(cx, state);
        reactive::untracked_with(cx, || {
            let fallback = qjs::JS_GetPropertyStr(cx, props, c"fallback".as_ptr());
            if !qjs::JS_IsFunction(cx, fallback) || !node_ptr(cx, fallback).is_null() {
                qjs::JS_FreeValue(cx, error);
                return fallback;
            }
            // Every function is called with what failed and the reset,
            // whatever its parameters say (`(...args) => …` and defaults
            // count none): one that takes no arguments returns its element
            // all the same.
            let mut rdata = [failed];
            let reset =
                qjs::JS_NewCFunctionData(cx, Some(boundary_reset), 0, 0, 1, rdata.as_mut_ptr());
            let mut args = [error, reset];
            let r = qjs::JS_Call(cx, fallback, UNDEFINED, 2, args.as_mut_ptr());
            for v in [fallback, error, reset] {
                qjs::JS_FreeValue(cx, v);
            }
            r
        })
    }
}

/// The memo of an `ErrorBoundary`'s children: names the boundary in its
/// context, then renders them (untracked). A function among them gets a
/// memo of its own here, so that it runs under the boundary too.
unsafe extern "C" fn boundary_view(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: two data values (`boundary_run`); values got are owned.
    let (failed, props) = unsafe { (*data, *data.add(1)) };
    reactive::provide(cx, reactive::boundary_key(cx), failed);
    reactive::untracked_with(cx, || unsafe {
        let children = qjs::JS_GetPropertyStr(cx, props, c"children".as_ptr());
        if qjs::JS_IsException(children) {
            // Caught here, not as the memo's failure: a failed memo runs
            // again when it is read, and the children would render twice.
            reactive::catch_pending_at(cx, failed);
            return UNDEFINED;
        }
        if qjs::JS_IsFunction(cx, children) && node_ptr(cx, children).is_null() {
            return item_memo(cx, children);
        }
        match memoize_run(cx, children) {
            Some(memos) => {
                qjs::JS_FreeValue(cx, children);
                memos
            }
            None => children,
        }
    })
}

/// An `ErrorBoundary`'s `reset`: renders its children again.
unsafe extern "C" fn boundary_reset(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`boundary_run`).
    reactive::set_signal(cx, unsafe { *data }, UNDEFINED);
    reactive::finish_value(cx, UNDEFINED)
}

/// The globals of the renderer: `If` and `Each`, the control flow tags no
/// app imports.
pub(crate) fn install_globals(cx: *mut JsContext) {
    // SAFETY: the global object is ours to free; it takes the functions.
    unsafe {
        let global = qjs::JS_GetGlobalObject(cx);
        let f = reactive::new_function(cx, c"If", if_component, 1);
        qjs::JS_SetPropertyStr(cx, global, c"If".as_ptr(), f);
        let f = reactive::new_function(cx, c"Each", each_component, 1);
        qjs::JS_SetPropertyStr(cx, global, c"Each".as_ptr(), f);
        qjs::JS_FreeValue(cx, global);
    }
}

/// Gives `node` (borrowed) to ref `target` (borrowed): a signal is set to
/// it, a function called with it (untracked). False for other values,
/// which the compiled code assigns the node to (`ref={el}` with `let el`,
/// `ref={refs.input}`).
pub(crate) fn apply_ref(
    cx: *mut JsContext,
    target: JsValue,
    node: JsValue,
) -> Result<bool, JsValue> {
    match reactive::signal_kind(cx, target) {
        (true, _) => {
            // SAFETY: a dup the signal takes.
            reactive::set_signal(cx, target, unsafe { qjs::JS_DupValue(cx, node) });
            return Ok(true);
        }
        (_, true) => {
            return Err(throw_type(
                cx,
                "a ref cannot be a memo, which is read-only: give a signal, a function or a variable",
            ));
        }
        _ => {}
    }
    // SAFETY: a borrowed function, called untracked with the node.
    if unsafe { !qjs::JS_IsFunction(cx, target) } {
        return Ok(false);
    }
    let mut args = [node];
    let r = reactive::untracked_with(cx, || unsafe {
        qjs::JS_Call(cx, target, UNDEFINED, 1, args.as_mut_ptr())
    });
    if unsafe { qjs::JS_IsException(r) } {
        return Err(r);
    }
    unsafe { qjs::JS_FreeValue(cx, r) };
    Ok(true)
}

/// `ref(target, node, name)`: what compiled `ref={…}` calls with the
/// element (or a component's ref): [`apply_ref`], whether it took the
/// node. With `name`, the binding the ref names cannot be assigned (a
/// `const`, an import), so a target that takes no node is an error.
unsafe extern "C" fn ref_(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let (target, node, name) = (arg(argc, argv, 0), arg(argc, argv, 1), arg(argc, argv, 2));
    match apply_ref(cx, target, node) {
        Ok(true) => qjs::JS_TRUE,
        Ok(false) if unsafe { qjs::JS_IsString(name) } => {
            let name = to_string(cx, name).unwrap_or_default();
            throw_type(
                cx,
                &format!(
                    "ref={{{name}}}: `{name}` cannot be assigned (a const or an import) and is neither \
                     a signal nor a function: declare it with `let`, or give a signal or a function"
                ),
            )
        }
        Ok(false) => qjs::JS_FALSE,
        Err(e) => e,
    }
}

/// The exports of `nsh:rt`.
pub(crate) const RT_EXPORTS: &[crate::modules::Item] = &[
    ("element", Export::Function(element, 1), Ts::Internal),
    ("text", Export::Function(text, 1), Ts::Internal),
    ("append", Export::Function(append, 2), Ts::Internal),
    ("insert", Export::Function(insert, 3), Ts::Internal),
    ("prop", Export::Function(prop, 3), Ts::Internal),
    ("bindProp", Export::Function(bind_prop, 3), Ts::Internal),
    ("spread", Export::Function(spread, 2), Ts::Internal),
    ("component", Export::Function(component, 2), Ts::Internal),
    ("cond", Export::Function(cond, 3), Ts::Internal),
    ("each", Export::Function(each, 3), Ts::Internal),
    ("merge", Export::Function(merge, 2), Ts::Internal),
    ("list", Export::Function(crate::list::list, 1), Ts::Internal),
    ("setup", Export::Function(setup, 4), Ts::Internal),
    (
        "i18n",
        Export::Function(crate::i18n::setup, 1),
        Ts::Internal,
    ),
    ("font", Export::Function(font, 2), Ts::Internal),
    ("assetUrl", Export::Function(asset_url, 2), Ts::Internal),
    ("metaUrl", Export::Function(meta_url, 1), Ts::Internal),
    ("ref", Export::Function(ref_, 3), Ts::Internal),
    (
        "target",
        Export::Function(crate::env::set_target, 1),
        Ts::Internal,
    ),
];

native! {
    /// Imported assets use their module's directory; ordinary app assets
    /// retain the URI their host's embedded asset table names.
    fn asset_url(cx, _this, args) {
        let uri = js::to_string(cx, args.get(0))?;
        let base = args.get(1);
        let located = if js::is_nullish(base) {
            uri
        } else {
            let path = uri.strip_prefix("asset:/")
                .ok_or_else(|| js::type_error(cx, "module assets require an asset:/ URI"))?;
            let base = js::to_string(cx, base)?;
            let mut url = url::Url::parse(&base)
                .map_err(|e| js::type_error(cx, &format!("invalid module asset directory: {e}")))?;
            url.path_segments_mut()
                .map_err(|()| js::type_error(cx, "module asset directory must be a hierarchical URL"))?
                .pop_if_empty()
                .extend(path.split('/'));
            String::from(url)
        };
        js::string(cx, &located)
    }
}

/// `metaUrl(path)`: what `import.meta.url` of the app's module `path`
/// (relative to the app's directory) compiles to. The app's directory
/// is a `file:` URL where the host has one (`${pluginDir}`: a local or
/// packaged desktop app), else the page's URL (the web), else `asset:/`,
/// whose relative URLs the app's assets resolve (packaged mobile apps,
/// devices on the dev server).
unsafe extern "C" fn meta_url(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let Some(path) = string_arg(cx, arg(argc, argv, 0)) else {
        return qjs::JS_EXCEPTION;
    };
    #[cfg(not(target_arch = "wasm32"))]
    let located = dom(cx)
        .shared
        .system_paths
        .borrow()
        .plugin_dir
        .clone()
        .and_then(|dir| url::Url::from_directory_path(dir).ok());
    // A page has no directory of its own on disk.
    #[cfg(target_arch = "wasm32")]
    let located = None;
    let base = located
        .or_else(|| crate::web::web(cx).base_url.clone())
        .or_else(|| url::Url::parse("asset:/").ok());
    let url = base
        .and_then(|base| base.join(&path).ok())
        .map_or_else(|| format!("asset:/{path}"), String::from);
    match crate::web::js::string(cx, &url) {
        Ok(v) => v.take(),
        Err(_) => qjs::JS_EXCEPTION,
    }
}

/// `font(uri, family)`: what `import Inter from "./Inter.ttf"` evaluates
/// to (its family); the host registers the font before the first frame.
unsafe extern "C" fn font(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let (uri, family) = (arg(argc, argv, 0), arg(argc, argv, 1));
    let Some(uri) = string_arg(cx, uri) else {
        return qjs::JS_EXCEPTION;
    };
    dom(cx).shared.fonts.borrow_mut().push(uri);
    // SAFETY: a new reference for the caller.
    unsafe { qjs::JS_DupValue(cx, family) }
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        Command, EventKind, EventPayload, NodeId, Op, ROOT_ID, StatusBarSetting, StatusBarStyle,
    };

    use crate::Host;

    #[test]
    fn imported_asset_uris_keep_raw_names_and_scope_unicode_paths() {
        Host::new()
            .unwrap()
            .eval_source(
                r#"
            import { assetUrl } from "nsh:rt";
            const uri = "asset:/图😀 #?%.svg";
            if (assetUrl(uri) !== uri || assetUrl(uri, null) !== uri) {
                throw Error("unscoped assets must keep their canonical URI verbatim");
            }
            const scoped = assetUrl(uri, "asset:/plugin/package/");
            if (scoped !== "asset:/plugin/package/%E5%9B%BE%F0%9F%98%80%20%23%3F%25.svg") {
                throw Error(`unexpected scoped asset URI: ${scoped}`);
            }
        "#,
            )
            .unwrap();
    }

    #[test]
    fn inline_root_keeps_its_window_ref_after_opening_a_detached_main() {
        use nsh_core::platform::{Environment, Idiom, Os};

        let context = crate::with_inline_root(nsh_core::element::EngineContext::default());
        let _context = context.enter();
        let host = Host::new().unwrap();
        host.set_environment(&Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        });
        host.eval_source(
            r#"
            import { mount } from "nsh";
            import { currentWindow, Window } from "nsh/desktop";
            import { element } from "nsh:rt";
            mount(() => {
                const surface = currentWindow();
                Window.open(() => null, { id: "main" });
                if (currentWindow() !== surface) {
                    throw new Error("the detached main window replaced the inline root's ref");
                }
                return element("view");
            });
            "#,
        )
        .unwrap();
    }

    #[test]
    fn setup_only_sets_the_status_bar_from_a_json_string() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { setup } from "nsh:rt";
            setup(null, null, null, null, '{"name":"Status bar test"}');
            setup(null, null, null, '{"foreground":"light","hidden":true}');
            "#,
        )
        .unwrap();

        let mut ops = Vec::new();
        host.take_ops(&mut ops);
        let settings: Vec<_> = ops
            .into_iter()
            .filter_map(|op| match op {
                Op::Command {
                    id,
                    command: Command::SetStatusBar(setting),
                } => Some((id, setting)),
                _ => None,
            })
            .collect();
        assert_eq!(
            settings,
            [(
                ROOT_ID,
                StatusBarSetting::from(StatusBarStyle::Light).hidden(true)
            )]
        );
    }

    /// The ops since the last call, one line each (`Release` and the root's
    /// layout direction left out unless `all`).
    fn ops(host: &Host, all: bool) -> Vec<String> {
        let mut out = Vec::new();
        host.take_ops(&mut out);
        out.into_iter()
            .filter(|op| {
                all || !matches!(
                    op,
                    Op::Release { .. }
                        | Op::SetProp {
                            prop: nsh_core::Prop::LayoutDirection(_),
                            ..
                        }
                )
            })
            .map(|op| match op {
                Op::Create { id, tag } => format!("create {id} {tag:?}"),
                Op::CreateText { id, text } => format!("text {id} {text:?}"),
                Op::SetText { id, text } => format!("set text {id} {text:?}"),
                Op::Insert {
                    parent,
                    child,
                    before,
                } => match before {
                    Some(b) => format!("insert {child} into {parent} before {b}"),
                    None => format!("insert {child} into {parent}"),
                },
                Op::Remove { parent, child } => format!("remove {child} from {parent}"),
                Op::Release { id } => format!("release {id}"),
                Op::Listen { id, event, enabled } => format!("listen {id} {event:?} {enabled}"),
                Op::SetStyle { id, .. } => format!("style {id}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    /// The text JS reported with `report(value)` (a text node).
    fn reported(host: &Host) -> Vec<String> {
        let mut out = Vec::new();
        host.take_ops(&mut out);
        out.into_iter()
            .filter_map(|op| match op {
                Op::CreateText { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    const REPORT: &str = r#"
        import { text } from "nsh:rt";
        const report = (v) => text(JSON.stringify(v));
    "#;

    #[test]
    fn the_reactive_api() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            import {{ signal, computed, effect, batch, untracked, cleanup }} from "nsh";
            const log = [];
            const n = signal(1);
            const double = computed(() => n() * 2);
            effect(() => {{
                log.push(`effect ${{double()}} ${{untracked(() => n())}}`);
                cleanup(() => log.push("cleanup"));
            }});
            n.set(2);
            n.update((x) => x + 1);
            batch(() => {{ n.set(10); n.set(4); }});
            log.push(typeof n, typeof double, "set" in n, "set" in double);
            report(log);
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                r#"["effect 2 1","cleanup","effect 4 2","cleanup","effect 6 3","cleanup","effect 8 4","function","function",true,false]"#
            ]
        );
    }

    #[test]
    fn a_signals_methods_passed_on_their_own_write_it() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            import {{ signal }} from "nsh";
            const n = signal(1);
            const other = signal(0);
            const {{ set, update }} = n;
            [5].forEach(n.set);
            const first = n();
            update((x) => x + 1);
            const second = n();
            set.call(other, 9);
            const proto = Object.getPrototypeOf(n);
            let thrown = "";
            try {{ Reflect.get(proto, "set", proto)(1); }} catch (e) {{ thrown = e.message; }}
            report([first, second, n(), other(), n.set === n.set, n.set === other.set, n.set.name, thrown]);
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [r#"[5,6,9,0,true,false,"set","not a live signal"]"#]
        );
    }

    /// nsh#1325: an entry that mounts after an `await` gets one root after
    /// hot updates, also when an earlier run's `await` finishes late.
    #[test]
    fn hot_updates_replace_an_entry_mount_made_after_an_await() {
        let host = Host::new().unwrap();
        // `run` resolves when the test says so: the entry's `await`.
        host.eval_source(
            r#"
            import "nsh:hot";
            import { mount } from "nsh";
            import { element } from "nsh:rt";
            globalThis.waits = [];
            const entry = (label) => (module, exports, require) => {
                const App = __nsh_hot.component("main", "App", () => element(label), label);
                new Promise((r) => waits.push(r)).then(() => mount(App));
            };
            globalThis.entry = entry;
            __nsh_hot.define("main", entry("view"), false);
            __nsh_hot.start("main", {});
            waits.shift()();
            "#,
        )
        .unwrap();
        let first = ops(&host, false);
        assert_eq!(
            first.iter().filter(|o| o.ends_with("into 1")).count(),
            1,
            "{first:?}"
        );
        // An update: the previous root goes before the new run mounts.
        host.eval_source(r#"__nsh_hot.update({ main: entry("text") }); waits.shift()();"#)
            .unwrap();
        let second = ops(&host, false);
        assert_eq!(
            second.iter().filter(|o| o.starts_with("remove")).count(),
            1,
            "{second:?}"
        );
        assert_eq!(
            second.iter().filter(|o| o.ends_with("into 1")).count(),
            1,
            "{second:?}"
        );
        // Two updates before either `await` finishes: the late one of the
        // superseded run replaces nothing it should keep.
        host.eval_source(
            r#"
            __nsh_hot.update({ main: entry("view") });
            __nsh_hot.update({ main: entry("text") });
            waits.shift()();
            waits.shift()();
            "#,
        )
        .unwrap();
        let third = ops(&host, false);
        let inserted = third.iter().filter(|o| o.ends_with("into 1")).count();
        let removed = third.iter().filter(|o| o.starts_with("remove")).count();
        assert_eq!(inserted - removed, 0, "{third:?}");
    }

    #[test]
    fn mounting_props_events_and_text_updates() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { mount, signal } from "nsh";
            import { element, insert, prop, bindProp, append } from "nsh:rt";
            const count = signal(0);
            mount(() => {
                const v = element("view");
                prop(v, "onPress", () => count.update((c) => c + 1));
                bindProp(v, "accessibilityLabel", () => (count() > 1 ? "many" : "few"));
                const t = element("text");
                insert(t, () => count());
                append(v, t);
                return v;
            });
            "#,
        )
        .unwrap();
        assert_eq!(
            ops(&host, false),
            [
                "create 2 View",
                "listen 2 Press true",
                "SetProp { id: 2, prop: Accessibility(Label(Some(\"few\"))) }",
                "create 4 Text",
                "text 6 \"0\"",
                "insert 6 into 4",
                "insert 4 into 2",
                "insert 2 into 1",
            ]
        );
        host.dispatch_event(2, EventKind::Press, &EventPayload::None);
        assert_eq!(ops(&host, false), ["set text 6 \"1\""]);
        host.dispatch_event(2, EventKind::Press, &EventPayload::None);
        assert_eq!(
            ops(&host, false),
            [
                "SetProp { id: 2, prop: Accessibility(Label(Some(\"many\"))) }",
                "set text 6 \"2\""
            ]
        );
    }

    /// The texts made since the last call.
    fn texts(host: &Host) -> Vec<String> {
        texts_and_element(host).0
    }

    /// The texts made since the last call, and the last text element made.
    fn texts_and_element(host: &Host) -> (Vec<String>, Option<nsh_core::NodeId>) {
        let mut out = Vec::new();
        host.take_ops(&mut out);
        let element = out.iter().rev().find_map(|op| match op {
            Op::Create {
                id,
                tag: nsh_core::Tag::Text,
            } => Some(*id),
            _ => None,
        });
        let texts = out
            .into_iter()
            .filter_map(|op| match op {
                Op::CreateText { text, .. } => Some(text),
                Op::SetText { text, .. } => Some(format!("set {text}")),
                _ => None,
            })
            .collect();
        (texts, element)
    }

    const BOUNDARY: &str = r#"
        import { mount, signal, ErrorBoundary } from "nsh";
        import { element, insert, text, prop, component } from "nsh:rt";
        const n = signal(0);
        globalThis.n = n;
        globalThis.failBody = false;
        const Risky = () => {
            if (globalThis.failBody) throw new Error("body");
            const t = element("text");
            prop(t, "onPress", () => { throw new Error("press"); });
            insert(t, () => {
                if (n() == 1) throw new Error("binding");
                return `n${n()}`;
            });
            return t;
        };
        const boundary = (children, label) => component(ErrorBoundary, {
            fallback: (error, reset) => {
                globalThis.reset = () => { n.set(0); reset(); };
                if (label == "inner") throw new Error(`fallback of ${error.message}`);
                return text(`${label} caught ${error.message}`);
            },
            get children() { return children(); },
        });
    "#;

    /// A failure under an `ErrorBoundary` (a binding, a component's body,
    /// a listener) shows its fallback in place of what failed; `reset()`
    /// renders the children again.
    #[test]
    fn error_boundaries_catch_and_reset() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{BOUNDARY}
            mount(() => {{
                const v = element("view");
                insert(v, text("before"));
                insert(v, boundary(() => component(Risky, {{}}), "outer"));
                return v;
            }});
            "#
        ))
        .unwrap();
        assert_eq!(texts(&host), ["before", "n0"]);
        // A binding fails: the boundary shows its fallback, nothing throws.
        assert!(host.eval_script("fail.js", "n.set(1)").is_ok());
        assert_eq!(texts(&host), ["outer caught binding"]);
        host.eval_script("reset.js", "reset()").unwrap();
        let (shown, element) = texts_and_element(&host);
        assert_eq!(shown, ["n0"]);
        // A listener fails.
        host.dispatch_event(element.unwrap(), EventKind::Press, &EventPayload::None);
        assert_eq!(texts(&host), ["outer caught press"]);
        // The body fails when rendered again.
        host.eval_script("body.js", "failBody = true; reset()")
            .unwrap();
        assert_eq!(texts(&host), ["outer caught body"]);
    }

    #[test]
    fn reentrant_memo_failure_still_routes_to_its_error_boundary() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{BOUNDARY}
            import {{ computed, untracked }} from "nsh";
            const s = signal(0);
            globalThis.s = s;
            const Reentrant = () => {{
                const m = computed(() => {{
                    const v = s();
                    if (v === 1) {{
                        s.set(2);
                        untracked(m);
                        throw new Error("binding");
                    }}
                    return v;
                }});
                const t = element("text");
                insert(t, () => "v" + m());
                return t;
            }};
            mount(() => {{
                const v = element("view");
                insert(v, boundary(() => component(Reentrant, {{}}), "outer"));
                return v;
            }});
            "#
        ))
        .unwrap();
        assert_eq!(texts(&host), ["v0"]);
        assert!(host.eval_script("reenter.js", "s.set(1)").is_ok());
        assert_eq!(texts(&host), ["set v2", "outer caught binding"]);
    }

    /// A function fallback is called with the error and the reset whatever
    /// parameters it declares (`(...args)` and defaults count none); an
    /// element is shown as is.
    #[test]
    fn a_function_fallback_gets_the_error_whatever_it_declares() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { mount, signal, ErrorBoundary } from "nsh";
            import { element, insert, text, component } from "nsh:rt";
            const fail = signal(false);
            globalThis.fail = fail;
            const Risky = () => {
                const t = element("text");
                insert(t, () => { if (fail()) throw new Error("boom"); return "ok"; });
                return t;
            };
            mount(() => {
                const v = element("view");
                insert(v, component(ErrorBoundary, {
                    fallback: (...args) => text(`rest ${args[0].message} ${typeof args[1]}`),
                    get children() { return component(Risky, {}); },
                }));
                insert(v, component(ErrorBoundary, {
                    fallback: (error = new Error("none")) => text(`default ${error.message}`),
                    get children() { return component(Risky, {}); },
                }));
                insert(v, component(ErrorBoundary, {
                    // An element, as compiled JSX passes one: made when read.
                    get fallback() { return text("element"); },
                    get children() { return component(Risky, {}); },
                }));
                return v;
            });
            "#,
        )
        .unwrap();
        assert_eq!(texts(&host), ["ok", "ok", "ok"]);
        host.eval_script("fail.js", "fail.set(true)").unwrap();
        assert_eq!(
            texts(&host),
            ["rest boom function", "default boom", "element"]
        );
    }

    /// A failure in a fallback goes to the boundary above; with no
    /// boundary, the failure throws as before.
    #[test]
    fn error_boundaries_nest() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{BOUNDARY}
            mount(() => {{
                const v = element("view");
                insert(v, boundary(() => boundary(() => component(Risky, {{}}), "inner"), "outer"));
                return v;
            }});
            "#
        ))
        .unwrap();
        assert_eq!(texts(&host), ["n0"]);
        // The inner boundary's fallback throws: the outer one shows that.
        host.eval_script("fail.js", "n.set(1)").unwrap();
        assert_eq!(texts(&host), ["outer caught fallback of binding"]);

        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{BOUNDARY}
            mount(() => component(Risky, {{}}));
            "#
        ))
        .unwrap();
        assert_eq!(texts(&host), ["n0"]);
        assert!(host.eval_script("fail.js", "n.set(1)").is_err());
    }

    #[test]
    fn control_flow_and_keyed_rows() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { mount, signal } from "nsh";
            import { element, insert, text, cond, each } from "nsh:rt";
            const show = signal(true);
            const items = signal([{ id: "a" }, { id: "b" }, { id: "c" }]);
            globalThis.toggle = () => show.update((s) => !s);
            globalThis.reorder = () => items.set([{ id: "c" }, { id: "a" }, { id: "d" }]);
            mount(() => {
                const v = element("view");
                insert(v, cond(() => show(), () => text("on"), () => text("off")));
                insert(v, each(() => items(), (item, index) => {
                    const t = element("text");
                    insert(t, () => `${item().id}${index()}`);
                    return t;
                }, (item) => item.id));
                return v;
            });
            "#,
        )
        .unwrap();
        let first = ops(&host, false);
        assert!(first.contains(&"text 4 \"on\"".to_owned()), "{first:?}");
        host.eval_script("toggle.js", "toggle()").unwrap();
        assert_eq!(
            ops(&host, false),
            [
                "text 18 \"off\"",
                "remove 4 from 2",
                "insert 18 into 2 before 6"
            ]
        );
        // `b` goes, `c` moves first, `d` is new; `a` and `c` show their new
        // indexes in place.
        host.eval_script("reorder.js", "reorder()").unwrap();
        assert_eq!(
            ops(&host, false),
            [
                "create 20 Text",
                "text 22 \"d2\"",
                "insert 22 into 20",
                "insert 14 into 2 before 6",
                "remove 10 from 2",
                "insert 20 into 2",
                "set text 16 \"c0\"",
                "set text 8 \"a1\"",
            ]
        );
    }

    /// A component whose root is an `<If>`, shown by a dynamic child: the
    /// condition flipping shows the other branch and leaves the
    /// component, and the expression that made it, as they are (Solid's
    /// nested render effect).
    #[test]
    fn a_components_root_condition_does_not_make_it_again() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            import {{ mount, signal }} from "nsh";
            import {{ element, insert, cond, component }} from "nsh:rt";
            const on = signal(false);
            const made = [];
            globalThis.toggle = () => on.update((v) => !v);
            globalThis.count = () => report(made);
            function Panel() {{
                made.push("panel");
                return cond(() => on(), () => text("zoomed"), () => text("inline"));
            }}
            mount(() => {{
                const v = element("view");
                insert(v, () => {{ made.push("expression"); return component(Panel, {{}}); }});
                return v;
            }});
            "#
        ))
        .unwrap();
        host.eval_script("toggle.js", "toggle(); toggle(); toggle(); count()")
            .unwrap();
        let texts = reported(&host);
        assert_eq!(
            texts.last().map(String::as_str),
            Some(r#"["expression","panel"]"#),
            "{texts:?}"
        );
    }

    /// `key="index"` keeps rows by position: changed strings update their
    /// rows in place; a key function gets the index too.
    #[test]
    fn rows_keyed_by_index() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { mount, signal } from "nsh";
            import { element, insert, each } from "nsh:rt";
            const lines = signal(["a"]);
            globalThis.stream = (v) => lines.set(v);
            const render = (item) => {
                const t = element("text");
                insert(t, () => item());
                return t;
            };
            mount(() => {
                const v = element("view");
                insert(v, each(() => lines(), render, "index"));
                const w = element("view");
                insert(w, each(() => lines(), render, (item, i) => i));
                insert(v, w);
                return v;
            });
            "#,
        )
        .unwrap();
        ops(&host, false);
        host.eval_script("stream.js", "stream(['ab'])").unwrap();
        assert_eq!(
            ops(&host, false),
            ["set text 6 \"ab\"", "set text 12 \"ab\""]
        );
        host.eval_script("stream.js", "stream(['ab', 'c'])")
            .unwrap();
        let grown = ops(&host, false);
        assert_eq!(
            grown.iter().filter(|l| l.starts_with("create")).count(),
            2,
            "{grown:?}"
        );
        assert!(!grown.iter().any(|l| l.starts_with("remove")), "{grown:?}");
    }

    /// Lazy rows: past the first 32, new rows are placeholders until the
    /// core asks for them; asked, they render in their places, and the
    /// array's changes move and drop rows rendered and waiting alike.
    #[test]
    fn lazy_rows_render_when_asked() {
        let host = Host::new().unwrap();
        host.set_lazy_rows(true);
        host.eval_source(
            r#"
            import { mount, signal } from "nsh";
            import { element, insert, each } from "nsh:rt";
            const items = signal(Array.from({ length: 40 }, (_, i) => `r${i}`));
            globalThis.update = (f) => items.set(f(items()));
            mount(() => {
                const v = element("view");
                insert(v, each(() => items(), (item) => {
                    const t = element("text");
                    insert(t, () => item());
                    return t;
                }));
                return v;
            });
            "#,
        )
        .unwrap();
        let made = ops(&host, false);
        let placeholders: Vec<NodeId> = made
            .iter()
            .filter_map(|l| {
                l.strip_prefix("Placeholder { id: ")
                    .and_then(|r| r.strip_suffix(" }"))
                    .map(|id| id.parse().unwrap())
            })
            .collect();
        assert_eq!(placeholders.len(), 8, "{made:?}");
        assert!(made.iter().any(|l| l.ends_with("\"r31\"")));
        assert!(!made.iter().any(|l| l.ends_with("\"r32\"")));
        // Two asked for: rendered in their placeholders' places.
        host.deliver(nsh_core::element::JsEvent::Rows(vec![
            placeholders[0],
            placeholders[1],
        ]));
        let rendered = ops(&host, false);
        assert!(
            rendered.iter().any(|l| l.ends_with("\"r32\"")),
            "{rendered:?}"
        );
        assert!(rendered.iter().any(|l| l.ends_with("\"r33\"")));
        assert!(!rendered.iter().any(|l| l.ends_with("\"r34\"")));
        for p in &placeholders[..2] {
            assert!(
                rendered
                    .iter()
                    .any(|l| l.starts_with(&format!("remove {p} from"))),
                "{rendered:?}"
            );
        }
        // r39 (waiting) to the front, r32 (rendered) out: r39 stays a
        // placeholder, moved; nothing is rendered again.
        host.eval_script(
            "update.js",
            "update((a) => [a[39], ...a.slice(0, 32), ...a.slice(33, 39)])",
        )
        .unwrap();
        let changed = ops(&host, false);
        assert!(
            changed
                .iter()
                .any(|l| l.starts_with(&format!("insert {} into", placeholders[7]))),
            "{changed:?}"
        );
        assert!(
            !changed.iter().any(|l| l.starts_with("text ")),
            "{changed:?}"
        );
        assert!(changed.iter().any(|l| l.starts_with("remove ")));
        // Asked for at the front: rendered there; a row gone is ignored.
        host.deliver(nsh_core::element::JsEvent::Rows(vec![
            placeholders[7],
            placeholders[0],
        ]));
        let rendered = ops(&host, false);
        assert!(
            rendered.iter().any(|l| l.ends_with("\"r39\"")),
            "{rendered:?}"
        );
        assert_eq!(
            rendered.iter().filter(|l| l.starts_with("text ")).count(),
            1
        );
    }

    /// Rows of repeated values (keyed by value, by index and by a key
    /// function) end up in the array's order: equal keys match in order,
    /// and the reconcile anchors appends on nodes in place.
    #[test]
    fn rows_with_duplicate_keys_follow_the_array() {
        use std::collections::HashMap;

        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { mount, signal } from "nsh";
            import { element, insert, each } from "nsh:rt";
            const values = signal([]);
            globalThis.show = (v) => values.set(v);
            const render = (item) => {
                const t = element("text");
                insert(t, () => String(item()));
                return t;
            };
            mount(() => {
                const v = element("view");
                for (const key of [undefined, "index", (item) => item]) {
                    const w = element("view");
                    insert(w, each(() => values(), render, key));
                    insert(v, w);
                }
                return v;
            });
            "#,
        )
        .unwrap();
        // The tree the ops build: children per parent, the text of text
        // nodes.
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut texts: HashMap<u32, String> = HashMap::new();
        let apply = |children: &mut HashMap<u32, Vec<u32>>, texts: &mut HashMap<u32, String>| {
            let mut out = Vec::new();
            host.take_ops(&mut out);
            for op in out {
                match op {
                    Op::CreateText { id, text } | Op::SetText { id, text } => {
                        texts.insert(id, text);
                    }
                    Op::Insert {
                        parent,
                        child,
                        before,
                    } => {
                        let list = children.entry(parent).or_default();
                        list.retain(|&c| c != child);
                        let at = before
                            .and_then(|b| list.iter().position(|&c| c == b))
                            .unwrap_or(list.len());
                        list.insert(at, child);
                    }
                    Op::Remove { parent, child } => {
                        children.entry(parent).or_default().retain(|&c| c != child);
                    }
                    _ => {}
                }
            }
        };
        apply(&mut children, &mut texts);
        let root = children[&1][0];
        let lists = children[&root].clone();
        assert_eq!(lists.len(), 3);
        let history: &[&[u32]] = &[
            &[1],
            &[2, 1],
            &[3, 2, 1],
            &[2, 3, 2, 1],
            &[1, 2, 3, 2, 1],
            &[2, 1, 2, 3, 2],
            &[2, 2, 1, 2, 3],
            &[3, 2, 2, 2, 1],
            &[1, 3, 1, 3, 2],
            &[],
            &[4, 4, 4],
            &[5, 4, 5, 4],
        ];
        // Then arrays of up to 8 values out of 4, pseudo-random.
        let mut seed = 7u32;
        let mut next = move |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % n
        };
        let random: Vec<Vec<u32>> = (0..300)
            .map(|_| (0..next(9)).map(|_| next(4)).collect())
            .collect();
        for values in history
            .iter()
            .copied()
            .chain(random.iter().map(Vec::as_slice))
        {
            let list = values.iter().map(u32::to_string).collect::<Vec<_>>();
            host.eval_script("show.js", &format!("show([{}])", list.join(",")))
                .unwrap();
            apply(&mut children, &mut texts);
            for &w in &lists {
                let shown: Vec<_> = children
                    .get(&w)
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .map(|row| texts[&children[row][0]].clone())
                    .collect();
                assert_eq!(shown, list, "rows of {w}");
            }
        }
    }

    /// A run of dynamic children (one insert): a change in one leaves the
    /// others' nodes alone (`<Text>{spans()}{tail()}</Text>`).
    #[test]
    fn dynamic_siblings_run_alone() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            import {{ mount, signal }} from "nsh";
            import {{ element, insert }} from "nsh:rt";
            const words = signal(["a"]);
            let tails = 0;
            globalThis.grow = () => words.update((w) => [...w, "b"]);
            globalThis.check = () => report(tails);
            const tail = () => {{ tails++; return element("view"); }};
            mount(() => {{
                const t = element("text");
                insert(t, [() => words().map((w) => text(w)), () => tail()]);
                return t;
            }});
            "#
        ))
        .unwrap();
        ops(&host, false);
        host.eval_script("grow.js", "grow()").unwrap();
        assert_eq!(
            ops(&host, false),
            [
                "text 8 \"a\"",
                "text 10 \"b\"",
                "remove 4 from 2",
                "insert 8 into 2 before 6",
                "insert 10 into 2 before 6"
            ]
        );
        host.eval_script("check.js", "check()").unwrap();
        assert_eq!(reported(&host), ["1"]);
    }

    /// `contentStyle` moves a scroll view's children into a view
    /// it styles, whatever order props and children come in.
    #[test]
    fn scroll_content_container() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { mount, signal } from "nsh";
            import { element, insert, prop, append, text } from "nsh:rt";
            const show = signal(false);
            globalThis.toggle = () => show.update((s) => !s);
            mount(() => {
                const v = element("view");
                const s = element("scroll");
                prop(s, "contentStyle", { flexGrow: 1 });
                append(s, text("a"));
                insert(s, () => (show() ? text("b") : null));
                append(v, s);
                const t = element("scroll");
                append(t, text("c"));
                prop(t, "contentClass", "grow");
                append(v, t);
                return v;
            });
            "#,
        )
        .unwrap();
        let first = ops(&host, false);
        for line in [
            "create 4 Scroll",
            "create 6 View",
            "insert 6 into 4",
            "style 6",
            "insert 8 into 6",
            "insert 12 into 10",
            "create 14 View",
            "insert 14 into 10 before 12",
            "insert 12 into 14",
        ] {
            assert!(first.contains(&line.to_owned()), "{line}: {first:?}");
        }
        host.eval_script("toggle.js", "toggle()").unwrap();
        assert_eq!(ops(&host, false), ["text 16 \"b\"", "insert 16 into 6"]);
    }

    /// The primitives and the globals `If` / `Each` as values: what
    /// `<C />` calls when `C` holds one.
    #[test]
    fn primitives_and_control_flow_are_components() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { mount, signal, View, Text, Image } from "nsh";
            import { component } from "nsh:rt";
            const show = signal(true);
            globalThis.toggle = () => show.update((s) => !s);
            if (typeof Image.getSize !== "function" || typeof Image.prefetch !== "function") {
                throw new Error("Image carries its functions");
            }
            mount(() => component(View, {
                testID: "box",
                get children() {
                    return [
                        component(If, {
                            get when() { return show(); },
                            get children() { return component(Text, { children: "on" }); },
                            get else() { return component(Image, { src: "x" }); },
                        }),
                        component(Each, { of: ["a", "b"], children: (item) => component(Text, { get children() { return item(); } }) }),
                    ];
                },
            }));
            "#,
        )
        .unwrap();
        let first = ops(&host, false);
        for line in ["create 2 View", "create 4 Text", "text 6 \"on\""] {
            assert!(first.contains(&line.to_owned()), "{line}: {first:?}");
        }
        assert!(first.iter().any(|l| l.contains("TestId")), "{first:?}");
        assert!(first.iter().any(|l| l.contains("\"b\"")), "{first:?}");
        host.eval_script("toggle.js", "toggle()").unwrap();
        let toggled = ops(&host, false);
        assert!(toggled.iter().any(|l| l.ends_with("Image")), "{toggled:?}");
    }

    #[test]
    fn contexts_reach_what_providers_render() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            import {{ context, mount }} from "nsh";
            import {{ component }} from "nsh:rt";
            const Theme = context("light");
            const seen = [Theme()];
            const Child = () => {{ seen.push(Theme()); return null; }};
            mount(() => component(Theme.Provider, {{
                value: "dark",
                get children() {{ return [component(Child, {{}}), () => component(Child, {{}})]; }},
            }}));
            report(seen);
            "#
        ))
        .unwrap();
        assert_eq!(reported(&host), [r#"["light","dark","dark"]"#]);
    }

    #[test]
    fn evaluate_rejects_wrong_arguments_and_receivers() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(r#"{REPORT}
            import {{ element }} from "nsh:rt";
            const web = element("webview");
            const results = [web.evaluate(42), web.evaluate.call(null, "1"), web.evaluate("1", 5), web.evaluate("1", {{ timeout: -1 }})];
            report(results.every(value => value instanceof Promise));
            Promise.all(results.map(value => value.catch(error => error.name))).then(report);
            globalThis.keep = web;
        "#)).unwrap();
        host.run_jobs();
        assert_eq!(
            reported(&host),
            [
                "true",
                r#"["TypeError","TypeError","TypeError","RangeError"]"#
            ]
        );
    }

    #[test]
    fn node_methods_send_commands() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element } from "nsh:rt";
            const s = element("scroll");
            s.scrollTo({ y: 10, animated: false });
            s.scrollToIndex({ index: 3 });
            s.scrollToIndex({ index: 7, viewPosition: 0.5, animated: false, automatic: true });
            const i = element("input");
            i.focus();
            i.setSelection(2);
            i.insertText("pasted");
            // A view that takes presses: the platforms move the keyboard
            // focus to it, as Tab does.
            const v = element("view");
            v.focus();
            v.blur();
            // The frames its change moves, with its own transition.
            v.animateLayout({ type: "bezier", bezier: [0.3, 0, 0, 1], duration: 200 });
            v.animateLayout();
            globalThis.keep = [s, i, v];
            "#,
        )
        .unwrap();
        let commands: Vec<String> = ops(&host, false)
            .into_iter()
            .filter(|o| o.starts_with("Command"))
            .collect();
        assert_eq!(
            commands,
            [
                "Command { id: 2, command: ScrollTo { x: 0pt, y: 10pt, animated: false } }",
                "Command { id: 2, command: ScrollToIndex { index: 3, animated: true, automatic: false, view_position: 0%, view_offset: 0pt } }",
                "Command { id: 2, command: ScrollToIndex { index: 7, animated: false, automatic: true, view_position: 50%, view_offset: 0pt } }",
                "Command { id: 4, command: Focus }",
                "Command { id: 4, command: SetSelection { start: 2, end: 2 } }",
                "Command { id: 4, command: InsertText(\"pasted\") }",
                "Command { id: 6, command: Focus }",
                "Command { id: 6, command: Blur }",
                "Command { id: 6, command: LayoutAnimation(LayoutAnimation { create: None, update: Some(LayoutTransition { curve: Bezier([0.3, 0.0, 0.0, 1.0]), property: Opacity, duration_ms: 200.0, delay_ms: 0.0 }), delete: None }) }",
                "Command { id: 6, command: LayoutAnimation(LayoutAnimation { create: None, update: Some(LayoutTransition { curve: EaseInEaseOut, property: Opacity, duration_ms: 300.0, delay_ms: 0.0 }), delete: None }) }",
            ]
        );
    }

    #[test]
    fn component_prop_unbinds_when_set_to_a_value() {
        let host = Host::new().unwrap();
        // `prop` passes no previous value: the node knows it was bound.
        host.eval_source(
            r#"
            import { element, prop } from "nsh:rt";
            import { AnimatedValue } from "nsh";
            const n = element("native");
            prop(n, "component", "com.example.thing");
            prop(n, "$progress", new AnimatedValue(0));
            prop(n, "$progress", 0.5);
            prop(n, "$progress", 0.75);
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        host.take_ops(&mut ops);
        let props: Vec<_> = ops
            .iter()
            .filter_map(|o| match o {
                Op::SetProp {
                    prop: nsh_core::Prop::ComponentPropBinding(name, node),
                    ..
                } if &**name == "progress" => Some(format!("bind {}", node.is_some())),
                Op::SetProp {
                    prop: nsh_core::Prop::ComponentProp(name, value),
                    ..
                } if &**name == "progress" => Some(format!("{value:?}")),
                _ => None,
            })
            .collect();
        assert_eq!(
            props,
            [
                "bind true",
                "bind false",
                "Some(Number(0.5))",
                "Some(Number(0.75))"
            ],
            "{ops:?}"
        );
    }

    #[test]
    fn component_prop_keeps_its_node() {
        use nsh_core::animation::AnimationOp;
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element, prop } from "nsh:rt";
            import { AnimatedValue } from "nsh";
            globalThis.keep = (() => {
                const n = element("native");
                prop(n, "component", "com.example.thing");
                prop(n, "$progress", new AnimatedValue(0).mul(2));
                return n;
            })();
            "#,
        )
        .unwrap();
        let mut first = Vec::new();
        host.take_ops(&mut first);
        assert!(
            first.iter().any(|o| matches!(
                o,
                Op::SetProp {
                    prop: nsh_core::Prop::ComponentPropBinding(name, Some(_)), .. } if &**name == "progress"
            )),
            "{first:?}"
        );
        // Only the element holds the derived node (and, through it, its value).
        host.collect_garbage();
        let mut ops = Vec::new();
        host.take_ops(&mut ops);
        assert!(
            !ops.iter()
                .any(|o| matches!(o, Op::Animation(AnimationOp::Release { .. }))),
            "{ops:?}"
        );
        // The element goes, and its nodes with it.
        host.eval_script("drop.js", "keep = undefined").unwrap();
        host.collect_garbage();
        let mut ops = Vec::new();
        host.take_ops(&mut ops);
        assert!(
            ops.iter()
                .any(|o| matches!(o, Op::Animation(AnimationOp::Release { .. }))),
            "{ops:?}"
        );
    }

    /// A `tooltip` given by a memo (a component's element in a development
    /// bundle: its hot proxy's) is the element the memo gives, and follows it.
    #[test]
    fn a_tooltip_given_by_a_memo_follows_it() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { computed, signal } from "nsh";
            import { element, prop } from "nsh:rt";
            const tips = [element("view"), element("view")];
            const shown = signal(0);
            prop(element("view"), "tooltip", computed(() => tips[shown()]));
            shown.set(1);
            "#,
        )
        .unwrap();
        assert_eq!(tooltips(&host), ["Node(2)", "Node(4)"]);
    }

    /// A tooltip memo stays followed when what set it runs again with the
    /// same memo: a spread after another of its props changed, a bound prop
    /// after something else it read did. Each run sets the memo's element
    /// again (the core keeps it as it is).
    #[test]
    fn a_tooltip_memo_is_followed_after_what_set_it_ran_again() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { computed, signal } from "nsh";
            import { bindProp, element, spread } from "nsh:rt";
            const tips = [element("view"), element("view")];
            const shown = signal(0);
            const id = signal("a");
            const tip = computed(() => tips[shown()]);
            spread(element("view"), {
                get testID() { return id(); },
                get tooltip() { return tip; },
            });
            bindProp(element("view"), "tooltip", () => (id(), tip));
            id.set("b");
            shown.set(1);
            "#,
        )
        .unwrap();
        assert_eq!(
            tooltips(&host),
            [
                "Node(2)", "Node(2)", "Node(2)", "Node(2)", "Node(4)", "Node(4)"
            ]
        );
    }

    /// The tooltips the ops since the last call set.
    fn tooltips(host: &Host) -> Vec<String> {
        let mut ops = Vec::new();
        host.take_ops(&mut ops);
        ops.into_iter()
            .filter_map(|o| match o {
                Op::SetProp {
                    prop: nsh_core::Prop::Tooltip(content),
                    ..
                } => Some(format!("{content:?}")),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn collected_nodes_are_released() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element, append } from "nsh:rt";
            (() => {
                const v = element("view");
                append(v, element("text"));
            })();
            globalThis.keep = element("view");
            "#,
        )
        .unwrap();
        // Unreferenced at once: released with the first batch.
        let first = ops(&host, true);
        assert_eq!(&first[first.len() - 2..], ["release 2", "release 4"]);
        host.collect_garbage();
        assert!(ops(&host, true).is_empty(), "the kept view stays");
    }

    #[test]
    fn bytecode_imports_native_modules() {
        let bytecode = crate::compile_bytecode(
            r#"import { signal } from "nsh"; import { text } from "nsh:rt"; const s = signal(7); text(String(s()));"#,
            false,
        )
        .unwrap();
        let host = Host::new().unwrap();
        host.eval_bytecode(&bytecode).unwrap();
        assert_eq!(reported(&host), ["7"]);
        // Names are checked when the module links.
        let bytecode = crate::compile_bytecode(r#"import { nope } from "nsh";"#, false).unwrap();
        let err = Host::new().unwrap().eval_bytecode(&bytecode).unwrap_err();
        assert!(err.message.contains("nope"), "{err}");
    }
}
