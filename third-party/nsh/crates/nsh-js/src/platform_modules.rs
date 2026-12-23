//! The small runtime modules: `nsh/android`
//! (`isAvailable`, `BackHandler.on("press" | "progress", …)` over the
//! registry's module),
//! `nsh/ios` (`isAvailable`, `InputAccessoryView`), `nsh/mobile`
//! (`isAvailable`, `hasLiquidGlass`, `TabBar` and `TabView`), `nsh`'s `WebView` and
//! `Video` (their host elements as components, which the compiler makes
//! in place for their tags), `nsh/native` (`nativeComponent`: the
//! JS face of components the embedding app registers natively;
//! `nativeModule`: the exports of a UI set it registers, reached by name at
//! run time) and `nsh/host` (`available()` and the host's events over the
//! registry's `call`).

use std::{
    cell::RefCell,
    ffi::{CStr, CString, c_int},
    ptr,
};

use nsh_core::{EventKind, Tag, platform::Os};
use rquickjs::qjs;

use crate::{
    dom,
    modules::{Export, Item, Ts},
    reactive::{self, arg},
};

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;

/// The modules' part of a context's state.
#[derive(Default)]
pub(crate) struct PlatformModules {
    /// `BackHandler.on("press", …)` listeners, in order (id, owned
    /// function).
    back: RefCell<Vec<(u32, JsValue)>>,
    /// `BackHandler.on("progress", …)` listeners, in order (id, owned
    /// function).
    back_progress: RefCell<Vec<(u32, JsValue)>>,
    next: std::cell::Cell<u32>,
}

impl PlatformModules {
    /// Frees the values held (the state is unregistered).
    pub(crate) fn free_all(&mut self, raw: *mut JsContext) {
        let back = self.back.borrow_mut().drain(..).collect::<Vec<_>>();
        let progress = self
            .back_progress
            .borrow_mut()
            .drain(..)
            .collect::<Vec<_>>();
        for (_, f) in back.into_iter().chain(progress) {
            // SAFETY: owned values; no JS runs from here on.
            unsafe { qjs::JS_FreeValue(raw, f) };
        }
    }
}

fn modules<'a>(cx: *mut JsContext) -> &'a PlatformModules {
    // SAFETY: a projection of the state's field, by shared reference.
    unsafe { &(*crate::state::state(cx)).platform }
}

fn os(cx: *mut JsContext) -> Os {
    // SAFETY: the state's renderer, by shared reference.
    unsafe { &(*crate::state::state(cx)).dom }.os()
}

fn boolean(v: bool) -> JsValue {
    if v { qjs::JS_TRUE } else { qjs::JS_FALSE }
}

type DataFn = unsafe extern "C" fn(
    *mut JsContext,
    JsValue,
    c_int,
    *mut JsValue,
    c_int,
    *mut JsValue,
) -> JsValue;

fn native(cx: *mut JsContext, f: DataFn, length: c_int, data: &mut [JsValue]) -> JsValue {
    // SAFETY: the function keeps dups of `data`.
    unsafe {
        qjs::JS_NewCFunctionData(
            cx,
            Some(f),
            length,
            0,
            data.len() as c_int,
            data.as_mut_ptr(),
        )
    }
}

/// A component that renders nothing (`InputAccessoryView` off iOS).
unsafe extern "C" fn nothing(
    _cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    qjs::JS_NULL
}

// --- nsh/android ------------------------------------------------------------------------

/// `BackHandler`: the registry's module (`exitApp`) with listeners of the
/// hardware back button and of the back gesture's steps.
fn back_handler(cx: *mut JsContext) -> JsValue {
    let handler = crate::components::runtime_module(cx, "nsh/mobile", "BackHandler")
        // SAFETY: a new object when the runtime has none.
        .unwrap_or_else(|| unsafe { qjs::JS_NewObject(cx) });
    let add = reactive::new_function(cx, c"on", add_back_listener, 2);
    // SAFETY: the object takes the function.
    unsafe { qjs::JS_SetPropertyStr(cx, handler, c"on".as_ptr(), add) };
    handler
}

/// The `BackHandler` events: their listeners and the root's event that
/// calls them.
fn back_listeners(m: &PlatformModules, kind: EventKind) -> &RefCell<Vec<(u32, JsValue)>> {
    match kind {
        EventKind::BackProgress => &m.back_progress,
        _ => &m.back,
    }
}

