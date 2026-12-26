//! A browser-owned JavaScript host for the local engine.
//!
//! The browser loads ES modules asynchronously after `LocalEngine::start`.
//! This boundary only exchanges typed operations and events; it does not
//! evaluate source or accept QuickJS bytecode. The host schedules a pump
//! after each browser turn and stops accepting callbacks when disposed.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

use nsh_core::{
    EventKind, EventPayload, NodeId, Op, TextEngine,
    element::{JsEvent, Posts, Registry, ThemeTokens, Tokens},
    time::Instant,
};

use crate::{
    AppError, AppErrorKind, Bundle, BundleCode, Chunk, Environment, FetchEvent, HotUpdate, Limits,
    MountSink,
    script::{NetworkQueue, SystemConfig},
};

/// Services attached to a browser host when its local engine starts.
#[non_exhaustive]
pub struct Services {
    /// The same capability-scoped Rust system services supplied to native JS.
    pub system: nsh_core::element::System,
    /// The embedding host bridge.
    pub host: Rc<dyn nsh_core::host_channel::HostBridge>,
    /// Wakes the local engine after browser callbacks.
    pub wake: Arc<dyn Fn() + Send + Sync>,
    /// The UI sets registered by this app and its runtime.
    pub registries: Vec<Registry>,
    /// Calls posted by Rust, ordered with operations from JavaScript.
    pub posts: Posts,
    /// The initial device environment.
    pub environment: Environment,
    /// The initial design tokens.
    pub tokens: Arc<Tokens>,
    /// The initial theme.
    pub theme: ThemeTokens,
    /// The engine's clock, which the host's timers and `Date` read: a
    /// test's manual one moves only when the test moves it.
    pub clock: nsh_core::time::Clock,
}

impl Default for Services {
    fn default() -> Self {
        Self {
            system: Default::default(),
            host: Rc::new(UnconfiguredHost),
            wake: Arc::new(|| {}),
            registries: Vec::new(),
            posts: Default::default(),
            environment: Default::default(),
            tokens: Default::default(),
            theme: Default::default(),
            clock: Default::default(),
        }
    }
}

struct UnconfiguredHost;
impl nsh_core::host_channel::HostBridge for UnconfiguredHost {
    fn available(&self) -> bool {
        false
    }
    fn params(&self) -> nsh_core::JsonValue {
        serde_json::json!({})
    }
    fn call(&self, _: u64, _: &str, _: nsh_core::JsonValue) -> Result<(), String> {
        Err("no embedding host was configured".into())
    }
    fn post(&self, _: &str, _: nsh_core::JsonValue) {}
}

