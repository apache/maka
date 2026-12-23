//! The state of a context's natives: the reactive graph and the renderer,
//! reached through the context's opaque pointer (natives get the context)
//! and, for class finalizers and GC marks (which get the runtime), through
//! a per-thread map from runtime to state.
//!
//! Natives take short references to one part at a time and never hold one
//! across a call into JS or a free of a JS value: either may re-enter
//! (another native, a finalizer).

use std::{cell::RefCell, ffi::c_void, ptr, rc::Rc};

use nsh_core::element::Registry;
use rquickjs::{Ctx, qjs};
use rustc_hash::FxHashMap;

use crate::{
    components::Components, dom::Dom, env::Env, host::Shared, list::Lists, modules::ModuleTable,
    reactive::Graph,
};

pub(crate) struct State {
    pub(crate) graph: Graph,
    pub(crate) dom: Dom,
    pub(crate) env: Env,
    /// `nsh/i18n`: the app's translations.
    pub(crate) i18n: crate::i18n::I18n,
    pub(crate) components: Components,
    pub(crate) lists: Lists,
    pub(crate) platform: crate::platform_modules::PlatformModules,
    pub(crate) menus: crate::desktop::Menus,
    pub(crate) windows: crate::window::Windows,
    pub(crate) touches: crate::touch::Touches,
    pub(crate) animations: crate::animated::Animations,
    pub(crate) canvases: crate::canvas::Canvases,
    pub(crate) web: crate::web::Web,
    pub(crate) classes: crate::classes::Classes,
    pub(crate) hot: crate::hot::Hot,
    pub(crate) actions: crate::input_action::Actions,
    pub(crate) keymap: crate::keymap::Keymap,
    /// `nsh/host`: listeners, kept events and calls waiting for answers.
    pub(crate) host_channel: crate::host_channel::HostChannel,
    /// `SpaceBridge`: controlled parent<->plugin JSON and binary channel.
    pub(crate) space_bridge: crate::space_bridge::SpaceBridgeState,
    pub(crate) chunks: crate::chunks::Chunks,
    /// `nsh/extensions`: the run's extensions and their activation.
    pub(crate) extensions: crate::extensions::Extensions,
    /// The native modules the context serves (the loader reads it).
    pub(crate) modules: ModuleTable,
}

nsh_core::pooled_thread_local! {
    /// The state of each runtime (one context per runtime), for finalizers.
    static STATES: RefCell<FxHashMap<usize, usize>> = RefCell::default();
}

/// The state of `cx`, set by [`install`] (callers project the part they
/// use, never a reference to the whole).
#[inline]
pub(crate) fn state(cx: *mut qjs::JSContext) -> *mut State {
    // SAFETY: reading the opaque pointer of a live context.
    unsafe { qjs::JS_GetContextOpaque(cx) as *mut State }
}

/// The state of runtime `rt`, if it has one (finalizers may run after
/// [`uninstall`], while the context is freed).
pub(crate) fn of_runtime(rt: *mut qjs::JSRuntime) -> Option<*mut State> {
    STATES.with(|m| m.borrow().get(&(rt as usize)).map(|&p| p as *mut State))
}

/// Makes the state of `cx`: the graph, the renderer and their classes,
/// the environment, and the module loader of the native modules (with the
/// UI sets `ui_sets`); the JS calls Rust posts queue in `posts`.
pub(crate) fn install(
    cx: &Ctx<'_>,
    shared: Rc<Shared>,
    ui_sets: &[Registry],
    posts: nsh_core::element::Posts,
    sandboxed: bool,
) -> rquickjs::Result<()> {
    let raw = cx.as_raw().as_ptr();
    // SAFETY: registering classes on the context's runtime; the state is
    // freed by `uninstall`.
    unsafe {
        let rt = qjs::JS_GetRuntime(raw);
        let dom = Dom::new(raw, shared)?;
        let classes = crate::classes::Classes::new(posts);
        let modules = if sandboxed {
            ModuleTable::new_sandbox(ui_sets)
        } else {
            ModuleTable::new(ui_sets)
        };
        // Built last before publication: `new_graph` owns raw JSValues
        // (`boundary_key`, `loading_key`) with no `Drop`, so nothing fallible
        // or unwinding may run between it and `JS_SetContextOpaque`.
        let graph = crate::reactive::new_graph(raw)?;
        let state = Box::into_raw(Box::new(State {
            graph,
            dom,
            env: Env::default(),
            i18n: Default::default(),
            components: Components::default(),
            lists: Lists::default(),
            platform: Default::default(),
            menus: Default::default(),
            windows: Default::default(),
            touches: Default::default(),
            animations: Default::default(),
            canvases: Default::default(),
            web: Default::default(),
            classes,
            hot: Default::default(),
            actions: crate::input_action::Actions::new(raw),
            keymap: Default::default(),
            host_channel: Default::default(),
            space_bridge: Default::default(),
            chunks: Default::default(),
            extensions: Default::default(),
            modules,
        }));
        qjs::JS_SetContextOpaque(raw, state as *mut c_void);
        STATES.with(|m| m.borrow_mut().insert(rt as usize, state as usize));
        crate::dom::init(raw)?;
        crate::env::init(raw)?;
        crate::modules::install(cx, &(*state).modules);
        Ok(())
    }
}

/// Frees the state of `cx` and every JS value it holds: before the
/// context goes (QuickJS checks that nothing is left).
pub(crate) fn uninstall(cx: &Ctx<'_>) {
    let raw = cx.as_raw().as_ptr();
    // SAFETY: the state `install` made; no JS runs from here on.
    unsafe {
        let p = qjs::JS_GetContextOpaque(raw) as *mut State;
        if p.is_null() {
            return;
        }
        state_system_cleanup(raw);
        // Unregistered first: the frees below finalize nodes and graph
        // objects, whose finalizers then only free their own data.
        let rt = qjs::JS_GetRuntime(raw);
        STATES.with(|m| m.borrow_mut().remove(&(rt as usize)));
        qjs::JS_SetContextOpaque(raw, ptr::null_mut());
        let mut state = Box::from_raw(p);
        // The typed modules' objects (the global `process` among them).
        state.modules.free_objects();
        // First: what the frees below finalize finds Rust's callbacks
        // released and their calls refused.
        state.classes.free_all();
        state.hot.free_all();
        state.chunks.free_all();
        state.extensions.free_all();
        state.keymap.free_all();
        state.host_channel.free_all();
        state.space_bridge.free_all();
        state.web.free_all();
        state.i18n.free_all(raw);
        state.canvases.free_all(raw);
        state.animations.free_all(raw);
        state.platform.free_all(raw);
        state.modules.free_all(raw);
        state.menus.free_all(raw);
        state.windows.free_all(raw);
        state.touches.free_all(raw);
        state.lists.free_all(raw);
        state.components.free_all(raw);
        state.env.free_all(raw);
        state.dom.free_all(raw);
        crate::reactive::free_all(&mut state.graph, raw);
    }
}

/// Cancels native work while the context state is still reachable.
fn state_system_cleanup(raw: *mut qjs::JSContext) {
    crate::dom::shared(raw).system_locals.close_all();
}