/// `BackHandler.on("press" | "progress", f)`: a function that removes the
/// listener, which goes by itself with the owner it was added under (the
/// component rendering), or when hot module replacement runs the module
/// that added it again.
unsafe extern "C" fn add_back_listener(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let kind = match dom::string_arg(cx, arg(argc, argv, 0)).as_deref() {
        Some("press") => EventKind::BackPress,
        Some("progress") => EventKind::BackProgress,
        _ => {
            let message = c"BackHandler.on: the event is \"press\" or \"progress\"";
            // SAFETY: throws on a live context.
            return unsafe { qjs::JS_ThrowTypeError(cx, message.as_ptr()) };
        }
    };
    let f = arg(argc, argv, 1);
    // SAFETY: an inline check.
    if !unsafe { qjs::JS_IsFunction(cx, f) } {
        return unsafe { qjs::JS_ThrowTypeError(cx, c"BackHandler.on: a function".as_ptr()) };
    }
    let m = modules(cx);
    let id = m.next.get() + 1;
    m.next.set(id);
    // SAFETY: a dup the listeners own.
    let first = {
        let mut back = back_listeners(m, kind).borrow_mut();
        back.push((id, unsafe { qjs::JS_DupValue(cx, f) }));
        back.len() == 1
    };
    if first {
        let on = match kind {
            EventKind::BackProgress => {
                reactive::new_function(cx, c"onBackProgress", on_back_progress, 1)
            }
            _ => reactive::new_function(cx, c"onBackPress", on_back_press, 0),
        };
        let r = dom::set_handler(cx, 1, kind, on);
        // SAFETY: ours.
        unsafe { qjs::JS_FreeValue(cx, on) };
        if let Err(e) = r {
            return e;
        }
    }
    let remove = native(
        cx,
        remove_back_listener,
        0,
        &mut [
            qjs::JS_NewFloat64(id as f64),
            qjs::JS_NewFloat64(kind as u32 as f64),
        ],
    );
    let remove = crate::web::js::V::own(cx, remove);
    crate::keymap::undo_with_owner(cx, &remove);
    remove.take()
}

unsafe extern "C" fn remove_back_listener(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    let (mut id, mut kind) = (0f64, 0f64);
    // SAFETY: two data values, the listener's id and its event's kind.
    unsafe {
        qjs::JS_ToFloat64(cx, &mut id, *data);
        qjs::JS_ToFloat64(cx, &mut kind, *data.add(1));
    }
    let kind = if kind as u32 == EventKind::BackProgress as u32 {
        EventKind::BackProgress
    } else {
        EventKind::BackPress
    };
    let (gone, empty) = {
        let mut back = back_listeners(modules(cx), kind).borrow_mut();
        let i = back.iter().position(|(i, _)| *i == id as u32);
        (i.map(|i| back.remove(i).1), back.is_empty())
    };
    if let Some(f) = gone {
        // SAFETY: owned.
        unsafe { qjs::JS_FreeValue(cx, f) };
        if empty {
            let _ = dom::set_handler(cx, 1, kind, UNDEFINED);
        }
    }
    UNDEFINED
}

/// A step of the back gesture (`{ phase, progress, edge? }`): every
/// listener hears it, the newest first, as the views' did before. A
/// listener that throws leaves the next ones called; the first error is
/// thrown once they all ran.
unsafe extern "C" fn on_back_progress(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let e = arg(argc, argv, 0);
    let listeners: Vec<JsValue> = modules(cx)
        .back_progress
        .borrow()
        .iter()
        .rev()
        // SAFETY: dups for the calls.
        .map(|&(_, f)| unsafe { qjs::JS_DupValue(cx, f) })
        .collect();
    let mut first = None;
    let mut fatal = false;
    for f in listeners {
        if !fatal {
            let mut args = [e];
            // SAFETY: a call of an owned function with a borrowed argument,
            // then its result.
            unsafe {
                let r = qjs::JS_Call(cx, f, UNDEFINED, 1, args.as_mut_ptr());
                if qjs::JS_IsException(r) {
                    let error = crate::web::js::take_exception(cx);
                    // An interrupt stops them all.
                    if qjs::JS_IsUncatchableError(error.raw()) {
                        first = Some(error);
                        fatal = true;
                    } else {
                        first.get_or_insert(error);
                    }
                } else {
                    qjs::JS_FreeValue(cx, r);
                }
            }
        }
        // SAFETY: ours.
        unsafe { qjs::JS_FreeValue(cx, f) };
    }
    match first {
        Some(error) => {
            let _ = crate::web::js::throw(cx, error);
            qjs::JS_EXCEPTION
        }
        None => UNDEFINED,
    }
}