/// The browser's side of an engine turn. Implementations must not retain
/// a mutable state borrow across a call into JavaScript: callbacks can
/// synchronously reenter the host. Disposal invalidates all pending work.
pub trait Host {
    /// Attach the core before the browser imports the entry module.
    fn initialize(&self, services: Services) -> Result<(), String>;
    /// Take operations queued by completed JavaScript calls.
    fn take_ops(&self) -> nsh_core::TakenOps;
    /// Deliver a native input event.
    fn dispatch_event(&self, id: NodeId, event: EventKind, payload: &EventPayload);
    /// Deliver typed Rust results, component events and render requests.
    fn deliver(&self, event: JsEvent);
    /// Bind the reusable cells of a virtual list.
    fn bind_list(&self, list: NodeId, binds: &[(u32, u32)]);
    /// What the runtime calls row `index` of virtual list `list`: the key
    /// `onSelectionChange`'s `anchor` and `focus` name its item by, as the
    /// list names its items (`keyExtractor`, else the item's `key` or `id`,
    /// else its index). [`nsh_core::selection::ListItemKey::NotMine`] by
    /// default, and for a list the runtime does not hold.
    fn list_item_key(&self, list: NodeId, index: u32) -> nsh_core::selection::ListItemKey {
        let _ = (list, index);
        nsh_core::selection::ListItemKey::NotMine
    }
    /// Run callbacks posted by Rust, preserving their order.
    fn run_posted(&self);
    /// Whether callbacks remain queued.
    fn has_posted(&self) -> bool;
    /// Whether JS committed ops nothing has taken yet ([`Host::take_ops`]):
    /// what a callback queued while the platform applied a batch.
    fn has_pending_ops(&self) -> bool {
        false
    }
    /// Update the device environment.
    fn set_environment(&self, environment: &Environment);
    /// Update what the user last gave the surface input with
    /// (`inputModality()`). A host without that accessor ignores it.
    fn set_input_modality(&self, modality: nsh_core::platform::InputModality) {
        let _ = modality;
    }
    /// Update the appearance the app asked for (`set_color_scheme` in Rust).
    fn set_appearance(&self, appearance: nsh_core::platform::Appearance) {
        let _ = appearance;
    }
    /// Update design tokens.
    fn set_tokens(&self, tokens: Arc<Tokens>);
    /// Update the theme.
    fn set_theme_tokens(&self, theme: ThemeTokens);
    /// Take fonts registered by loaded modules.
    fn take_fonts(&self, out: &mut Vec<String>);
    /// Whether the browser host needs an animation frame.
    fn wants_frame(&self) -> bool;
    /// Deliver an animation frame.
    fn run_frame(&self);
    /// Complete native animations.
    fn animations_finished(&self, finished: &[nsh_core::animation::Finished]);
    /// Deliver an embedding host event.
    fn host_event(&self, name: &str, data: nsh_core::JsonValue);
    /// Complete an embedding host call.
    fn host_reply(&self, id: u64, result: Result<nsh_core::JsonValue, String>);
    /// When the earliest timer the host keeps on the engine's clock is
    /// due. A host whose timers run in the browser's event loop keeps none.
    fn next_timer(&self) -> Option<Instant> {
        None
    }
    /// Run the timers due at `now`.
    fn run_timers(&self, now: Instant) {
        let _ = now;
    }
    /// Move what JavaScript asked of the requests it routes through the
    /// engine's network (`fetch` in a test session) into `out`, in order.
    fn take_network(&self, out: &mut Vec<(u32, crate::FetchOp)>) {
        let _ = out;
    }
    /// Deliver what happened to request `id`.
    fn fetch_event(&self, id: u32, event: FetchEvent) {
        let _ = (id, event);
    }
    /// Fail request `id`, which the app's capabilities do not grant:
    /// `message` says why, `url` is the URL refused (`fetch` rejects with
    /// `code` `ERR_ACCESS_DENIED`).
    fn fetch_refused(&self, id: u32, message: &str, url: &str) {
        let _ = url;
        self.fetch_event(id, FetchEvent::Failed(message.to_owned()));
    }
    /// The reason the host stopped, if it did.
    fn fatal(&self) -> Option<String>;
    /// Stop the host and cancel pending callbacks and promises.
    fn stop(&self, reason: String);
}

nsh_core::pooled_thread_local! {
    static NEXT: RefCell<Option<Rc<dyn Host>>> = RefCell::new(None);
}

/// A registration for the immediately following local-engine startup.
/// Dropping it also clears a registration that startup did not consume.
#[derive(Default)]
#[non_exhaustive]
pub struct Registration(Option<Rc<dyn Host>>);
impl Drop for Registration {
    fn drop(&mut self) {
        let Some(host) = &self.0 else {
            return;
        };
        NEXT.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot
                .as_ref()
                .is_some_and(|pending| Rc::ptr_eq(pending, host))
            {
                slot.take();
            }
        });
    }
}

/// Supply the browser host for one `LocalEngine::start` on this thread.
/// A second registration before startup is an error, never a replacement.
pub fn register(host: Rc<dyn Host>) -> Result<Registration, String> {
    NEXT.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_some() {
            return Err("a browser host is already awaiting startup".into());
        }
        *slot = Some(host.clone());
        Ok(Registration(Some(host)))
    })
}