/// The back button: the newest listener first; when none handles it (`true`
/// handles), the platform goes back as without listeners (a stack pops, or
/// the app leaves).
unsafe extern "C" fn on_back_press(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    let listeners: Vec<JsValue> = modules(cx)
        .back
        .borrow()
        .iter()
        .rev()
        // SAFETY: dups for the calls.
        .map(|&(_, f)| unsafe { qjs::JS_DupValue(cx, f) })
        .collect();
    let mut handled = false;
    let mut failed = None;
    for f in listeners {
        if !handled && failed.is_none() {
            // SAFETY: a call of an owned function, then its result.
            unsafe {
                let r = qjs::JS_Call(cx, f, UNDEFINED, 0, ptr::null_mut());
                if qjs::JS_IsException(r) {
                    failed = Some(r);
                } else {
                    handled = qjs::JS_ToBool(cx, r) == 1;
                    qjs::JS_FreeValue(cx, r);
                }
            }
        }
        // SAFETY: ours.
        unsafe { qjs::JS_FreeValue(cx, f) };
    }
    if let Some(e) = failed {
        return e;
    }
    if handled {
        return UNDEFINED;
    }
    match dom::push_op(
        cx,
        nsh_core::Op::Command {
            id: 1,
            command: nsh_core::Command::Back,
        },
    ) {
        Ok(()) => UNDEFINED,
        Err(e) => e,
    }
}

/// The hand-written exports of `nsh/android` (with the registry's).
pub(crate) const ANDROID_EXPORTS: &[Item] = &[(
    "BackHandler",
    Export::Value(back_handler),
    Ts::value(
        "The Android back button: its listeners run after modals and before\nstacks.",
        "BackHandlerModule & BackListeners",
    ),
)];

/// `nsh/android`'s types (with the runtime registry's modules).
pub(crate) const ANDROID_TYPES: &str = r#"/** The back button's listeners. */
export interface BackListeners {
  /** Listens to the back button's `press`: `listener` returns true when it
   * handled the press; the most recently added listener runs first, after
   * modals and before stacks. Without a listener that handles it, the top
   * stack pops, else the app exits. The returned function stops listening;
   * a listener added while a component renders stops with the component. */
  on(event: "press", listener: () => boolean | void): () => void;
  /** Follows the system's back gesture (predictive back, Android 14 and
   * later): `listener` hears each step of a gesture no modal takes, from
   * `"start"` to `"end"` (the `press` follows) or `"cancel"`, the most
   * recently added listener first. While one listens, the stacks leave the
   * gesture to the app and do not preview their pop. The returned function
   * stops listening; a listener added while a component renders stops with
   * the component. */
  on(event: "progress", listener: (event: BackProgressEvent) => void): () => void;
}

/** A step of the system's back gesture (`BackHandler.on("progress", ..)`). */
export interface BackProgressEvent {
  /** Where it is in the gesture: the finger started it, moved, let go to
   * go back (the `press` follows), or let go without going back (or the
   * system cancelled it). */
  phase: "start" | "move" | "end" | "cancel";
  /** How far the gesture went, from 0 to 1, as the system reports it. */
  progress: number;
  /** The screen edge the swipe started at; absent when the system names
   * none. */
  edge?: "left" | "right";
}
"#;

// --- nsh/host ---------------------------------------------------------------------------

/// `host`: the registry's module (`call`) with `available()` and the
/// listeners of the host's events.
fn host_module(ctx: *mut JsContext) -> JsValue {
    let host = crate::components::runtime_module(ctx, "nsh", "host")
        // SAFETY: a new object when the runtime has none.
        .unwrap_or_else(|| unsafe { qjs::JS_NewObject(ctx) });
    let available = reactive::new_function(ctx, c"available", host_available, 0);
    // SAFETY: the object takes the function.
    unsafe { qjs::JS_SetPropertyStr(ctx, host, c"available".as_ptr(), available) };
    crate::host_channel::extend(ctx, host)
}

/// `host.available()`: whether the platform embeds a host that answers
/// calls (read when called: the environment may change).
unsafe extern "C" fn host_available(
    ctx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    boolean(crate::env::current(ctx).host || crate::host_channel::available(ctx))
}

/// The hand-written exports of `nsh/host` (with the registry's).
pub(crate) const HOST_EXPORTS: &[Item] = &[(
    "host",
    Export::Value(host_module),
    Ts::value(
        "The app embedding NSH: `host.call(name, args)` calls one of its functions\n(granted by `capabilities.host` in nsh.json), `host.on(event, f)` hears its\nevents, `host.available()` says whether the platform embeds one.",
        "Host & hostModule & HostEvents",
    ),
)];

/// The hand-written exports of `nsh/mobile` (with the registry's
/// `TabBar` and `TabView`).
pub(crate) const MOBILE_EXPORTS: &[Item] = &[
    (
        "hasLiquidGlass",
        Export::Value(|cx| boolean(crate::env::current(cx).liquid_glass)),
        Ts::value("Whether UIKit provides native Liquid Glass.", "boolean"),
    ),
    (
        "isAvailable",
        Export::Value(|cx| {
            let env = crate::env::current(cx);
            boolean(matches!(env.os, Os::Ios | Os::Android) && env.tab_bar)
        }),
        Ts::value(
            "True on iOS (and Mac Catalyst) and Android, unless a platform built outside NSH\nshows no system tab bar there.",
            "boolean",
        ),
    ),
    (
        "Icon",
        Export::Value(|cx| reactive::new_function(cx, c"Icon", icon, 1)),
        Ts::function(
            "A `TabBar` tab's icon (its `icon` or `selectedIcon`): a platform symbol by name (`symbol`: an SF\nSymbol on iOS, a drawable of the app on Android) or an SVG document (`svg`),\nwhich the bar fits into its icon slot and tints. With both props, the symbol\nis a loading and error fallback. Icon describes the icon without rendering a view.",
            &[
                "(props: { symbol: string; svg?: string } | { svg: string; symbol?: string }): TabIcon",
            ],
        ),
    ),
];

/// `Icon(props)`: the tab icon `TabIcon` decodes, `{ svg?, symbol? }`
/// read from the props once (a JSX call passes getters).
unsafe extern "C" fn icon(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let props = arg(argc, argv, 0);
    // SAFETY: a new object and borrowed props; each value read is owned and
    // either moved into the object or freed.
    unsafe {
        let out = qjs::JS_NewObject(cx);
        if qjs::JS_IsException(out) {
            return out;
        }
        if qjs::JS_IsObject(props) {
            for key in [c"svg", c"symbol"] {
                let value = qjs::JS_GetPropertyStr(cx, props, key.as_ptr());
                if qjs::JS_IsException(value) {
                    qjs::JS_FreeValue(cx, out);
                    return value;
                }
                if qjs::JS_IsString(value) {
                    if qjs::JS_SetPropertyStr(cx, out, key.as_ptr(), value) < 0 {
                        qjs::JS_FreeValue(cx, out);
                        return qjs::JS_EXCEPTION;
                    }
                } else {
                    qjs::JS_FreeValue(cx, value);
                }
            }
        }
        out
    }
}

/// `nsh/ios`.
pub(crate) const IOS_EXPORTS: &[Item] = &[(
    "InputAccessoryView",
    Export::Value(|cx| {
        if os(cx) == Os::Ios {
            dom::host_component(cx, "inputaccessory", true)
        } else {
            reactive::new_function(cx, c"InputAccessoryView", nothing, 1)
        }
    }),
    Ts::function(
        "A bar over the keyboard of the inputs whose `inputAccessoryViewID` is its\n`nativeID` (iOS's `inputAccessoryView`): as wide as the window and as tall\nas its content, moving with the keyboard natively. It renders nothing where\nit is placed in the tree, and nothing at all on Android.",
        &["(props: InputAccessoryViewProps): JSX.Element"],
    ),
)];

/// `nsh/ios`'s types.
pub(crate) const IOS_TYPES: &str = r#"export interface InputAccessoryViewProps {
  /** Inputs with this `inputAccessoryViewID` show the view over the keyboard. */
  nativeID: string;
  style?: StyleProp<ViewStyle>;
  class?: string;
  children?: JSX.Element;
}
"#;

/// `nsh`'s `WebView`: the web view element as a component carrying the
/// functions of the runtime's module (`available`, `evaluateAvailable`,
/// `inputAvailable`).
pub(crate) const WEBVIEW_EXPORTS: &[Item] = &[(
    "WebView",
    Export::Value(|cx| {
        let webview = dom::host_component(cx, "webview", false);
        crate::components::add_runtime_functions(cx, webview, "nsh", "WebView");
        webview
    }),
    Ts::value(
        "A web page (WKWebView / android.webkit.WebView); its `ref` has\n`reload()`, `goBack()`, `goForward()`, `stopLoading()`,\n`injectJavaScript(script)`, `evaluate(script, options)`, `postMessage(data)`,\n`sendInput(input)` and `load({ src, headers })`;\n`WebView.available()` says whether a web view shows a page here,\n`WebView.evaluateAvailable()` whether `evaluate` works here, and\n`WebView.inputAvailable()` whether `sendInput` works here.",
        "((props: WebViewProps) => JSX.Element) & WebViewModule",
    ),
)];