pub(crate) struct Script(Rc<dyn Host>);
impl Drop for Script {
    fn drop(&mut self) {
        self.0.stop("the app was disposed".into());
    }
}
impl Script {
    #[allow(
        clippy::too_many_arguments,
        reason = "same startup boundary as the native host"
    )]
    pub(crate) fn start<M: TextEngine + 'static>(
        bundle: &Bundle,
        _limits: Limits,
        sets: &[Registry],
        posts: Posts,
        environment: &Environment,
        // A browser page has no displays of its own (`displays()` is empty).
        _displays: &[nsh_core::desktop::Display],
        tokens: Arc<Tokens>,
        theme: ThemeTokens,
        _text: Rc<M>,
        _stop: Arc<AtomicBool>,
        sink: Rc<dyn MountSink>,
        system: SystemConfig,
    ) -> Option<(Self, u128)> {
        let result: Result<(Self, u128), String> = (|| {
            if matches!(
                bundle.code,
                BundleCode::Bytecode(_) | BundleCode::PluginSource { .. }
            ) {
                return Err(
                    "the browser JavaScript host cannot execute QuickJS bytecode or plugin source"
                        .into(),
                );
            }
            let host = NEXT
                .with(|slot| slot.borrow_mut().take())
                .ok_or_else(|| "no browser JavaScript host was registered".to_owned())?;
            let script = Self(host);
            let services = nsh_core::element::System::new(
                Arc::new(system.access),
                system.data_dir,
                system.paths,
                Default::default(),
            )
            .with_websocket(system.websocket)
            .with_refuse_connections(system.refuse_connections)
            .with_filesystem(system.filesystem)
            .with_app_url(system.app_url)
            .with_media_session(system.media_session)
            .with_base_url(bundle.base_url.clone())
            .with_os(environment.os)
            .with_clipboard_images(environment.clipboard_images);
            script.0.initialize(Services {
                system: services,
                host: system.host,
                wake: system.wake,
                registries: sets.to_vec(),
                posts,
                environment: *environment,
                tokens,
                theme,
                // Startup runs on the engine's clock.
                clock: nsh_core::time::current(),
            })?;
            Ok((script, 0))
        })();
        match result {
            Ok(value) => Some(value),
            Err(message) => {
                sink.report(&AppError::new(AppErrorKind::Load, &message));
                None
            }
        }
    }
    pub(crate) fn report(
        &self,
        sink: &dyn MountSink,
        kind: AppErrorKind,
        what: &str,
        message: &str,
    ) {
        sink.report(&AppError::new(kind, &format!("{what}: {message}")));
    }
    pub(crate) fn chunk(&self, _: Result<Chunk, (String, String)>) {}
    pub(crate) fn take_chunk_requests(&self, _: &mut Vec<String>) {}
    pub(crate) fn hot_update(&self, _: HotUpdate, sink: &dyn MountSink) {
        self.report(
            sink,
            AppErrorKind::Load,
            "hot update",
            "browser modules require a fresh app instance",
        );
    }
    pub(crate) fn dispatch_event(&self, id: NodeId, event: EventKind, payload: &EventPayload) {
        self.0.dispatch_event(id, event, payload);
    }
    pub(crate) fn deliver(&self, event: JsEvent) {
        self.0.deliver(event);
    }
    pub(crate) fn bind_list(&self, list: NodeId, binds: &[(u32, u32)]) {
        self.0.bind_list(list, binds);
    }
    pub(crate) fn list_item_key(
        &self,
        list: NodeId,
        index: u32,
    ) -> nsh_core::selection::ListItemKey {
        self.0.list_item_key(list, index)
    }
    // The web culls no content (`EngineConfig::content_culling` is off
    // there): its `<Each>` renders every row.
    pub(crate) fn set_lazy_rows(&self, _: bool) {}
    pub(crate) fn host_event(&self, name: &str, data: nsh_core::JsonValue) {
        self.0.host_event(name, data);
    }

    pub(crate) fn deliver_space_message(&self, _: &nsh_core::JsonValue) {}

    pub(crate) fn deliver_space_binary(&self, _: &[u8]) {}

    pub(crate) fn notify_ready(&self) {}
    pub(crate) fn host_reply(&self, id: u64, result: Result<nsh_core::JsonValue, String>) {
        self.0.host_reply(id, result);
    }
    pub(crate) fn animations_finished(&self, finished: &[nsh_core::animation::Finished]) {
        self.0.animations_finished(finished);
    }
    pub(crate) fn take_ops(&self, out: &mut Vec<Op>, runs: &mut Vec<std::ops::Range<usize>>) {
        crate::append_taken(out, runs, self.0.take_ops());
    }
    pub(crate) fn run_posted(&self) {
        self.0.run_posted();
    }
    pub(crate) fn has_posted(&self) -> bool {
        self.0.has_posted()
    }
    pub(crate) fn has_pending_ops(&self) -> bool {
        self.0.has_pending_ops()
    }
    // Browser timers and promise jobs run in the browser event loop, except
    // those of a realm on a manual clock, which the host keeps.
    pub(crate) fn next_timer(&self) -> Option<Instant> {
        self.0.next_timer()
    }
    pub(crate) fn run_timers(&self, now: Instant) {
        self.0.run_timers(now);
    }
    pub(crate) fn run_system(&self) {}
    pub(crate) fn wants_frame(&self) -> bool {
        self.0.wants_frame()
    }
    // The browser's frames carry their own time (its rAF timestamp).
    pub(crate) fn run_frame(&self, _: Instant) {
        self.0.run_frame();
    }
    pub(crate) fn set_environment(&self, value: &Environment) {
        self.0.set_environment(value);
    }
    /// A browser page has no displays of its own.
    pub(crate) fn set_displays(&self, _: &[nsh_core::desktop::Display]) {}
    /// A browser page has no performance monitor: `fpsEnabled()` stays
    /// false.
    pub(crate) fn set_fps_enabled(&self, _: bool) {}
    /// Nor its stats: `perfStats()` stays null.
    pub(crate) fn set_perf_stats(&self, _: Option<&nsh_core::platform::PerfStats>) {}
    pub(crate) fn set_input_modality(&self, modality: nsh_core::platform::InputModality) {
        self.0.set_input_modality(modality);
    }
    pub(crate) fn set_appearance(&self, appearance: nsh_core::platform::Appearance) {
        self.0.set_appearance(appearance);
    }
    pub(crate) fn set_tokens(&self, value: Arc<Tokens>) {
        self.0.set_tokens(value);
    }
    pub(crate) fn set_theme_tokens(&self, value: ThemeTokens) {
        self.0.set_theme_tokens(value);
    }
    pub(crate) fn take_fonts(&self, out: &mut Vec<String>) {
        self.0.take_fonts(out);
    }
    pub(crate) fn take_network(&self, out: &mut NetworkQueue) {
        self.0.take_network(&mut out.ops);
    }
    pub(crate) fn fetch_event(&self, id: u32, event: FetchEvent) {
        self.0.fetch_event(id, event);
    }
    pub(crate) fn fetch_refused(&self, id: u32, message: &str, url: &str) {
        self.0.fetch_refused(id, message, url);
    }
    pub(crate) fn supports_gc(&self) -> bool {
        false
    }
    pub(crate) fn collect_garbage(&self) {}
    pub(crate) fn take_auto_gcs(&self) -> (u32, std::time::Duration) {
        (0, std::time::Duration::ZERO)
    }
    pub(crate) fn heap_usage(&self) -> (u64, u64) {
        (0, 0)
    }
    pub(crate) fn heap_bytes(&self) -> u64 {
        0
    }
    pub(crate) fn fatal(&self) -> Option<String> {
        self.0.fatal()
    }
    pub(crate) fn stop(&self, reason: String) {
        self.0.stop(reason);
    }
}