/// `WebView`'s types.
pub(crate) const WEBVIEW_TYPES: &str = r#"export type { WebViewNavigation };

export interface WebViewProps extends Omit<ViewProps, "children" | "ios" | "desktop" | "ref">, WebViewHostProps {
  ref?: WebViewRef | ((node: WebViewRef) => void);
  ios?: IOSWebViewProps;
  desktop?: DesktopWebViewProps;
}

/** A web view's iOS-only props: every element's and its own. */
export interface IOSWebViewProps extends IOSProps, IOSWebViewHostProps {}

/** A web view's desktop-only props: every element's and its own. */
export interface DesktopWebViewProps extends DesktopProps, DesktopWebViewHostProps {}
"#;

/// `nsh`'s `Video`.
pub(crate) const VIDEO_EXPORTS: &[Item] = &[(
    "Video",
    Export::Value(|cx| dom::host_component(cx, "video", false)),
    Ts::value(
        "A video player (AVPlayer / MediaPlayer); its `ref` has `seek(seconds)` and `captureFrame(options?)`.",
        "(props: VideoProps) => JSX.Element",
    ),
)];

/// `Video`'s types.
pub(crate) const VIDEO_TYPES: &str = r#"export interface VideoProps extends Omit<ViewProps, "children" | "ref">, VideoHostProps {
  ref?: VideoRef | ((node: VideoRef) => void);
  src: string;
}
"#;

pub(crate) const RTC_EXPORTS: &[Item] = &[(
    "MediaSurface",
    Export::Value(media_surface),
    Ts::value(
        "Displays a native video track under its children. Without a track the view is transparent.",
        "(props: MediaSurfaceProps) => JSX.Element",
    ),
)];

fn media_surface(cx: *mut JsContext) -> JsValue {
    use crate::web::js::{V, string};

    let Ok(name) = string(cx, nsh_core::gpu::MEDIA_SURFACE) else {
        return qjs::JS_EXCEPTION;
    };
    let spec = serde_json::json!({ "props": ["trackId", "fit", "mirror"] });
    let Ok(spec) = V::checked(cx, crate::host::json_to_js(cx, &spec)) else {
        return qjs::JS_EXCEPTION;
    };
    make_gpu_view(cx, name.raw(), spec.raw())
}

pub(crate) const RTC_TYPES: &str = r#"export interface MediaSurfaceProps extends ViewProps {
  trackId: string;
  /** Center crop to fill the view, or show the whole frame (default). */
  fit?: "cover" | "contain";
  /** Flip the video horizontally. */
  mirror?: boolean;
}
"#;

/// `nsh`'s `PluginSurface`: an isolated sub-surface running its own sandboxed QuickJS VM.
pub(crate) const PLUGIN_SURFACE_EXPORTS: &[Item] = &[(
    "PluginSurface",
    Export::Value(|cx| dom::host_component(cx, "pluginsurface", false)),
    Ts::value(
        "An isolated sub-surface running untrusted JS source in its own sandboxed QuickJS VM; its `ref` has `postMessage(data)` and `postBinary(bytes)`.",
        "(props: PluginSurfaceProps) => JSX.Element",
    ),
)];

/// `PluginSurface`'s types.
pub(crate) const PLUGIN_SURFACE_TYPES: &str = r#"export type { PluginSurfaceLimits, SpaceBridge };

export interface PluginSurfaceProps extends Omit<ViewProps, "children" | "ref">, PluginSurfaceHostProps {
  ref?: PluginSurfaceRef | ((node: PluginSurfaceRef) => void);
  source: string;
}
"#;

/// Built-in `<GpuCanvas>` component backed by `nsh/gpu-canvas` on `Tag::GpuView`.
unsafe extern "C" fn render_gpu_canvas(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let props = arg(argc, argv, 0);
    let node = match dom::create_element(cx, Tag::GpuView) {
        Ok(node) => node,
        Err(e) => return e,
    };
    // SAFETY: live QuickJS context and NUL-terminated static string.
    let name = unsafe {
        qjs::JS_NewStringLen(cx, c"nsh/gpu-canvas".as_ptr(), "nsh/gpu-canvas".len() as _)
    };
    let result = (|| -> Result<(), JsValue> {
        dom::set_prop_value(cx, node, "component", name)?;
        dom::spread_except(
            cx,
            node,
            props,
            &["commands", "animating", "onError", "onFrame", "children"],
        )?;
        let reader = dom::prop_reader(cx, props, "children");
        let r = dom::insert_value_at(cx, node, reader, None);
        // SAFETY: owned JSValue.
        unsafe { qjs::JS_FreeValue(cx, reader) };
        r?;
        for (prop_name, wire) in [("commands", "$commands"), ("animating", "$animating")] {
            let get = dom::prop_reader(cx, props, prop_name);
            let r = dom::bind_prop_with(cx, node, wire, get);
            // SAFETY: owned JSValue.
            unsafe { qjs::JS_FreeValue(cx, get) };
            r?;
        }
        let on = native(cx, native_event, 1, &mut [props]);
        let r = dom::set_handler(
            cx,
            dom::node_id(cx, node).unwrap_or(0),
            EventKind::NativeEvent,
            on,
        );
        // SAFETY: owned JSValue.
        unsafe { qjs::JS_FreeValue(cx, on) };
        r?;
        Ok(())
    })();
    // SAFETY: owned JSValue.
    unsafe { qjs::JS_FreeValue(cx, name) };
    match result {
        Ok(()) => reactive::finish_value(cx, node),
        Err(e) => {
            // SAFETY: owned JSValue.
            unsafe { qjs::JS_FreeValue(cx, node) };
            e
        }
    }
}

/// `nsh`'s `GpuCanvas`: unrestricted custom WGSL / 2D / 3D wgpu surface.
pub(crate) const GPU_CANVAS_EXPORTS: &[Item] = &[(
    "GpuCanvas",
    Export::Function(render_gpu_canvas, 1),
    Ts::value(
        "An unrestricted wgpu GPU surface running custom WGSL vertex, fragment, and compute pipelines with optional Depth32Float depth testing on NSH's dedicated render thread.",
        "(props: GpuCanvasProps) => JSX.Element",
    ),
)];

/// `GpuCanvas`'s types.
pub(crate) const GPU_CANVAS_TYPES: &str = r#"/** Error emitted by a `<GpuCanvas>` validation or shader error scope. */
export interface GpuCanvasErrorEvent {
  command: string;
  id?: string | null;
  message: string;
}

/** Command batch submitted to a `<GpuCanvas>`. */
export interface GpuCanvasCommandBatch {
  seq?: number;
  ops: readonly Record<string, unknown>[];
}

export interface GpuCanvasProps extends Omit<ViewProps, "ref"> {
  ref?: ViewRef | ((node: ViewRef) => void);
  /** Command batch or array of raw wgpu commands (createShaderModule, createBuffer, createRenderPipeline, createComputePipeline, createBindGroup, submitFrame, ...). */
  commands?: GpuCanvasCommandBatch | readonly Record<string, unknown>[] | null;
  /** Re-render on every display frame while true. */
  animating?: boolean;
  /** Invoked when a shader compilation, pipeline, or pass validation error is caught inside wgpu error scopes. */
  onError?: (error: GpuCanvasErrorEvent) => void;
  /** Invoked when the renderer emits a frame event. */
  onFrame?: (info: Record<string, unknown>) => void;
}
"#;

// --- nsh/native ---------------------------------------------------------------------------

/// `nativeComponent(name, { props, events })`: the component of native
/// component `name` the embedding app registers: its own props go as
/// `$name`, its events to `on<Event>` handlers, the rest as on a view.
unsafe extern "C" fn native_component(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let mut data = [arg(argc, argv, 0), arg(argc, argv, 1), qjs::JS_FALSE];
    native(cx, render_native, 1, &mut data)
}

/// `gpuView(name, { props, events })`: the component of the GPU views
/// drawn by the renderer a UI set registered as `name`: a native
/// component's props and events, and children over what it draws.
unsafe extern "C" fn gpu_view(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    make_gpu_view(cx, arg(argc, argv, 0), arg(argc, argv, 1))
}

fn make_gpu_view(cx: *mut JsContext, name: JsValue, spec: JsValue) -> JsValue {
    native(cx, render_native, 1, &mut [name, spec, qjs::JS_TRUE])
}

/// The strings of array `spec[key]`; `None` (an exception pending) when
/// the array's length throws or is longer than [`dom::MAX_ARRAY_ITEMS`].
fn names(cx: *mut JsContext, spec: JsValue, key: &CStr) -> Option<Vec<String>> {
    let mut out = Vec::new();
    // SAFETY: reads of live values; every value got is freed.
    unsafe {
        if !qjs::JS_IsObject(spec) {
            return Some(out);
        }
        let list = qjs::JS_GetPropertyStr(cx, spec, key.as_ptr());
        if qjs::JS_IsArray(list) {
            // Read natively: a sparse array is as long as it says.
            let Some(len) = dom::checked_len(cx, list) else {
                qjs::JS_FreeValue(cx, list);
                return None;
            };
            for i in 0..len {
                let v = qjs::JS_GetPropertyUint32(cx, list, i);
                if let Some(s) = dom::string_arg(cx, v) {
                    out.push(s);
                }
                qjs::JS_FreeValue(cx, v);
            }
        }
        qjs::JS_FreeValue(cx, list);
    }
    Some(out)
}

fn handler_name(event: &str) -> String {
    let mut c = event.chars();
    match c.next() {
        Some(first) => format!("on{}{}", first.to_ascii_uppercase(), c.as_str()),
        None => "on".to_owned(),
    }
}

unsafe extern "C" fn render_native(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: three data values (name, spec, whether it is a GPU view).
    let (name, spec, gpu) = unsafe { (*data, *data.add(1), qjs::JS_ToBool(cx, *data.add(2)) == 1) };
    let props = arg(argc, argv, 0);
    let Some(own) = names(cx, spec, c"props") else {
        return qjs::JS_EXCEPTION;
    };
    let Some(events) = names(cx, spec, c"events") else {
        return qjs::JS_EXCEPTION;
    };
    let tag = if gpu { Tag::GpuView } else { Tag::Native };
    let node = match dom::create_element(cx, tag) {
        Ok(node) => node,
        Err(e) => return e,
    };
    let result = (|| -> Result<(), JsValue> {
        dom::set_prop_value(cx, node, "component", name)?;
        let mut skip: Vec<String> = own.clone();
        skip.extend(events.iter().map(|e| handler_name(e)));
        skip.push("children".into());
        let skip_refs: Vec<&str> = skip.iter().map(String::as_str).collect();
        dom::spread_except(cx, node, props, &skip_refs)?;
        // A GPU view's children show over what it draws.
        if gpu {
            let reader = dom::prop_reader(cx, props, "children");
            let r = dom::insert_value_at(cx, node, reader, None);
            // SAFETY: ours.
            unsafe { qjs::JS_FreeValue(cx, reader) };
            r?;
        }
        // Its own props, as the component's (`$name`), followed.
        for key in &own {
            let get = dom::prop_reader(cx, props, key);
            let wire = format!("${key}");
            let r = dom::bind_prop_with(cx, node, &wire, get);
            // SAFETY: ours.
            unsafe { qjs::JS_FreeValue(cx, get) };
            r?;
        }
        if !events.is_empty() {
            let on = native(cx, native_event, 1, &mut [props]);
            let r = dom::set_handler(
                cx,
                dom::node_id(cx, node).unwrap_or(0),
                EventKind::NativeEvent,
                on,
            );
            // SAFETY: ours.
            unsafe { qjs::JS_FreeValue(cx, on) };
            r?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => reactive::finish_value(cx, node),
        Err(e) => {
            // SAFETY: ours.
            unsafe { qjs::JS_FreeValue(cx, node) };
            e
        }
    }
}

/// A native component's event: to its `on<Event>` handler.
unsafe extern "C" fn native_event(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (the props); values got are freed.
    unsafe {
        let props = *data;
        let e = arg(argc, argv, 0);
        let name = qjs::JS_GetPropertyStr(cx, e, c"name".as_ptr());
        let handler = dom::string_arg(cx, name).map(|n| {
            let k = CString::new(handler_name(&n)).unwrap_or_default();
            qjs::JS_GetPropertyStr(cx, props, k.as_ptr())
        });
        qjs::JS_FreeValue(cx, name);
        let Some(handler) = handler else {
            return qjs::JS_EXCEPTION;
        };
        if !qjs::JS_IsFunction(cx, handler) {
            qjs::JS_FreeValue(cx, handler);
            return UNDEFINED;
        }
        let mut args = [qjs::JS_GetPropertyStr(cx, e, c"data".as_ptr())];
        let r = qjs::JS_Call(cx, handler, UNDEFINED, 1, args.as_mut_ptr());
        qjs::JS_FreeValue(cx, args[0]);
        qjs::JS_FreeValue(cx, handler);
        r
    }
}

/// `nativeModule(specifier)`: the exports of the UI set the embedding app
/// registered under `specifier`, as one object, the same each call.
unsafe extern "C" fn native_module(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let Some(specifier) = dom::string_arg(cx, arg(argc, argv, 0)) else {
        // SAFETY: throws on a live context.
        return unsafe { qjs::JS_ThrowTypeError(cx, c"nativeModule: a specifier string".as_ptr()) };
    };
    let Some(m) = crate::modules::host_module(cx, &specifier) else {
        let message = CString::new(format!(
            "nativeModule: nothing is registered under \"{specifier}\"; the embedding app \
             registers its functions as a UI set of that name (`Registry::ui_set(\"{specifier}\")` \
             in its engines' UI sets)"
        ))
        .unwrap_or_default();
        // SAFETY: throws on a live context; `%s` keeps the message literal.
        return unsafe { qjs::JS_ThrowReferenceError(cx, c"%s".as_ptr(), message.as_ptr()) };
    };

    m
}

/// `nsh/native`.
pub(crate) const NATIVE_EXPORTS: &[Item] = &[
    (
        "nativeComponent",
        Export::Function(native_component, 2),
        Ts::function(
            "A component for the native component the embedding app registered as\n`name` (Swift `NshAppView.register(component:)`, Java\n`NshView.registerComponent`). It is laid out like a view, at the size its\nstyle gives it, else at the size the component reports. Its `ref` calls\ncommands: `ref.command(\"zoomTo\", { level: 3 })`. Where nothing is\nregistered under `name`, it renders an empty view.",
            &[
                "<P extends object = {}, E extends object = {}>(name: string, spec: NativeComponentSpec<P, E>): (props: NativeComponentProps<P, E>) => JSX.Element",
            ],
        ),
    ),
    (
        "gpuView",
        Export::Function(gpu_view, 2),
        Ts::function(
            "A component for the GPU views drawn by the renderer a UI set registered as\n`name` (Rust `gpu_renderer(\"gallery/scene\", …)` of `nsh-gpu` in the app's\n`#[native_module]` function): its renderer draws the box with the GPU on a\nthread of its own, every frame it needs, under the view's children. It\ntakes every prop of a `View`, its own props `P` (sent to the renderer;\nan animated value reaches it on every frame it changes, without JS) and\nhandlers of the events `E` it emits. Where nothing is registered under\n`name`, or the device has no GPU, it draws nothing of its own.",
            &[
                "<P extends object = {}, E extends object = {}>(name: string, spec: NativeComponentSpec<P, E>): (props: GpuViewProps<P, E>) => JSX.Element",
            ],
        ),
    ),
    (
        "nativeModule",
        Export::Function(native_module, 1),
        Ts::function(
            "The exports of the UI set the embedding app registered as `specifier`\n(`Registry::ui_set(\"host/trading\")` among its engines' UI sets: Rust\n`set_ui_sets`, `EngineConfig::ui_sets`): its modules, classes, functions\nand components, as one object, the same on every call. The app declares\nthe type `T` itself, so it builds with the stock `nsh build`:\n`nativeModule<{ Trading: TradingApi }>(\"host/trading\").Trading.quote(\"AAPL\")`.\nCalls work as through an import: plain functions return their value,\n`async` ones a promise, and callbacks can be called later by Rust. Where\nnothing is registered under `specifier`, it throws a `ReferenceError`\nnaming it.",
            &["<T extends object>(specifier: string): T"],
        ),
    ),
];

/// `nsh/native`'s types.
pub(crate) const NATIVE_TYPES: &str = r#"/** Handlers of a native component's events: `regionChange` -> `onRegionChange`. */
export type NativeEventHandlers<E> = { [K in keyof E & string as `on${Capitalize<K>}`]?: (data: E[K]) => void };

/** The props of a native component: a view's (style, classes, layout,
 * accessibility, `ref`), its own `P` and handlers of its events `E`. Each
 * number or string (color) prop may also be an animated value: the
 * platform then pushes its value (a number or a color) to the component
 * on every frame it changes, without JS. */
export type NativeComponentProps<P, E> = Omit<ViewProps, "children" | "ref"> & { ref?: NativeComponentRef | ((node: NativeComponentRef) => void) } & { [K in keyof P]: NonNullable<P[K]> extends number | string ? P[K] | AnimatedNode : P[K] } & NativeEventHandlers<E>;

/** The props of a GPU view (`gpuView`): a view's, with its children over
 * what the renderer draws, the renderer's own props `P` (numbers and
 * colors may be animated values, which reach it without JS) and handlers
 * of its events `E`. */
export type GpuViewProps<P, E> = Omit<ViewProps, "ref"> & { ref?: ViewRef | ((node: ViewRef) => void) } & { [K in keyof P]: NonNullable<P[K]> extends number | string ? P[K] | AnimatedNode : P[K] } & NativeEventHandlers<E>;

/** What a native component takes and emits. */
export interface NativeComponentSpec<P, E> {
  /** Its own props: sent to the component (any JSON value), each when it
   * changes; an animated value is pushed on every frame it changes. */
  props: readonly (keyof P & string)[];
  /** The events it emits. */
  events?: readonly (keyof E & string)[];
}
"#;
