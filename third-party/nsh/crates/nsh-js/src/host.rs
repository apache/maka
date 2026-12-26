use std::{
    cell::{Cell, RefCell},
    ffi::CStr,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use nsh_core::{
    EventKind, EventPayload, NodeId, Op, PayloadValue, TouchPhase, js::Limits,
    platform::Environment, selection::ListItemKey, time::Instant,
};
use rquickjs::{
    AsyncRuntime, CatchResultExt, Ctx, Function, Module, Persistent, Promise, Value,
    function::{Args, Opt, Rest},
    qjs,
};

use crate::{
    console,
    error::JsError,
    net::{FetchEvent, NetworkQueue, RequestId},
    protocol::Warnings,
    rejections::Rejections,
    sandbox::{self, Budget, Phase},
    standard::scheduler::{Context, Scheduler},
    timers::Timers,
    web,
};

/// Receives JS errors: uncaught exceptions ([`Host::set_error_handler`])
/// or unhandled promise rejections ([`Host::set_rejection_handler`]).
pub type ErrorHandler = Box<dyn Fn(&JsError)>;
/// Told that an extension's activation failed
/// ([`Host::set_extension_failure_handler`]): its id and what it threw.
pub type ExtensionFailureHandler = Rc<dyn Fn(&str, &str)>;
type ExitHandler = Rc<dyn Fn(i32)>;

/// State shared between the host and the native functions installed in JS.
/// Only touched on the JS thread.
#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) ops: RefCell<Vec<Op>>,
    /// Where in `ops` each run of one component's props begins and ends:
    /// the ops one element update wrote together, as only the writer knows.
    pub(crate) prop_runs: RefCell<nsh_core::PropRuns>,
    /// Whether the app may answer an input's edit by writing the text the
    /// input had, which queues no op ([`Host::take_ops`] looks for it).
    pub(crate) watches_texts: Cell<bool>,
    /// Native nodes collected since the last [`Host::take_ops`] (their
    /// finalizers queue here: the op queue may be borrowed meanwhile).
    pub(crate) releases: RefCell<Vec<NodeId>>,
    pub(crate) menu_releases: std::cell::OnceCell<crate::desktop::MenuReleases>,
    /// Native animation nodes and composites collected meanwhile.
    pub(crate) animation_releases: RefCell<Vec<nsh_core::animation::AnimationOp>>,
    timers: RefCell<Timers>,
    /// Per-VM host delegate for capability-gated exit requests.
    pub(crate) system_exit_handler: RefCell<Option<ExitHandler>>,
    /// The embedding app's side of `nsh/host` (the engine's bridge).
    pub(crate) host_bridge: RefCell<Option<Rc<dyn nsh_core::host_channel::HostBridge>>>,
    pub(crate) system_websocket:
        RefCell<Option<std::sync::Arc<dyn nsh_core::websocket::WebSocketTransport>>>,
    /// What the host refuses the app's sockets and WebSockets with (a
    /// test's network); `None`: they connect.
    pub(crate) system_refuse_connections: RefCell<Option<nsh_core::element::RefuseConnections>>,
    /// Permissions and host-selected app directory for native system operations.
    pub(crate) system_access: RefCell<nsh_core::access::Access>,
    pub(crate) system_filesystem:
        RefCell<Option<std::sync::Arc<dyn nsh_core::filesystem::FileSystem>>>,
    pub(crate) system_updater: RefCell<Option<std::sync::Arc<dyn nsh_core::runtime::UpdaterHost>>>,
    /// The core's address (`UrlScheme.url()`).
    pub(crate) system_app_url: RefCell<nsh_core::url_scheme::AppUrlCell>,
    /// The core's media session snapshot (`MediaSession`).
    pub(crate) system_media_session: RefCell<nsh_core::media_session::MediaSessionCell>,
    pub(crate) system_data_dir: RefCell<Option<std::path::PathBuf>>,
    /// Where the app's bundled (`asset:/…`) files are on disk: a packaged
    /// desktop app's own. `process.run` of an `asset:/…` program resolves
    /// it through this.
    pub(crate) system_asset_base: RefCell<Option<nsh_core::image::AssetBase>>,
    pub(crate) system_paths: RefCell<nsh_core::access::TrustedPaths>,
    /// The VM's counts of limited resources for Rust modules (`net`'s
    /// sockets), handed to their calls' `System`.
    pub(crate) system_quotas: nsh_core::element::Quotas,
    /// The VM's scheduler, for native transports that start its I/O runtime.
    #[cfg_attr(
        not(all(not(target_arch = "wasm32"), feature = "websocket")),
        allow(dead_code)
    )]
    pub(crate) scheduler: std::rc::Weak<Scheduler>,
    /// The VM's state of the runtime's Rust modules (`process`'s
    /// children), closed when the VM goes.
    pub(crate) system_locals: nsh_core::element::Locals,
    /// The lazy standard globals installed so far (bits of `standard::LAZY`).
    pub(crate) lazy_globals: Cell<u8>,
    /// Worker completion wakes the owning engine without polling.
    pub(crate) system_wake: RefCell<Option<Arc<dyn Fn() + Send + Sync>>>,
    pub(crate) warnings: RefCell<Warnings>,
    pub(crate) net: RefCell<NetworkQueue>,
    /// Requests whose response bodies were collected unread (finalizers
    /// queue them here; the next [`Host::take_network`] cancels them).
    pub(crate) dropped_fetches: RefCell<Vec<RequestId>>,
    /// Font assets imported by the app, not yet registered.
    pub(crate) fonts: RefCell<Vec<String>>,
    /// `requestAnimationFrame` callbacks waiting for the next frame.
    frames: RefCell<Vec<(u32, Persistent<Function<'static>>)>>,
    /// The callbacks of the frame being run that have not run yet, so that a
    /// callback of this frame can still cancel a later one.
    running_frames: RefCell<std::collections::VecDeque<(u32, Persistent<Function<'static>>)>>,
    next_frame_id: std::cell::Cell<u32>,
    /// Measures one line of text for `measureText` (the engine's text
    /// engine).
    pub(crate) measurer: RefCell<Option<TextMeasurer>>,
    /// Lays one line out for `measureText`'s font extent.
    pub(crate) line_measurer: RefCell<Option<LineExtentMeasurer>>,
    /// The VM's limits.
    pub(crate) limits: Limits,
    /// Why the VM was stopped (out of memory, over a quota): no JS runs
    /// after that.
    pub(crate) fatal: RefCell<Option<String>>,
    /// Rejected promises without a handler, until the end of the turn.
    rejections: RefCell<Rejections>,
}

impl Shared {
    /// Stops the VM for `reason` (the first reason wins).
    pub(crate) fn stop(&self, reason: String) {
        self.fatal.borrow_mut().get_or_insert(reason);
    }
}

/// Measures the width of one line of `text` in `font`, in points.
pub type TextMeasurer =
    Box<dyn Fn(&nsh_core::canvas::CanvasFont, &str) -> nsh_core::geometry::Points>;

/// Lays one line of `text` in `font` out: the font's ascent and descent on
/// it, in points.
pub type LineExtentMeasurer = Box<
    dyn Fn(
        &nsh_core::canvas::CanvasFont,
        &str,
    ) -> (nsh_core::geometry::Points, nsh_core::geometry::Points),
>;

/// One QuickJS runtime + context with the nsh host APIs installed.
pub struct Host {
    // Field order matters: the context must drop before the runtime.
    cx: Context,
    rt: RefCell<Option<AsyncRuntime>>,
    scheduler: Rc<Scheduler>,
    /// Set by the heap's allocator when it refuses an allocation.
    exhausted: Arc<AtomicBool>,
    /// Bytes the JS heap holds, kept by its allocator.
    heap_bytes: Arc<std::sync::atomic::AtomicUsize>,
    shared: Rc<Shared>,
    on_error: Option<ErrorHandler>,
    on_rejection: Option<ErrorHandler>,
    budget: Budget,
    evaluations: RefCell<Vec<Persistent<Promise<'static>>>>,
    entry_depth: Cell<usize>,
    coverage: RefCell<Option<crate::CoverageSink>>,
    /// The runtime, for its collection threshold (`JS_GetGCThreshold`).
    raw_rt: *mut qjs::JSRuntime,
    /// Calls into JS during which QuickJS collected by itself (its
    /// allocation threshold was crossed; one per call, however many it
    /// held) since [`Host::take_auto_gcs`], and the longest such call (an
    /// upper bound of the pause).
    auto_gcs: Cell<(u32, Duration)>,
}

/// How a VM is set up.
#[derive(Clone, Default)]
pub struct HostOptions {
    /// Resource limits.
    pub limits: Limits,
    /// Removes `eval` and the function constructors and freezes the shared
    /// prototypes (see `sandbox`). Off for development bundles.
    pub harden: bool,
    /// The UI sets apps import as native modules
    /// (`nsh_base::registry()`, served as `nsh/base`, and an app's own).
    pub ui_sets: Vec<nsh_core::element::Registry>,
    /// The queue of the JS calls Rust posts (`Callback::post`,
    /// `call_async`): the engine hands the core the same one
    /// ([`nsh_core::Core::set_posts`]), which releases the calls posted
    /// during a synchronous call in order with the ops.
    pub posts: nsh_core::element::Posts,
    /// The URL relative request URLs (`fetch("/api")`, `new Request("x")`)
    /// resolve against: the page's on the web. `None` (native hosts):
    /// they are invalid, as there is no document they belong to.
    pub base_url: Option<String>,
    /// When set, runs this VM as a physically isolated `<PluginSurface>`
    /// sandbox: forces hardening and non-zero limits, strips privileged
    /// host/system modules and globals, and injects frozen `SpaceBridge`.
    pub space_bridge: Option<Arc<dyn nsh_core::space_bridge::SpaceBridgeSink>>,
}

impl std::fmt::Debug for HostOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostOptions")
            .field("limits", &self.limits)
            .field("harden", &self.harden)
            .field("ui_sets", &self.ui_sets.len())
            .field("base_url", &self.base_url)
            .field("space_bridge", &self.space_bridge.is_some())
            .finish()
    }
}

impl Host {
    /// Creates a runtime with the default limits, not hardened, and installs
    /// `console`, timers and the op bridge.
    pub fn new() -> Result<Host, JsError> {
        Self::with_options(HostOptions::default())
    }

    /// Creates a runtime set up by `options` and installs `console`, timers
    /// and the op bridge.
    pub fn with_options(options: HostOptions) -> Result<Host, JsError> {
        let sandboxed = options.space_bridge.is_some();
        let limits = if sandboxed {
            let defaults = nsh_core::space_bridge::PluginSurfaceLimits::default().to_limits();
            Limits {
                memory_bytes: if options.limits.memory_bytes == 0 {
                    defaults.memory_bytes
                } else {
                    options.limits.memory_bytes
                },
                stack_bytes: if options.limits.stack_bytes == 0 {
                    defaults.stack_bytes
                } else {
                    options.limits.stack_bytes
                },
                load_budget: if options.limits.load_budget == Duration::MAX {
                    defaults.load_budget
                } else {
                    options.limits.load_budget
                },
                call_budget: if options.limits.call_budget == Duration::MAX {
                    defaults.call_budget
                } else {
                    options.limits.call_budget
                },
                ..options.limits
            }
        } else {
            options.limits
        };
        // The allocator enforces the heap limit (`set_memory_limit` does
        // nothing with one) and tells when it was reached.
        let (allocator, exhausted, heap_bytes) = sandbox::HeapAllocator::new(limits.memory_bytes);
        let scheduler = Scheduler::new();
        let rt = AsyncRuntime::new_with_alloc(allocator)?;
        scheduler.ready(rt.set_loader(crate::modules::Resolver, crate::modules::Loader));
        // The engine thread is spawned with a larger stack; keep a margin.
        scheduler.ready(rt.set_max_stack_size(limits.stack_bytes));
        let budget = Budget::new(limits);
        scheduler.ready(rt.set_interrupt_handler(Some(budget.interrupt_handler(None))));
        let cx = Context::full(&rt, scheduler.clone())?;
        let shared = Rc::new(Shared {
            limits,
            scheduler: Rc::downgrade(&scheduler),
            ..Shared::default()
        });
        let tracked = shared.clone();
        scheduler.ready(rt.set_host_promise_rejection_tracker(Some(Box::new(
            move |cx, promise, reason, handled| {
                tracked
                    .rejections
                    .borrow_mut()
                    .track(&cx, promise, reason, handled);
            },
        ))));
        // SAFETY: the context is live; its runtime outlives it.
        let raw_rt = cx.with(|cx| unsafe { qjs::JS_GetRuntime(cx.as_raw().as_ptr()) });
        // Construct `Host` before installing context state so any early error
        // (or unwind) drops `Host` and runs `stop_work()` in the safe order:
        // `state::uninstall`, `cx.retire`, clearing the rejection tracker and
        // `shared.rejections`, then dropping `rt`.
        let host = Host {
            raw_rt,
            auto_gcs: Cell::new((0, Duration::ZERO)),
            cx,
            rt: RefCell::new(Some(rt)),
            scheduler,
            exhausted,
            heap_bytes,
            shared,
            on_error: None,
            on_rejection: None,
            budget,
            evaluations: RefCell::new(Vec::new()),
            entry_depth: Cell::new(0),
            coverage: RefCell::new(None),
        };
        host.cx
            .with(|cx| {
                crate::state::install(
                    &cx,
                    host.shared.clone(),
                    &options.ui_sets,
                    options.posts.clone(),
                    sandboxed,
                )?;
                web::web(cx.as_raw().as_ptr()).base_url = options
                    .base_url
                    .as_deref()
                    .and_then(|u| url::Url::parse(u).ok());
                install(&cx, &host.shared, sandboxed)?;
                if let Some(bridge) = options.space_bridge.clone() {
                    crate::standard::install_sandbox(&cx)?;
                    // Strip ambient network constructors inside plugin sandboxes.
                    let globals = cx.globals();
                    for name in ["fetch", "WebSocket", "Request", "Response", "Headers"] {
                        let _ = globals.remove(name);
                    }
                    crate::space_bridge::install(&cx, bridge)?;
                } else {
                    crate::standard::install(&cx)?;
                }
                // Before hardening freezes the globals.
                crate::clock::install(&cx)?;
                if options.harden || sandboxed {
                    sandbox::harden(&cx)?;
                }
                Ok(())
            })
            .map_err(|e| {
                host.cx.with(|cx| {
                    // Runtime-level C APIs (such as `JS_NewClass`) can fail on
                    // OOM without setting a pending JS exception; map an
                    // exception-less `Error::Exception` to `Error::Allocation`
                    // instead of surfacing a misleading "uninitialized" error.
                    let e = match e {
                        rquickjs::Error::Exception
                            // SAFETY: reading the exception flag of a live context.
                            if unsafe { !qjs::JS_HasException(cx.as_raw().as_ptr()) } =>
                        {
                            rquickjs::Error::Allocation
                        }
                        other => other,
                    };
                    let err = JsError::from_engine(&cx, e);
                    // On heap exhaustion, QuickJS may leave a `null` exception
                    // or fail to allocate the error message string while
                    // formatting it; surface an explicit allocation error.
                    if host.exhausted.load(Ordering::Relaxed)
                        && !err.message.to_ascii_lowercase().contains("memory")
                        && !err.message.to_ascii_lowercase().contains("allocation")
                    {
                        JsError::from(rquickjs::Error::Allocation)
                    } else {
                        err
                    }
                })
            })?;
        Ok(host)
    }

    /// Aborts running JS (with an uncatchable exception) once `stop` is
    /// set: an engine shutting down never waits for a long-running script.
    pub fn set_stop_flag(&self, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        if let Some(rt) = self.rt.borrow().as_ref() {
            self.scheduler
                .ready(rt.set_interrupt_handler(Some(self.budget.interrupt_handler(Some(stop)))));
        }
    }

    /// Why the VM was stopped, if it was: it ran out of memory, or the app
    /// went over a quota. No JS runs after that; the views stay as they are.
    pub fn fatal(&self) -> Option<String> {
        self.shared.fatal.borrow().clone()
    }

    /// Stops the VM (e.g. the core refused an op over a quota).
    pub fn stop(&self, reason: String) {
        self.shared.stop(reason);
        if self.entry_depth.get() == 0 {
            self.stop_work();
        }
    }

    /// The VM's limits.
    pub fn limits(&self) -> &Limits {
        self.budget.limits()
    }

    /// Runs `f` (a call into JS) within the budget of `phase`; `None` once
    /// the VM was stopped.
    fn guarded<R>(&self, phase: Phase, f: impl FnOnce() -> R) -> Option<R> {
        if self.shared.fatal.borrow().is_some() {
            if self.entry_depth.get() == 0 {
                self.stop_work();
            }
            return None;
        }
        self.entry_depth.set(self.entry_depth.get() + 1);
        let running = self.budget.run(phase);
        let outer = self.entry_depth.get() == 1;
        let watch = (outer && self.rt.borrow().is_some()).then(|| {
            // QuickJS resets the threshold after each collection it starts
            // by itself, to 1.5 times the live heap; nothing else in a call
            // into JS sets it. When the heap comes back to the same size (an
            // animation's steady state) that is the value it had, so mark it
            // first: one byte more, a value the reset does not write (it is
            // even wherever `malloc` sizes are).
            // SAFETY: the live runtime of this host.
            let marked = unsafe { qjs::JS_GetGCThreshold(self.raw_rt) } | 1;
            unsafe { qjs::JS_SetGCThreshold(self.raw_rt, marked) };
            (marked, Instant::now())
        });
        let result = f();
        if let Some((marked, start)) = watch {
            // SAFETY: as above.
            if self.rt.borrow().is_some()
                && unsafe { qjs::JS_GetGCThreshold(self.raw_rt) } != marked
            {
                let (count, longest) = self.auto_gcs.get();
                self.auto_gcs.set((count + 1, longest.max(start.elapsed())));
            }
        }
        drop(running);
        // The app may have caught running out (it is an `InternalError`):
        // the VM stops all the same.
        if self.exhausted.load(Ordering::Relaxed) && self.shared.fatal.borrow().is_none() {
            self.uncaught(&JsError::new("out of memory".to_owned()));
        }
        self.entry_depth.set(self.entry_depth.get() - 1);
        if self.entry_depth.get() == 0 && self.fatal().is_some() {
            self.stop_work();
        }
        Some(result)
    }

    /// Collects test coverage before this VM is retired.
    #[doc(hidden)]
    pub fn set_coverage_sink(&mut self, sink: Option<crate::CoverageSink>) {
        *self.coverage.get_mut() = sink;
    }

    /// Retire native work and JS together while retaining the core's rendered
    /// snapshot and already queued operations. Never called under a JS entry.
    fn stop_work(&self) {
        self.scheduler.disable();
        self.shared.system_wake.borrow_mut().take();
        self.shared.system_exit_handler.borrow_mut().take();
        self.evaluations.borrow_mut().clear();
        self.shared.timers.borrow_mut().clear();
        self.shared.frames.borrow_mut().clear();
        self.shared.running_frames.borrow_mut().clear();
        if self.cx.is_live() {
            if let Some(sink) = self.coverage.borrow_mut().take() {
                let _running = self.budget.run(Phase::Load);
                self.cx.with(|cx| sink.collect(cx));
            }
            self.cx.with(|cx| crate::state::uninstall(&cx));
            self.cx.retire();
        }
        // After the state, whose freeing may reject what waits on it;
        // the rejections' values go before the runtime.
        if let Some(rt) = self.rt.borrow().as_ref() {
            self.scheduler
                .ready(rt.set_host_promise_rejection_tracker(None));
        }
        self.shared.rejections.borrow_mut().clear();
        self.rt.borrow_mut().take();
    }

    /// What an error from a call means: an overrun budget or exhausted
    /// memory get a message saying so (exhausted memory also stops the VM).
    fn classify(&self, mut err: JsError) -> JsError {
        if let Some(trip) = self.budget.take_trip() {
            err.message = format!("{trip}\n{}", err.message);
        } else if self.exhausted.load(Ordering::Relaxed) {
            let reason = format!(
                "the script ran out of memory (the JS heap is limited to {} MB) and was stopped. \
                 Keep large data out of JS: load it in pages, or keep it on the native side \
                 (a server, a native module) and hand JS only what it shows.",
                self.budget.limits().memory_bytes >> 20
            );
            self.shared.stop(reason.clone());
            err.message = format!("{reason}\n{}", err.message);
        }
        err
    }

    /// The error for a call refused because the VM was stopped.
    fn stopped(&self) -> JsError {
        JsError::new(self.fatal().unwrap_or_default())
    }

    /// Sets what canvas `measureText` measures with.
    pub fn set_text_measurer(&mut self, measurer: TextMeasurer) {
        *self.shared.measurer.borrow_mut() = Some(measurer);
    }

    /// Sets what canvas `measureText`'s `fontBoundingBoxAscent` /
    /// `fontBoundingBoxDescent` lay the line out with (without it they are 0).
    pub fn set_line_extent_measurer(&mut self, measurer: LineExtentMeasurer) {
        *self.shared.line_measurer.borrow_mut() = Some(measurer);
    }

    /// Sets the handler for uncaught exceptions (in event handlers, timers and
    /// promise jobs). Without a handler they are logged.
    pub fn set_error_handler(&mut self, handler: ErrorHandler) {
        self.on_error = Some(handler);
    }

    /// Actual native module exports for declaration generation. This evaluates
    /// trusted module initializers only, without running user bundles or jobs.
    pub(crate) fn standard_exports(&self) -> Result<Vec<(String, Vec<String>)>, JsError> {
        self.guarded(Phase::Load, || {
            self.cx
                .with(|cx| {
                    crate::standard::NAMES
                        .iter()
                        .map(|name| {
                            let module = crate::modules::load_module(&cx, name)
                                .catch(&cx)
                                .map_err(JsError::caught)?;
                            let (module, promise) =
                                module.eval().catch(&cx).map_err(JsError::caught)?;
                            if let Some(result) = promise.result::<()>() {
                                result.catch(&cx).map_err(JsError::caught)?;
                            }
                            let namespace =
                                module.namespace().catch(&cx).map_err(JsError::caught)?;
                            let mut exports = namespace
                                .keys::<String>()
                                .collect::<rquickjs::Result<Vec<_>>>()
                                .catch(&cx)
                                .map_err(JsError::caught)?;
                            exports.sort();
                            Ok(((*name).to_owned(), exports))
                        })
                        .collect::<Result<Vec<(String, Vec<String>)>, JsError>>()
                })
                .map_err(|error| self.classify(error))
        })
        .unwrap_or_else(|| Err(self.stopped()))
    }

    /// Sets the handler for unhandled promise rejections: promises still
    /// rejected without a handler once a turn's jobs ran (as browsers
    /// report them). Without a handler they are logged (target `js`, level
    /// error), as `unhandled rejection: <reason>`.
    pub fn set_rejection_handler(&mut self, handler: ErrorHandler) {
        self.on_rejection = Some(handler);
    }

    /// Evaluates a bundle given as source.
    pub fn eval_source(&self, source: &str) -> Result<(), JsError> {
        self.guarded(Phase::Load, || {
            let promise = self
                .cx
                .with(|cx| -> Result<_, JsError> {
                    let module = Module::declare(cx.clone(), crate::BUNDLE_NAME, source)
                        .catch(&cx)
                        .map_err(JsError::caught)?;
                    let (_, promise) = module.eval().catch(&cx).map_err(JsError::caught)?;
                    // Its failure is the bundle's, reported as such.
                    mark_handled(&cx, &promise);
                    Ok(Persistent::save(&cx, promise))
                })
                .map_err(|e| self.classify(e))?;
            self.finish_evaluation(promise)
        })
        .unwrap_or_else(|| Err(self.stopped()))
    }

    /// Poll native work outside the context lock. A module awaiting I/O remains
    /// owned by the VM and resumes on its engine wake, without blocking input.
    fn finish_evaluation(&self, promise: Persistent<Promise<'static>>) -> Result<(), JsError> {
        self.run_jobs();
        let result = self.cx.with(|cx| {
            let restored = promise
                .clone()
                .restore(&cx)
                .map_err(|e| JsError::from_engine(&cx, e))?;
            Ok::<_, JsError>(
                restored
                    .result::<()>()
                    .map(|r| r.catch(&cx).map_err(JsError::caught)),
            )
        })?;
        match result {
            Some(result) => result.map_err(|e| self.classify(e)),
            None => {
                self.evaluations.borrow_mut().push(promise);
                Ok(())
            }
        }
    }

    fn settle_evaluations(&self) {
        let pending = self.evaluations.take();
        for promise in pending {
            let result = self.cx.with(|cx| match promise.clone().restore(&cx) {
                Ok(promise) => promise
                    .result::<()>()
                    .map(|r| r.catch(&cx).map_err(JsError::caught)),
                Err(error) => Some(Err(JsError::from_engine(&cx, error))),
            });
            match result {
                Some(Err(error)) => self.uncaught(&error),
                Some(Ok(())) => {}
                None => self.evaluations.borrow_mut().push(promise),
            }
        }
    }

    /// Evaluates a classic script named `name` (for stack traces) and
    /// returns whether its completion value is `true`: development updates
    /// report whether they could be applied.
    pub fn eval_script(&self, name: &str, source: &str) -> Result<bool, JsError> {
        self.guarded(Phase::Load, || self.eval_script_unguarded(name, source))
            .unwrap_or_else(|| Err(self.stopped()))
    }

    fn eval_script_unguarded(&self, name: &str, source: &str) -> Result<bool, JsError> {
        let applied = self.cx.with(|cx| -> Result<bool, JsError> {
            let mut options = rquickjs::context::EvalOptions::default();
            options.global = true;
            options.strict = false;
            options.filename = Some(name.to_owned());
            let value: rquickjs::Value<'_> = cx
                .eval_with_options(source, options)
                .catch(&cx)
                .map_err(JsError::caught)?;
            Ok(value.as_bool() == Some(true))
        });
        let applied = applied.map_err(|e| self.classify(e))?;
        self.run_jobs();
        Ok(applied)
    }

    /// Evaluates a bundle compiled with [`crate::compile_bytecode`].
    pub fn eval_bytecode(&self, bytecode: &[u8]) -> Result<(), JsError> {
        self.guarded(Phase::Load, || {
            let promise = self
                .cx
                .with(|cx| -> Result<_, JsError> {
                    // SAFETY: bytecode comes from `compile_bytecode` with the same
                    // QuickJS build; QuickJS does not validate arbitrary input.
                    let module = unsafe { Module::load(cx.clone(), bytecode) }
                        .catch(&cx)
                        .map_err(JsError::caught)?;
                    let (_, promise) = module.eval().catch(&cx).map_err(JsError::caught)?;
                    // Its failure is the bundle's, reported as such.
                    mark_handled(&cx, &promise);
                    Ok(Persistent::save(&cx, promise))
                })
                .map_err(|e| self.classify(e))?;
            self.finish_evaluation(promise)
        })
        .unwrap_or_else(|| Err(self.stopped()))
    }

    /// Gives the VM chunk `id` of a split bundle (an ES module as
    /// `nsh-bundler` makes it), before the bundle is evaluated or when it
    /// was asked for ([`Host::take_chunk_requests`]); the imports waiting
    /// for it continue. `asset_base` is this module's imported-resource
    /// directory (`import.meta.assetBase`); `None` uses the app's root.
    pub fn add_chunk_source(&self, id: &str, source: String, asset_base: Option<String>) {
        self.add_chunk(id, crate::modules::ChunkCode::Source(source), asset_base);
    }

    /// [`Host::add_chunk_source`] for a chunk compiled with
    /// [`crate::compile_chunk_bytecode`].
    ///
    /// # Safety
    ///
    /// As [`Host::eval_bytecode`]: bytecode from this QuickJS build, from a
    /// trusted source (QuickJS does not validate it).
    pub unsafe fn add_chunk_bytecode(
        &self,
        id: &str,
        bytecode: Vec<u8>,
        asset_base: Option<String>,
    ) {
        self.add_chunk(
            id,
            crate::modules::ChunkCode::Bytecode(bytecode),
            asset_base,
        );
    }

    fn add_chunk(&self, id: &str, code: crate::modules::ChunkCode, asset_base: Option<String>) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                crate::chunks::add(
                    cx.as_raw().as_ptr(),
                    id,
                    crate::modules::ChunkModule { code, asset_base },
                )
            });
            self.run_jobs();
        });
    }

    /// Chunk `id` could not be loaded: the imports waiting for it reject
    /// with `message`. A later import asks for it again.
    pub fn chunk_failed(&self, id: &str, message: &str) {
        self.guarded(Phase::Call, || {
            self.cx
                .with(|cx| crate::chunks::failed(cx.as_raw().as_ptr(), id, message));
            self.run_jobs();
        });
    }

    /// Gives the VM the extension packages of this run (`nsh/extensions`'
    /// `Extensions.list()`): those its launcher loaded, whose code the host
    /// gives as chunks named [`nsh_core::js::extension_chunk`] (with
    /// [`Host::add_chunk_bytecode`] for a verified package's bytecode), and
    /// those it did not (`ExtensionState::Incompatible`). Call it before
    /// evaluating the bundle. `Extensions.activate(api)` imports the loaded
    /// ones.
    pub fn set_extensions(&self, extensions: Vec<nsh_core::runtime::ExtensionInfo>) {
        if self.fatal().is_some() || !self.cx.is_live() {
            return;
        }
        self.cx.with(|cx| {
            // SAFETY: the context's state, for this call.
            unsafe { &(*crate::state::state(cx.as_raw().as_ptr())).extensions }.set(extensions)
        });
    }

    /// Maps script locations (`bundle.js:3:5`) to the app's sources in
    /// debug warnings that name where app code ran (a signal written in an
    /// effect).
    pub fn set_source_mapper(&self, mapper: std::rc::Rc<dyn Fn(&str) -> String>) {
        #[cfg(not(debug_assertions))]
        let _ = mapper;
        #[cfg(debug_assertions)]
        {
            if self.fatal().is_some() || !self.cx.is_live() {
                return;
            }
            self.cx.with(|cx| {
                // SAFETY: the graph, for this call; no JS runs.
                unsafe { crate::reactive::graph(cx.as_raw().as_ptr()) }
                    .data
                    .source_mapper = Some(mapper);
            });
        }
    }

    /// Sets what is told that an extension's activation failed: its default
    /// export threw or its promise rejected. It gets the extension's id and
    /// what it threw (message and stack, as the VM has them). Without one,
    /// failures are logged.
    pub fn set_extension_failure_handler(&self, handler: ExtensionFailureHandler) {
        if self.fatal().is_some() || !self.cx.is_live() {
            return;
        }
        self.cx.with(|cx| {
            // SAFETY: the context's state, for this call.
            unsafe { &(*crate::state::state(cx.as_raw().as_ptr())).extensions }
                .set_failure_handler(handler)
        });
    }

    /// Sets the engine-internal handler for runtime extension events
    /// (`Extensions.install`, `Extensions.uninstall`, activation, and restore).
    #[doc(hidden)]
    pub fn set_extension_runtime_handler(
        &self,
        handler: Rc<dyn Fn(crate::runtime_extensions::Event)>,
    ) {
        if self.fatal().is_some() || !self.cx.is_live() {
            return;
        }
        self.cx.with(|cx| {
            // SAFETY: the context's state, for this call.
            unsafe { &(*crate::state::state(cx.as_raw().as_ptr())).extensions }
                .set_runtime_handler(handler)
        });
    }

    /// Picks the next chunk specifier for extension `id` in this VM.
    #[doc(hidden)]
    pub fn next_extension_chunk(&self, id: &str) -> (String, bool) {
        if !self.cx.is_live() {
            return (nsh_core::js::extension_chunk(id), false);
        }
        self.cx.with(|cx| {
            let raw = cx.as_raw().as_ptr();
            // SAFETY: the context's state, for this call.
            unsafe { &(*crate::state::state(raw)).extensions }.next_chunk(raw, id)
        })
    }

    /// Settles a pending runtime `Extensions.install` request and runs the
    /// resulting microtasks.
    #[doc(hidden)]
    pub fn complete_extension_install(
        &self,
        request_id: u64,
        result: Result<(nsh_core::runtime::ExtensionInfo, String), (String, Option<&'static str>)>,
    ) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let raw = cx.as_raw().as_ptr();
                // SAFETY: the context's state, for this call.
                unsafe { &(*crate::state::state(raw)).extensions }
                    .complete_install(raw, request_id, result);
            });
            self.run_jobs();
        });
    }

    /// Settles a pending runtime `Extensions.uninstall` request and runs the
    /// resulting microtasks.
    #[doc(hidden)]
    pub fn complete_extension_uninstall(
        &self,
        request_id: u64,
        id: &str,
        result: Result<(), (String, Option<&'static str>)>,
    ) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let raw = cx.as_raw().as_ptr();
                // SAFETY: the context's state, for this call.
                unsafe { &(*crate::state::state(raw)).extensions }
                    .complete_uninstall(raw, request_id, id, result);
            });
            self.run_jobs();
        });
    }

    /// Updates the reported state of extension `id` in `Extensions.list()`.
    #[doc(hidden)]
    pub fn set_extension_state(&self, id: &str, state: nsh_core::runtime::ExtensionState) {
        if self.fatal().is_some() || !self.cx.is_live() {
            return;
        }
        self.cx.with(|cx| {
            // SAFETY: the context's state, for this call.
            unsafe { &(*crate::state::state(cx.as_raw().as_ptr())).extensions }
                .set_state(id, state);
        });
    }

    /// Moves the ids of the chunks the app imports and the VM does not have
    /// (since the last call) into `out`: the host loads each and hands it
    /// over with [`Host::add_chunk_source`] or [`Host::chunk_failed`].
    pub fn take_chunk_requests(&self, out: &mut Vec<String>) {
        if !self.cx.is_live() {
            return;
        }
        self.cx.with(|cx| {
            // SAFETY: the context's state, for this call.
            unsafe { &(*crate::state::state(cx.as_raw().as_ptr())).chunks }.take_requests(out)
        });
    }

    /// Delivers what the core hands JS after a commit
    /// ([`nsh_core::Core::take_events`]): a node's event to its handler, a
    /// Rust component's event to its `on<Event>` prop, a call's result to
    /// its promise (converted now).
    pub fn deliver(&self, event: nsh_core::element::JsEvent) {
        if let nsh_core::element::JsEvent::Event(id, kind, payload) = &event {
            self.dispatch_event(*id, *kind, payload);
            return;
        }
        // What it carries is the app's (a result, an event): dropped
        // unused (JS stopped), its `Drop` must not unwind into the engine.
        let delivered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.guarded(Phase::Call, || {
                self.cx.with(|cx| {
                    let raw = cx.as_raw().as_ptr();
                    if crate::components::deliver(raw, event).is_err() {
                        self.report::<()>(&cx, Err(rquickjs::Error::Exception));
                    }
                });
                self.run_jobs();
            })
        }));
        if delivered.is_err() {
            log::error!(target: "js", "a value for JS panicked as it dropped");
        }
    }

    /// Delivers a parent JSON message to this plugin VM's `SpaceBridge.onMessage` listeners.
    pub fn deliver_space_message(&self, data: &nsh_core::JsonValue) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let res = crate::space_bridge::deliver_message(cx.as_raw().as_ptr(), data)
                    .map_err(|_| rquickjs::Error::Exception);
                self.report(&cx, res);
            });
            self.run_jobs();
        });
    }

    /// Delivers a parent raw binary frame to this plugin VM's `SpaceBridge.onBinary` listeners.
    pub fn deliver_space_binary(&self, bytes: &[u8]) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let res = crate::space_bridge::deliver_binary(cx.as_raw().as_ptr(), bytes)
                    .map_err(|_| rquickjs::Error::Exception);
                self.report(&cx, res);
            });
            self.run_jobs();
        });
    }

    /// Delivers a native event (and its data) to the node's JS handler.
    pub fn dispatch_event(&self, id: NodeId, event: EventKind, payload: &EventPayload) {
        let payload_in = payload;
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                // Touches: the responder system is native.
                if let (EventKind::Touch, EventPayload::Touch(touch)) = (event, payload) {
                    if crate::touch::dispatch(cx.as_raw().as_ptr(), touch).is_err() {
                        self.report::<()>(&cx, Err(rquickjs::Error::Exception));
                    }
                    return;
                }
                // Windows: their handles and listeners are native.
                if let (EventKind::Window, EventPayload::Window(window)) = (event, payload) {
                    crate::window::platform_event(cx.as_raw().as_ptr(), id, window);
                    return;
                }
                let raw = cx.as_raw().as_ptr();
                // Before its handler, whose writes answer this edit, and
                // without one: any write after the edit counts.
                if event == EventKind::ChangeText {
                    crate::dom::edited(raw, id);
                }
                // Nodes hold their handlers natively: check before allocating
                // JS payload objects for unhandled events.
                let handler = crate::dom::handler(raw, id, event);
                // An interrupted push can still send its opening end after
                // removal. Only the closing end retires the callbacks.
                if event == EventKind::TransitionEnd
                    && let EventPayload::Map(fields) = payload
                    && fields.contains(&("closing", PayloadValue::Bool(true)))
                {
                    crate::dom::forget_transition(raw, id);
                }
                let Some(handler) = handler else {
                    return;
                };
                // SAFETY: an owned function value of this context.
                let handler = unsafe { Value::from_raw(cx.clone(), handler) };
                let Some(f) = handler.into_function() else {
                    return;
                };
                let payload = match (event, payload) {
                    // `onChange({ value })`: the text, in one object as every
                    // event (`api-naming.md` "Payloads").
                    (EventKind::ChangeText, EventPayload::Text { text, .. }) => {
                        rquickjs::Object::new(cx.clone()).and_then(|o| {
                            o.set("value", text.as_str())?;
                            Ok(o.into_value())
                        })
                    }
                    (_, EventPayload::Value(value)) => payload_value(&cx, value),
                    // `onContentSizeChange({ size })`.
                    (EventKind::ContentSizeChange, EventPayload::Map(fields)) => {
                        rquickjs::Object::new(cx.clone()).and_then(|o| {
                            o.set("size", map_object(&cx, fields)?)?;
                            Ok(o.into_value())
                        })
                    }
                    // Presses always pass their event: where the backend
                    // does not know the pointer (a keyboard or assistive
                    // technology activation), at the view's origin with
                    // no clicks, as the DOM's `detail` of 0.
                    (
                        EventKind::Press
                        | EventKind::LongPress
                        | EventKind::PressDown
                        | EventKind::PressUp,
                        EventPayload::None,
                    ) => payload_object(&cx, &EventPayload::Press(nsh_core::PressEvent::default())),
                    // A selectable view's `onSelectionChange`: the ends of
                    // the selection in the list items, each `{ key, offset }`.
                    (EventKind::SelectionChange, EventPayload::Map(fields))
                        if fields.iter().any(|(k, _)| *k == "text") =>
                    {
                        text_selection(&cx, fields)
                    }
                    // A video's `onLoad`: `{ duration, size }` of the
                    // platforms' `duration`, `width` and `height`.
                    (EventKind::Load, EventPayload::Map(fields))
                        if fields.iter().any(|(k, _)| *k == "duration") =>
                    {
                        video_load(&cx, fields)
                    }
                    // `onCompositionChange({ composing, text })`: backend-only
                    // sink fields (such as macOS's marked-text offset) stay
                    // internal and do not reach JS.
                    (EventKind::CompositionChange, EventPayload::Map(fields)) => {
                        composition_change(&cx, fields)
                    }
                    (_, EventPayload::Drag(drag)) => drag_object(&cx, event, drag),
                    _ => payload_object(&cx, payload),
                };
                let result = payload.and_then(|payload| {
                    grant_user_files(raw, event, payload_in);
                    // One batch per event, as for Rust listeners (a component
                    // method it calls runs the effects first, `call_method`).
                    let threw = crate::keymap::in_event_of(raw, id, || {
                        crate::reactive::call_listener(raw, f.as_raw(), payload.as_raw())
                    });
                    let called = if threw {
                        Err(rquickjs::Error::Exception)
                    } else {
                        Ok(())
                    };
                    // Its effects ran at the batch's end: what they threw
                    // reaches error boundaries (or this listener) now.
                    if crate::reactive::finish_listener(raw) && called.is_ok() {
                        return Err(rquickjs::Error::Exception);
                    }
                    called
                });
                // A listener made under an error boundary fails into it.
                let result = match result {
                    Err(rquickjs::Error::Exception)
                        if crate::dom::catch_listener_failure(raw, id) =>
                    {
                        Ok(())
                    }
                    other => other,
                };
                self.report(&cx, result);
            });
            self.run_jobs();
        });
    }

    /// Whether `<Each>` leaves the rows the core may cull unrendered, as
    /// placeholders, until the core asks for them (`content_culling`);
    /// off by default. Set before evaluating the bundle.
    pub fn set_lazy_rows(&self, lazy: bool) {
        if self.fatal().is_some() || !self.cx.is_live() {
            return;
        }
        self.cx.with(|cx| {
            // SAFETY: the state of this host's context.
            unsafe { &(*crate::state::state(cx.as_raw().as_ptr())).dom }
                .lazy_rows
                .set(lazy);
        });
    }

    /// Marks the surface as an embedded desktop `AppView` whose caller owns
    /// the host window (plain `mount` renders directly into `ROOT_ID`).
    pub fn set_embedded(&self, embedded: bool) {
        if self.fatal().is_some() || !self.cx.is_live() {
            return;
        }
        self.cx.with(|cx| {
            // SAFETY: the state of this host's context.
            unsafe { &(*crate::state::state(cx.as_raw().as_ptr())).windows }
                .embedded
                .set(embedded);
        });
    }

    /// Asks a `List` to render items into cells: `(slot, item index)`
    /// pairs.
    pub fn bind_list(&self, list: NodeId, binds: &[(u32, u32)]) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                if let Some(Err(_)) = crate::list::bind(cx.as_raw().as_ptr(), list, binds) {
                    self.report::<()>(&cx, Err(rquickjs::Error::Exception));
                }
            });
            self.run_jobs();
        });
    }

    /// What row `index` of virtual list `list` is called: the key of a
    /// `List`'s item (`keyExtractor`, else the item's `key` or `id`, else
    /// its index), where a selection across the list starts and ends
    /// (`onSelectionChange`'s `anchor` and `focus`).
    /// [`ListItemKey::NotMine`] for a list that is not the runtime's;
    /// [`ListItemKey::Failed`] when the list has no key for the row: a
    /// `keyExtractor` that throws (reported as an uncaught exception) or
    /// gives neither a string nor a number, a row past the items, or a VM
    /// that stopped.
    pub fn list_item_key(&self, list: NodeId, index: u32) -> ListItemKey {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                crate::list::row_key(cx.as_raw().as_ptr(), list, index).unwrap_or_else(|()| {
                    self.report::<()>(&cx, Err(rquickjs::Error::Exception));
                    ListItemKey::Failed
                })
            })
        })
        .unwrap_or(ListItemKey::Failed)
    }

    /// Resolves the promises of finished (or interrupted) native animations.
    pub fn animations_finished(&self, finished: &[nsh_core::animation::Finished]) {
        self.guarded(Phase::Call, || {
            if finished.is_empty() {
                return;
            }
            self.cx.with(|cx| {
                let raw = cx.as_raw().as_ptr();
                for f in finished {
                    if crate::animated::finished(raw, f).is_err() {
                        self.report::<()>(&cx, Err(rquickjs::Error::Exception));
                    }
                }
            });
            self.run_jobs();
        });
    }

    /// Takes the ops committed by JS since the last call, with the runs of
    /// props that one element update wrote.
    pub fn take_ops(&self) -> nsh_core::TakenOps {
        if self.shared.watches_texts.get() {
            self.rewrite_texts();
        }
        let mut taken = nsh_core::TakenOps::default();
        self.shared.prop_runs.borrow_mut().take(0, &mut taken.runs);
        self.move_ops(&mut taken.ops);
        taken
    }

    /// Queues the texts that inputs the user typed into go back to
    /// ([`crate::dom::rewrite_texts`]). Here, once for all the app wrote
    /// since the edit: a later edit, or a write that changes the text,
    /// leaves nothing to queue.
    #[cold]
    fn rewrite_texts(&self) {
        if !self.cx.is_live() {
            return;
        }
        self.cx.with(|cx| {
            let watching = crate::dom::rewrite_texts(cx.as_raw().as_ptr()).unwrap_or_else(|_| {
                self.report::<()>(&cx, Err(rquickjs::Error::Exception));
                true
            });
            self.shared.watches_texts.set(watching);
        });
    }

    /// Whether [`Self::rewrite_texts`] has something to queue.
    fn has_rewritten_texts(&self) -> bool {
        self.shared.watches_texts.get()
            && self.cx.is_live()
            && self.cx.with(|cx| {
                // SAFETY: a short borrow of the live context's graph.
                unsafe { crate::reactive::graph(cx.as_raw().as_ptr()) }.has_rewritten()
            })
    }

    fn move_ops(&self, out: &mut Vec<Op>) {
        let mut ops = self.shared.ops.borrow_mut();
        if out.is_empty() {
            std::mem::swap(out, &mut ops);
        } else {
            out.append(&mut ops);
        }
        drop(ops);
        let mut releases = self.shared.releases.borrow_mut();
        out.extend(releases.drain(..).map(|id| Op::Release { id }));
        drop(releases);
        out.extend(
            self.shared
                .animation_releases
                .borrow_mut()
                .drain(..)
                .map(Op::Animation),
        );
    }

    /// Sets native system permissions and the app-specific trusted data directory.
    /// Process and file access require explicit grants, including in standalone apps.
    pub fn set_system_access(
        &self,
        access: nsh_core::access::Access,
        data_dir: Option<std::path::PathBuf>,
    ) {
        *self.shared.system_access.borrow_mut() = access;
        *self.shared.system_data_dir.borrow_mut() = data_dir;
    }

    /// Sets where the app's bundled (`asset:/…`) files are on disk: a
    /// packaged desktop app's own, beside the running runner (`process.run`
    /// of an `asset:/…` program resolves it through this).
    pub fn set_system_asset_base(&self, base: Option<nsh_core::image::AssetBase>) {
        *self.shared.system_asset_base.borrow_mut() = base;
    }

    /// Sets trusted application and home directory anchors for manifest grants.
    pub fn set_system_paths(&self, paths: nsh_core::access::TrustedPaths) {
        *self.shared.system_paths.borrow_mut() = paths;
    }

    /// Installs an app-private virtual filesystem. Capability checks stay in Rust.
    pub fn set_filesystem(
        &self,
        filesystem: Option<std::sync::Arc<dyn nsh_core::filesystem::FileSystem>>,
    ) {
        *self.shared.system_filesystem.borrow_mut() = filesystem;
    }

    /// Installs what `nsh/updater` runs on.
    pub fn set_updater(&self, updater: Option<std::sync::Arc<dyn nsh_core::runtime::UpdaterHost>>) {
        *self.shared.system_updater.borrow_mut() = updater;
    }

    /// Shares the core's address with the VM's modules (`UrlScheme.url()`).
    pub fn set_app_url(&self, app_url: nsh_core::url_scheme::AppUrlCell) {
        *self.shared.system_app_url.borrow_mut() = app_url;
    }

    /// Shares the core's media session snapshot with the VM's modules
    /// (`MediaSession`).
    pub fn set_media_session(&self, media_session: nsh_core::media_session::MediaSessionCell) {
        *self.shared.system_media_session.borrow_mut() = media_session;
    }

    /// Installs the host WebSocket transport.
    pub fn set_websocket_transport(
        &self,
        transport: Option<std::sync::Arc<dyn nsh_core::websocket::WebSocketTransport>>,
    ) {
        *self.shared.system_websocket.borrow_mut() = transport;
    }

    /// Refuses the app's connections (`net` sockets and both WebSocket
    /// APIs) with what `refuse` gives, before they reach the network: a
    /// test's (`nsh_core::element::System::refuse_connections`).
    pub fn set_refuse_connections(&self, refuse: Option<nsh_core::element::RefuseConnections>) {
        *self.shared.system_refuse_connections.borrow_mut() = refuse;
    }

    /// Connects `nsh/host` to the embedding app: its launch parameters, and
    /// where the app's calls and posts go. Call before evaluating the bundle
    /// (`host.params` is read when the module is first imported).
    pub fn set_host_bridge(&self, bridge: Rc<dyn nsh_core::host_channel::HostBridge>) {
        *self.shared.host_bridge.borrow_mut() = Some(bridge);
    }

    /// Delivers the embedding app's event `name` (`host.on`): to the
    /// listeners of its name, or kept until one is added.
    pub fn host_event(&self, name: &str, data: nsh_core::JsonValue) {
        if !self.cx.is_live() {
            return;
        }
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                crate::host_channel::deliver(cx.as_raw().as_ptr(), name, data);
            });
            self.run_jobs();
        });
    }

    /// Settles call `id` (`host.call`) with the embedding app's answer, or
    /// rejects it with the message.
    pub fn host_reply(&self, id: u64, result: Result<nsh_core::JsonValue, String>) {
        if !self.cx.is_live() {
            return;
        }
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                crate::host_channel::settle(cx.as_raw().as_ptr(), id, result);
            });
            self.run_jobs();
        });
    }

    /// Installs the meaning of `process.exit(code)` for this VM. The callback
    /// runs on the owning engine thread after the app's exit capability check.
    /// NSH never terminates the embedding process itself.
    pub fn set_exit_handler(&self, handler: Rc<dyn Fn(i32)>) {
        if self.fatal().is_some() {
            return;
        }
        *self.shared.system_exit_handler.borrow_mut() = Some(handler);
    }

    /// Wakes this host's engine when a process worker produces an event.
    pub fn set_system_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        if self.fatal().is_some() {
            return;
        }
        self.scheduler.set_wake(wake.clone());
        *self.shared.system_wake.borrow_mut() = Some(wake);
    }

    /// Retires released header menus on the VM thread and drains pending
    /// promise jobs (the runtime modules' work runs as core tasks, whose
    /// results arrive through the core).
    pub fn run_system(&self) {
        self.guarded(Phase::Call, || {
            if let Some(queue) = self.shared.menu_releases.get() {
                for screen in queue.screens.try_iter() {
                    self.cx
                        .with(|cx| crate::desktop::release_menus(cx.as_raw().as_ptr(), screen));
                }
            }
            self.run_jobs();
        });
    }

    /// Whether JS work is still pending in this VM: evaluations, timers or
    /// jobs. Workers wake the engine; this predicate does not schedule
    /// polling.
    pub fn has_system_tasks(&self) -> bool {
        if self.fatal().is_some() {
            return false;
        }
        !self.evaluations.borrow().is_empty()
            || self
                .scheduler
                .ready(self.rt.borrow().as_ref().expect("live VM").is_job_pending())
    }

    /// Earliest timer deadline, if any timer is pending.
    pub fn next_timer(&self) -> Option<Instant> {
        let timer = self.shared.timers.borrow_mut().next_deadline();
        let host = self
            .cx
            .is_live()
            .then(|| {
                self.cx
                    .with(|cx| crate::host_channel::next_deadline(cx.as_raw().as_ptr()))
            })
            .flatten();
        timer.into_iter().chain(host).min()
    }

    /// Runs all timers due at `now`.
    pub fn run_timers(&self, now: Instant) {
        if self.cx.is_live() {
            self.guarded(Phase::Call, || {
                self.cx
                    .with(|cx| crate::host_channel::expire(cx.as_raw().as_ptr(), now));
                self.run_jobs();
            });
        }
        loop {
            // Release the borrow before calling into JS: callbacks may add timers.
            let Some(callback) = self.shared.timers.borrow_mut().pop_due(now) else {
                break;
            };
            // Each callback, with the microtasks it queues, has a budget of its own.
            let ran = self.guarded(Phase::Call, || {
                self.cx.with(|cx| {
                    let result = (|| {
                        let args = callback
                            .args
                            .into_iter()
                            .map(|a| a.restore(&cx))
                            .collect::<rquickjs::Result<Vec<_>>>()?;
                        let mut call = Args::new(cx.clone(), args.len());
                        call.push_args(args)?;
                        call.apply::<()>(&callback.function.restore(&cx)?)
                    })();
                    self.report(&cx, result);
                });
                self.run_jobs();
            });
            if ran.is_none() {
                break;
            }
        }
    }

    /// Runs pending promise jobs and microtasks until the queue is empty,
    /// then reports the promises rejected meanwhile that are still without
    /// a handler ([`Host::set_rejection_handler`]). Every call from Rust
    /// into JS ends with it: it is the end of the turn.
    pub fn run_jobs(&self) {
        self.guarded(Phase::Call, || {
            loop {
                loop {
                    match self
                        .scheduler
                        .poll_job(self.rt.borrow().as_ref().expect("live VM"))
                    {
                        std::task::Poll::Ready(Ok(true)) => {}
                        std::task::Poll::Ready(Ok(false)) | std::task::Poll::Pending => break,
                        std::task::Poll::Ready(Err(err)) => {
                            let err = self.scheduler.ready(err.with(|cx| {
                                let caught = cx.catch();
                                let mut err = JsError::new(describe(caught.clone()));
                                err.null = caught.is_null();
                                err
                            }));
                            self.uncaught(&err);
                            if self.fatal().is_some() {
                                break;
                            }
                        }
                    }
                }
                if self.fatal().is_some() {
                    break;
                }
                self.settle_evaluations();
                // Rendering a reason may run JS (a getter) and queue jobs.
                if !self.report_rejections() {
                    break;
                }
            }
        });
    }

    /// Reports the rejections still unhandled; whether there were any.
    fn report_rejections(&self) -> bool {
        // Taken first: rendering a reason may run JS, which may reject.
        let rejections = self.shared.rejections.borrow_mut().take();
        if rejections.is_empty() {
            return false;
        }
        // A VM out of memory stops with that report; what failed for it is
        // not the app's to handle.
        if self.exhausted.load(Ordering::Relaxed) || self.shared.fatal.borrow().is_some() {
            return false;
        }
        self.cx.with(|cx| {
            for rejection in rejections {
                let mut text = String::new();
                if let Ok(reason) = rejection.reason(&cx) {
                    console::format_value(&reason, &mut text);
                }
                // An error without a stack ends with its empty line.
                text.truncate(text.trim_end().len());
                let err = JsError::new(text);
                match &self.on_rejection {
                    Some(handler) => handler(&err),
                    None => log::error!(target: "js", "unhandled rejection: {err}"),
                }
            }
        });
        true
    }

    /// How many rejections wait for the end of the turn (tests).
    #[cfg(test)]
    pub(crate) fn pending_rejections(&self) -> usize {
        self.shared.rejections.borrow().len()
    }

    /// Whether warning `message` was logged (tests).
    #[cfg(test)]
    pub(crate) fn warned(&self, message: &str) -> bool {
        self.shared.warnings.borrow().reported(message)
    }

    /// Runs `f` with the raw context (tests).
    #[cfg(test)]
    pub(crate) fn with_raw<R>(&self, f: impl FnOnce(*mut qjs::JSContext) -> R) -> R {
        self.cx.with(|cx| f(cx.as_raw().as_ptr()))
    }

    /// Whether an exception is pending outside any call (none should be).
    #[cfg(test)]
    pub(crate) fn has_exception(&self) -> bool {
        if !self.cx.is_live() {
            return false;
        }
        // SAFETY: a check on the live context.
        self.cx
            .with(|cx| unsafe { qjs::JS_HasException(cx.as_raw().as_ptr()) })
    }

    /// Runs the calls of JS functions Rust queued (`Callback::post`,
    /// `Callback::call_async`), in order; those queued meanwhile wait for
    /// the next call. The engine calls it each turn, after the core's work.
    pub fn run_posted(&self) {
        if self.fatal().is_some() {
            // Stopped for good: what waits for these calls is told so.
            if self.cx.is_live() {
                self.cx
                    .with(|cx| crate::classes::close(cx.as_raw().as_ptr()));
            }
            return;
        }
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let ran = crate::classes::run_posted(cx.as_raw().as_ptr());
                self.report(&cx, ran.map_err(|_| rquickjs::Error::Exception));
            });
            self.run_jobs();
        });
    }

    /// Releases the posts JS's ops park (as the core does) and runs the
    /// posted calls: for tests without a core.
    #[cfg(test)]
    pub(crate) fn run_posted_without_core(&self) {
        let mut ops = Vec::new();
        ops.extend(self.take_ops().ops);
        self.apply_posts(&mut ops);
        self.run_posted();
    }

    /// Applies the posts' ops among `ops` (as the core does: dropped, they
    /// release their places): for tests without a core.
    #[cfg(test)]
    pub(crate) fn apply_posts(&self, ops: &mut Vec<Op>) {
        ops.retain(|op| {
            !matches!(
                op,
                Op::Rust(nsh_core::element::RustOp {
                    run: nsh_core::element::RustCall::Post(_),
                    ..
                })
            )
        });
    }

    /// Whether JS committed ops nothing has taken yet ([`Host::take_ops`]):
    /// what a host callback queued while the platform applied a batch, after
    /// the pump that produced it returned.
    pub fn has_pending_ops(&self) -> bool {
        !self.shared.ops.borrow().is_empty()
            || !self.shared.releases.borrow().is_empty()
            || !self.shared.animation_releases.borrow().is_empty()
            || self.has_rewritten_texts()
    }

    /// Whether calls Rust queued wait for [`Host::run_posted`].
    pub fn has_posted(&self) -> bool {
        if !self.cx.is_live() {
            return false;
        }
        self.cx
            .with(|cx| crate::classes::has_posted(cx.as_raw().as_ptr()))
    }

    /// Moves the network requests and cancellations made since the last
    /// call into `out`.
    pub fn take_network(&self, out: &mut NetworkQueue) {
        if self.cx.is_live() && !self.shared.dropped_fetches.borrow().is_empty() {
            self.cx
                .with(|cx| crate::web::forget_dropped_fetches(cx.as_raw().as_ptr()));
        }
        out.ops.append(&mut self.shared.net.borrow_mut().ops);
    }

    /// Publishes the surface's environment to JS. Call once before
    /// evaluating the bundle (the runtime reads the initial value), then on
    /// every change.
    pub fn set_environment(&self, env: &Environment) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let result = (|| {
                    let raw = cx.as_raw().as_ptr();
                    // SAFETY: the state of this host's context.
                    unsafe { &(*crate::state::state(raw)).dom }.set_platform(env.os, env.desktop());
                    if crate::env::set_environment(raw, env).is_err() {
                        return Err(rquickjs::Error::Exception);
                    }
                    Ok(())
                })();
                self.report(&cx, result);
            });
            self.run_jobs();
        });
    }

    /// Publishes the displays to JS (`nsh/desktop`'s `displays()`). Call
    /// before evaluating the bundle where there are displays, then on every
    /// change; without a call they are none.
    pub fn set_displays(&self, displays: &[nsh_core::desktop::Display]) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let raw = cx.as_raw().as_ptr();
                let result = match crate::env::set_displays(raw, displays) {
                    Ok(()) => Ok(()),
                    Err(()) => Err(rquickjs::Error::Exception),
                };
                self.report(&cx, result);
            });
            self.run_jobs();
        });
    }

    /// Publishes whether the platform's performance monitor measures to JS
    /// (`nsh`'s `fpsEnabled()`). Call on every change; without a call it is
    /// off.
    pub fn set_fps_enabled(&self, enabled: bool) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let raw = cx.as_raw().as_ptr();
                let result = match crate::env::set_fps_enabled(raw, enabled) {
                    Ok(()) => Ok(()),
                    Err(()) => Err(rquickjs::Error::Exception),
                };
                self.report(&cx, result);
            });
            self.run_jobs();
        });
    }

    /// Publishes what the performance monitor measured last to JS (`nsh`'s
    /// `perfStats()`): `None` while it does not measure.
    pub fn set_perf_stats(&self, stats: Option<&nsh_core::platform::PerfStats>) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let raw = cx.as_raw().as_ptr();
                let result = match crate::env::set_perf_stats(raw, stats) {
                    Ok(()) => Ok(()),
                    Err(()) => Err(rquickjs::Error::Exception),
                };
                self.report(&cx, result);
            });
            self.run_jobs();
        });
    }

    /// Publishes what the user last gave the surface input with to JS
    /// (`nsh`'s `inputModality()`). Call on every change; without a call
    /// it is `null`.
    pub fn set_input_modality(&self, modality: nsh_core::platform::InputModality) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let raw = cx.as_raw().as_ptr();
                let result = match crate::env::set_input_modality(raw, modality) {
                    Ok(()) => Ok(()),
                    Err(()) => Err(rquickjs::Error::Exception),
                };
                self.report(&cx, result);
            });
            self.run_jobs();
        });
    }

    /// Publishes the app's appearance override (`set_color_scheme` in Rust)
    /// to JS (`colorScheme()`, `accentColor()`).
    pub fn set_appearance(&self, appearance: nsh_core::platform::Appearance) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let raw = cx.as_raw().as_ptr();
                let result = match crate::env::apply_appearance(raw, appearance) {
                    Ok(()) => Ok(()),
                    Err(()) => Err(rquickjs::Error::Exception),
                };
                self.report(&cx, result);
            });
            self.run_jobs();
        });
    }

    /// Publishes the design tokens the app is drawn with to JS (`token()`
    /// of `nsh`). Call before evaluating the bundle, then on every change.
    pub fn set_tokens(&self, tokens: std::sync::Arc<nsh_core::element::Tokens>) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                crate::env::set_tokens(cx.as_raw().as_ptr(), tokens);
            });
            self.run_jobs();
        });
    }

    /// Sets how the app's theme file makes the tokens it is drawn with
    /// ([`nsh_core::Core::theme_tokens`]): `token()` reads them from the
    /// entry's first statement on, before the theme reaches the core. Call
    /// before evaluating the bundle, then when the embedding app's tokens
    /// change.
    pub fn set_theme_tokens(&self, theme: nsh_core::element::ThemeTokens) {
        if self.fatal().is_some() || !self.cx.is_live() {
            return;
        }
        self.cx.with(|cx| {
            crate::env::set_theme_tokens(cx.as_raw().as_ptr(), theme);
        });
    }

    /// Sets what `appInfo()` reports for a bundle that came from a verified
    /// package: the app as its signed header names it. Its known fields
    /// (`id`, `name`, `version`, `build`) win over what the build wrote into
    /// the bundle, which a bundle signed again under a new build number
    /// still carries; `development` stays the build's. Call before
    /// evaluating the bundle, and only for a verified package.
    pub fn set_package_app_info(&self, info: nsh_core::platform::AppInfo) {
        if self.fatal().is_some() || !self.cx.is_live() {
            return;
        }
        self.cx.with(|cx| {
            crate::env::set_package_app_info(cx.as_raw().as_ptr(), info);
        });
    }

    /// The release of NSH the evaluated bundle was built for (`target`
    /// of `nsh:rt`); [`Release::FIRST_COMPATIBLE`] for one that names none.
    /// A behavior change applies to bundles built for its release or later.
    ///
    /// [`Release::FIRST_COMPATIBLE`]: crate::Release::FIRST_COMPATIBLE
    pub fn target(&self) -> crate::Release {
        if !self.cx.is_live() {
            return crate::Release::FIRST_COMPATIBLE;
        }
        self.cx.with(|cx| crate::env::target(cx.as_raw().as_ptr()))
    }

    /// True if JS asked for a display frame (`requestAnimationFrame`).
    pub fn wants_frame(&self) -> bool {
        !self.shared.frames.borrow().is_empty()
    }

    /// Runs the `requestAnimationFrame` callbacks queued so far, with the
    /// current `performance.now()`. Callbacks requested meanwhile wait for
    /// the next frame.
    pub fn run_frame(&self) {
        self.run_frame_at(nsh_core::time::now());
    }

    /// Runs the `requestAnimationFrame` callbacks queued so far, each with
    /// the `performance.now()` of `at`, when the display frame began (not
    /// when this runs). Callbacks requested meanwhile wait for the next
    /// frame.
    pub fn run_frame_at(&self, at: nsh_core::time::Instant) {
        self.guarded(Phase::Call, || {
            let callbacks = std::mem::take(&mut *self.shared.frames.borrow_mut());
            if callbacks.is_empty() {
                return;
            }
            *self.shared.running_frames.borrow_mut() = callbacks.into();
            let now = self.cx.with(|cx| {
                let now = (|| -> rquickjs::Result<f64> {
                    let performance: rquickjs::Object = cx.globals().get("performance")?;
                    performance.get::<_, Function>("now")?.call(())
                })()
                .unwrap_or(0.0);
                // performance.now() and `at` are on the same clock: step
                // back by how long ago the frame began.
                let late = nsh_core::time::now().saturating_duration_since(at);
                (now - late.as_secs_f64() * 1000.0).max(0.0)
            });
            // Popped one at a time, with the borrow released before the
            // call: a callback may cancel the ones after it. Each one, with
            // the microtasks it queues, ends before the next starts.
            loop {
                let Some((_, callback)) = self.shared.running_frames.borrow_mut().pop_front()
                else {
                    break;
                };
                self.cx.with(|cx| {
                    let result = callback.restore(&cx).and_then(|f| f.call::<_, ()>((now,)));
                    self.report(&cx, result);
                });
                self.run_jobs();
                if self.fatal().is_some() {
                    break;
                }
            }
        });
    }

    /// Moves the font assets (`asset:/…` URIs) imported since the last call
    /// into `out`. They must be registered before the next layout.
    pub fn take_fonts(&self, out: &mut Vec<String>) {
        out.append(&mut self.shared.fonts.borrow_mut());
    }

    /// Delivers an event of request `id` (what the network stack reported).
    pub fn fetch_event(&self, id: RequestId, event: FetchEvent) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let raw = cx.as_raw().as_ptr();
                let result =
                    crate::web::fetch_event(raw, id, event).map_err(|_| rquickjs::Error::Exception);
                self.report(&cx, result);
            });
            self.run_jobs();
        });
    }

    /// Fails request `id`, which the app's capabilities do not grant:
    /// `message` says why, `url` is the URL refused (the request's, or a
    /// redirect's). `fetch` rejects with a `TypeError` whose `code` is
    /// `ERR_ACCESS_DENIED`, `permission` `"network"` and `resource` `url`.
    pub fn fetch_refused(&self, id: RequestId, message: &str, url: &str) {
        self.guarded(Phase::Call, || {
            self.cx.with(|cx| {
                let raw = cx.as_raw().as_ptr();
                let result = crate::web::fetch_refused(raw, id, message, url)
                    .map_err(|_| rquickjs::Error::Exception);
                self.report(&cx, result);
            });
            self.run_jobs();
        });
    }

    /// The number of live JS objects (diagnostics: leak checks).
    pub fn object_count(&self) -> i64 {
        self.rt
            .borrow()
            .as_ref()
            .map_or(0, |rt| self.scheduler.ready(rt.memory_usage()).obj_count)
    }

    /// The JS heap's size in bytes and its live objects (diagnostics: a
    /// walk of the heap, so not for every frame).
    pub fn heap_usage(&self) -> (u64, u64) {
        self.rt.borrow().as_ref().map_or((0, 0), |rt| {
            let m = self.scheduler.ready(rt.memory_usage());
            (m.malloc_size.max(0) as u64, m.obj_count.max(0) as u64)
        })
    }

    /// Bytes the JS heap holds now, without walking it (cheap enough for
    /// every frame).
    pub fn heap_bytes(&self) -> u64 {
        self.heap_bytes.load(Ordering::Relaxed) as u64
    }

    /// The collections QuickJS ran by itself since the last call, and the
    /// longest call into JS that held one (the pause is inside it).
    pub fn take_auto_gcs(&self) -> (u32, Duration) {
        self.auto_gcs.take()
    }

    /// Runs the cycle collector. Call when idle so released nodes are
    /// reported promptly.
    pub fn collect_garbage(&self) {
        self.guarded(Phase::Call, || {
            self.scheduler
                .ready(self.rt.borrow().as_ref().expect("live VM").run_gc());
            // What the collection released: the graph gives back the slots
            // of nodes that are gone.
            self.cx.with(|cx| {
                // SAFETY: the state of this host's context; no other borrow
                // of the graph is live between calls into JS.
                unsafe { crate::reactive::graph(cx.as_raw().as_ptr()) }.compact();
            });
            self.run_jobs();
        });
    }
}

impl Host {
    fn report<T>(&self, cx: &Ctx<'_>, result: rquickjs::Result<T>) {
        if let Err(err) = result.catch(cx) {
            self.uncaught(&JsError::caught(err));
        }
    }

    fn uncaught(&self, err: &JsError) {
        let err = self.classify(err.clone());
        match &self.on_error {
            Some(handler) => handler(&err),
            None => log::error!(target: "js", "uncaught exception: {err}"),
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop_work();
    }
}

/// Marks `promise` handled: it is not reported as an unhandled rejection.
fn mark_handled(cx: &Ctx<'_>, promise: &rquickjs::Promise<'_>) {
    // SAFETY: a live promise of this context.
    unsafe { qjs::JS_PromiseMarkAsHandled(cx.as_raw().as_ptr(), promise.as_raw()) };
}

/// An input's `onCompositionChange` payload: `{ composing, text }`.
fn composition_change<'js>(
    cx: &Ctx<'js>,
    fields: &[(&'static str, PayloadValue)],
) -> rquickjs::Result<Value<'js>> {
    let obj = rquickjs::Object::new(cx.clone())?;
    for (key, value) in fields {
        if matches!(*key, "composing" | "text") {
            obj.set(*key, payload_value(cx, value)?)?;
        }
    }
    Ok(obj.into_value())
}

/// A video's `onLoad` payload: `{ duration, size: { width, height } }`.
fn video_load<'js>(
    cx: &Ctx<'js>,
    fields: &[(&'static str, PayloadValue)],
) -> rquickjs::Result<Value<'js>> {
    let obj = rquickjs::Object::new(cx.clone())?;
    let size = rquickjs::Object::new(cx.clone())?;
    for (key, value) in fields {
        match *key {
            "width" | "height" => size.set(*key, payload_value(cx, value)?)?,
            _ => obj.set(*key, payload_value(cx, value)?)?,
        }
    }
    obj.set("size", size)?;
    Ok(obj.into_value())
}

/// Lets the app read the files the user pasted or dropped, as its handler
/// gets them (`fs/promises` at their exact paths): not a drag that only
/// entered.
fn grant_user_files(raw: *mut qjs::JSContext, event: EventKind, payload: &EventPayload) {
    let uris = match (event, payload) {
        (EventKind::Paste, EventPayload::Paste(paste)) => &paste.uris,
        (
            EventKind::FileDrop,
            EventPayload::FileDrop(uris) | EventPayload::FileDropAt { uris, .. },
        ) => uris,
        (EventKind::FileDrop, EventPayload::FileContents(contents)) => &contents.uris,
        _ => return,
    };
    nsh_core::runtime::grant_user_files(&crate::dom::shared(raw).system_locals, uris);
}

/// A selectable view's `onSelectionChange` event: the payload's fields,
/// the ends' keys and offsets ([`nsh_core::selection::ITEM_FIELDS`]) as
/// `anchor` and `focus` objects (`{ key, offset }`).
fn text_selection<'js>(
    cx: &Ctx<'js>,
    fields: &[(&'static str, nsh_core::PayloadValue)],
) -> rquickjs::Result<Value<'js>> {
    let ends = nsh_core::selection::ITEM_FIELDS;
    let obj = rquickjs::Object::new(cx.clone())?;
    let mut has_dragging = false;
    for (key, value) in fields {
        if !ends.iter().any(|(k, o)| key == k || key == o) {
            if *key == "dragging" {
                has_dragging = true;
            }
            obj.set(*key, payload_value(cx, value)?)?;
        }
    }
    if !has_dragging {
        obj.set("dragging", false)?;
    }
    let field = |name: &str| fields.iter().find(|(k, _)| *k == name).map(|(_, v)| v);
    for ((key, offset), name) in ends.into_iter().zip(["anchor", "focus"]) {
        if let (Some(key), Some(offset)) = (field(key), field(offset)) {
            let end = rquickjs::Object::new(cx.clone())?;
            end.set("key", payload_value(cx, key)?)?;
            end.set("offset", payload_value(cx, offset)?)?;
            obj.set(name, end)?;
        }
    }
    Ok(obj.into_value())
}

/// The JS object handed to event handlers.
/// A drop destination's drag event (`onDragEnter` to `onDrop`):
/// `{ value }`, with where the pointer is in it for `onDragOver` and
/// `onDrop` (`x`, `y`, `width`, `height`). The value is a new JS value
/// equal to the one the app dragged; `undefined` for a Rust one.
fn drag_object<'js>(
    cx: &Ctx<'js>,
    kind: EventKind,
    drag: &nsh_core::DragEvent,
) -> rquickjs::Result<Value<'js>> {
    let obj = rquickjs::Object::new(cx.clone())?;
    match drag.value.json() {
        Some(json) => obj.set("value", json_value(cx, json)?)?,
        None => obj.set("value", Value::new_undefined(cx.clone()))?,
    }
    match kind {
        EventKind::DragOver | EventKind::Drop => {
            obj.set("x", drag.position.x.0)?;
            obj.set("y", drag.position.y.0)?;
            obj.set("width", drag.size.width.0)?;
            obj.set("height", drag.size.height.0)?;
        }
        _ => {}
    }
    Ok(obj.into_value())
}

fn payload_object<'js>(cx: &Ctx<'js>, payload: &EventPayload) -> rquickjs::Result<Value<'js>> {
    // Payloads that are not an object of their own fields return before
    // one is made, rather than allocating one to drop.
    let obj = match payload {
        EventPayload::None => return Ok(Value::new_undefined(cx.clone())),
        EventPayload::Value(value) => return payload_value(cx, value),
        EventPayload::Map(fields) => return map_object(cx, fields),
        // Handled natively (`crate::window`).
        EventPayload::Window(_) => return Ok(Value::new_undefined(cx.clone())),
        EventPayload::Json(value) => return json_value(cx, value),
        EventPayload::Binary(bytes) => {
            let arr = crate::web::js::uint8_array(cx.as_raw().as_ptr(), bytes)
                .map_err(|_| rquickjs::Error::Exception)?;
            // SAFETY: `arr` is an owned JSValue created in `cx`.
            return Ok(unsafe { Value::from_raw(cx.clone(), arr.take()) });
        }
        EventPayload::Drag(drag) => return drag_object(cx, EventKind::Drop, drag),
        _ => rquickjs::Object::new(cx.clone())?,
    };
    match payload {
        // Returned above.
        EventPayload::None
        | EventPayload::Value(_)
        | EventPayload::Map(_)
        | EventPayload::Window(_)
        | EventPayload::Json(_)
        | EventPayload::Binary(_)
        | EventPayload::Drag(_) => {}
        EventPayload::Press(nsh_core::PressEvent {
            position,
            page_position,
            modifiers,
            clicks,
        }) => {
            obj.set("position", point_object(cx, *position)?)?;
            obj.set("pagePosition", point_object(cx, *page_position)?)?;
            obj.set("modifiers", modifiers_object(cx, modifiers)?)?;
            obj.set("clickCount", *clicks)?;
        }
        EventPayload::Mouse(e) => {
            obj.set("position", point_object(cx, e.position)?)?;
            obj.set("pagePosition", point_object(cx, e.page_position)?)?;
            obj.set("modifiers", modifiers_object(cx, &e.modifiers)?)?;
            // `null` with no button down, as declared (an absent field
            // would read `undefined`).
            match e.pressed_button {
                Some(button) => obj.set("pressedButton", button.name())?,
                None => obj.set("pressedButton", Value::new_null(cx.clone()))?,
            }
            // The button that changed here (`onMouseUp`'s), or `null` on a
            // move.
            match e.button {
                Some(button) => obj.set("button", button.name())?,
                None => obj.set("button", Value::new_null(cx.clone()))?,
            }
            obj.set("pointerType", e.pointer_type.name())?;
            obj.set("pressure", e.pressure)?;
            obj.set("tiltX", e.tilt_x)?;
            obj.set("tiltY", e.tilt_y)?;
        }
        EventPayload::AuxClick(e) => {
            obj.set("position", point_object(cx, e.position)?)?;
            obj.set("pagePosition", point_object(cx, e.page_position)?)?;
            obj.set("modifiers", modifiers_object(cx, &e.modifiers)?)?;
            obj.set("button", e.button.name())?;
            if let Some(native_button) = e.button.native_button() {
                obj.set("nativeButton", native_button)?;
            }
        }
        EventPayload::Key(event) => {
            obj.set("key", event.key.as_str())?;
            obj.set("code", event.code.as_str())?;
            obj.set("modifiers", modifiers_object(cx, &event.modifiers)?)?;
            obj.set("repeat", event.repeat)?;
            obj.set("defaultPrevented", event.default_prevented)?;
            obj.set("timestamp", event.timestamp)?;
            obj.set("cancelled", event.cancelled)?;
            obj.set("isComposing", event.is_composing)?;
        }
        EventPayload::Wheel(e) => {
            obj.set("position", point_object(cx, e.position)?)?;
            obj.set("pagePosition", point_object(cx, e.page_position)?)?;
            let (x, y) = e.delta.xy();
            let delta = rquickjs::Object::new(cx.clone())?;
            delta.set("x", x)?;
            delta.set("y", y)?;
            obj.set("delta", delta)?;
            obj.set("deltaMode", e.delta.mode_name())?;
            obj.set("modifiers", modifiers_object(cx, &e.modifiers)?)?;
        }
        EventPayload::Pinch(e) => {
            obj.set("position", point_object(cx, e.position)?)?;
            obj.set("pagePosition", point_object(cx, e.page_position)?)?;
            obj.set("delta", e.delta.0)?;
            obj.set("phase", e.phase.name())?;
            obj.set("modifiers", modifiers_object(cx, &e.modifiers)?)?;
        }
        EventPayload::ContextMenu(e) => {
            obj.set("position", point_object(cx, e.position)?)?;
            obj.set("pagePosition", point_object(cx, e.page_position)?)?;
            obj.set("modifiers", modifiers_object(cx, &e.modifiers)?)?;
            // `null` when no pointer asked, as declared.
            match e.pointer_type {
                Some(pointer) => obj.set("pointerType", pointer.name())?,
                None => obj.set("pointerType", Value::new_null(cx.clone()))?,
            }
        }
        EventPayload::FileDrop(uris) | EventPayload::FileDropAt { uris, .. } => {
            let list = rquickjs::Array::new(cx.clone())?;
            let types = rquickjs::Array::new(cx.clone())?;
            for (index, uri) in uris.iter().enumerate() {
                list.set(index, uri.as_str())?;
                types.set(index, nsh_core::platform::file_mime_type(uri))?;
            }
            obj.set("uris", list)?;
            obj.set("mimeTypes", types)?;
            // Contents come only where there are no paths (the Web, macOS file promises).
            obj.set("files", rquickjs::Array::new(cx.clone())?)?;
            obj.set("links", rquickjs::Array::new(cx.clone())?)?;
            if let EventPayload::FileDropAt { page_position, .. } = payload {
                obj.set("pagePosition", point_object(cx, *page_position)?)?;
            }
        }
        // `PickedFile`s: each read one's `File` shares the dropped bytes.
        EventPayload::FileContents(drop) => {
            let uris = rquickjs::Array::new(cx.clone())?;
            let types = rquickjs::Array::new(cx.clone())?;
            for (index, uri) in drop.uris.iter().enumerate() {
                uris.set(index, uri.as_str())?;
                types.set(index, nsh_core::platform::file_mime_type(uri))?;
            }
            for (index, mime) in drop.mime_types.iter().enumerate() {
                types.set(drop.uris.len() + index, mime.as_str())?;
            }
            obj.set("uris", uris)?;
            obj.set("mimeTypes", types)?;
            let links = rquickjs::Array::new(cx.clone())?;
            for (index, link) in drop.links.iter().enumerate() {
                links.set(index, link.as_str())?;
            }
            obj.set("links", links)?;
            let files = rquickjs::Array::new(cx.clone())?;
            for (index, file) in drop.files.iter().enumerate() {
                let entry = rquickjs::Object::new(cx.clone())?;
                if file.status == nsh_core::picker::PickedStatus::TooLarge {
                    entry.set("file", Value::new_null(cx.clone()))?;
                    entry.set("status", "tooLarge")?;
                } else {
                    let blob = crate::web::blob::Blob::shared(file.data.clone(), file.mime.clone());
                    let modified = file
                        .last_modified
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or_else(crate::web::blob::now_ms, |d| d.as_millis() as f64);
                    let made = crate::web::blob::new_file(
                        cx.as_raw().as_ptr(),
                        blob,
                        file.name.clone(),
                        modified,
                    )
                    .map_err(|_| rquickjs::Error::Exception)?;
                    // SAFETY: an owned value of this context, handed over.
                    let value = unsafe { Value::from_raw(cx.clone(), made.take()) };
                    entry.set("file", value)?;
                    entry.set("status", "read")?;
                }
                entry.set("name", file.name.as_str())?;
                entry.set("type", file.mime.as_str())?;
                entry.set("size", file.len as f64)?;
                files.set(index, entry)?;
            }
            obj.set("files", files)?;
            if let Some(at) = drop.page_position {
                obj.set("pagePosition", point_object(cx, at)?)?;
            }
        }
        EventPayload::TextDrop(drop) => {
            obj.set("text", drop.text.as_str())?;
            obj.set("html", drop.html.as_str())?;
            obj.set("pagePosition", point_object(cx, drop.page_position)?)?;
        }
        // The bytes cross natively: each file is a `File` over them.
        EventPayload::Paste(paste) => {
            obj.set("text", paste.text.as_str())?;
            obj.set("html", paste.html.as_str())?;
            let files = rquickjs::Array::new(cx.clone())?;
            for (index, file) in paste.files.iter().enumerate() {
                let blob = crate::web::blob::Blob::shared(file.data.clone(), file.mime.clone());
                let made = crate::web::blob::new_file(
                    cx.as_raw().as_ptr(),
                    blob,
                    file.name.clone(),
                    crate::web::blob::now_ms(),
                )
                .map_err(|_| rquickjs::Error::Exception)?;
                // SAFETY: an owned value of this context, handed over.
                let value = unsafe { Value::from_raw(cx.clone(), made.take()) };
                files.set(index, value)?;
            }
            obj.set("files", files)?;
            let too_large = rquickjs::Array::new(cx.clone())?;
            for (index, file) in paste.too_large.iter().enumerate() {
                let unread = rquickjs::Object::new(cx.clone())?;
                unread.set("name", file.name.as_str())?;
                unread.set("type", file.mime.as_str())?;
                unread.set("size", file.len as f64)?;
                too_large.set(index, unread)?;
            }
            obj.set("tooLarge", too_large)?;
            let uris = rquickjs::Array::new(cx.clone())?;
            for (index, uri) in paste.uris.iter().enumerate() {
                uris.set(index, uri.as_str())?;
            }
            obj.set("uris", uris)?;
        }
        // The core answers picks; JS never gets their files this way.
        EventPayload::Picked { id, .. } => obj.set("id", *id)?,
        // The core answers these too.
        EventPayload::FileRequest { id, .. } => obj.set("id", *id)?,
        // And offscreen canvas renders.
        EventPayload::CanvasImage { id, .. } => obj.set("id", *id)?,
        // And sounds' and players' events (their objects' listeners).
        EventPayload::Audio { id, .. } => obj.set("id", *id)?,
        EventPayload::Native { name, data } => {
            obj.set("name", &**name)?;
            obj.set("data", json_value(cx, data)?)?;
        }
        EventPayload::TextLayout(lines) => {
            let list = rquickjs::Array::new(cx.clone())?;
            for (i, l) in lines.iter().enumerate() {
                let line = rquickjs::Object::new(cx.clone())?;
                line.set("text", l.text.as_str())?;
                let bounds = nsh_core::geometry::Bounds {
                    origin: nsh_core::geometry::point(l.x, l.y),
                    size: nsh_core::geometry::Size::new(l.width, l.height),
                };
                line.set("bounds", bounds_object(cx, bounds)?)?;
                line.set("ascender", l.ascender.0)?;
                line.set("descender", l.descender.0)?;
                line.set("capHeight", l.cap_height.0)?;
                line.set("xHeight", l.x_height.0)?;
                list.set(i, line)?;
            }
            obj.set("lines", list)?;
        }
        EventPayload::Layout(frame) => obj.set("bounds", bounds_object(cx, *frame)?)?,
        EventPayload::Pan {
            origin,
            translation,
            velocity_x,
            velocity_y,
            value_x,
            value_y,
        }
        | EventPayload::PanCancelled {
            origin,
            translation,
            velocity_x,
            velocity_y,
            value_x,
            value_y,
        } => {
            obj.set(
                "cancelled",
                matches!(payload, EventPayload::PanCancelled { .. }),
            )?;
            obj.set("origin", point_object(cx, *origin)?)?;
            obj.set("translation", point_object(cx, *translation)?)?;
            let velocity = rquickjs::Object::new(cx.clone())?;
            velocity.set("x", *velocity_x)?;
            velocity.set("y", *velocity_y)?;
            obj.set("velocity", velocity)?;
            // The bound values, those of the axes `pan` binds.
            if value_x.is_some() || value_y.is_some() {
                let value = rquickjs::Object::new(cx.clone())?;
                if let Some(v) = value_x {
                    value.set("x", v.0)?;
                }
                if let Some(v) = value_y {
                    value.set("y", v.0)?;
                }
                obj.set("value", value)?;
            }
        }
        EventPayload::Scroll(offset) => obj.set("offset", point_object(cx, *offset)?)?,
        // The numbers JS always got (pixels are whole).
        EventPayload::Image(size) => {
            let pixels = rquickjs::Object::new(cx.clone())?;
            pixels.set("width", size.width.0 as f32)?;
            pixels.set("height", size.height.0 as f32)?;
            obj.set("size", pixels)?;
        }
        EventPayload::Error { message } => obj.set("message", message.as_str())?,
        EventPayload::Text { text, .. } => obj.set("text", text.as_str())?,
        EventPayload::Touch(touch) => {
            obj.set(
                "phase",
                match touch.phase {
                    TouchPhase::Start => "start",
                    TouchPhase::Move => "move",
                    TouchPhase::End => "end",
                    TouchPhase::Cancel => "cancel",
                },
            )?;
            obj.set("timestamp", touch.timestamp)?;
            let points = rquickjs::Array::new(cx.clone())?;
            for (i, p) in touch.points.iter().enumerate() {
                let o = rquickjs::Object::new(cx.clone())?;
                o.set("identifier", p.id)?;
                o.set("target", p.target)?;
                let path = rquickjs::Array::new(cx.clone())?;
                for (j, id) in p.path.iter().enumerate() {
                    path.set(j, *id)?;
                }
                o.set("path", path)?;
                o.set("pageX", p.page.x.0)?;
                o.set("pageY", p.page.y.0)?;
                o.set("locationX", p.location.x.0)?;
                o.set("locationY", p.location.y.0)?;
                o.set("changed", p.changed)?;
                o.set("pointerType", p.pointer_type.name())?;
                o.set("pressure", p.pressure)?;
                o.set("tiltX", p.tilt_x)?;
                o.set("tiltY", p.tilt_y)?;
                o.set("eraser", p.eraser)?;
                o.set("barrel", p.barrel)?;
                let coalesced = rquickjs::Array::new(cx.clone())?;
                for (j, c) in p.coalesced.iter().enumerate() {
                    let s = rquickjs::Object::new(cx.clone())?;
                    s.set("pageX", c.page.x.0)?;
                    s.set("pageY", c.page.y.0)?;
                    s.set("locationX", c.location.x.0)?;
                    s.set("locationY", c.location.y.0)?;
                    s.set("pressure", c.pressure)?;
                    s.set("tiltX", c.tilt_x)?;
                    s.set("tiltY", c.tilt_y)?;
                    s.set("timestamp", c.timestamp)?;
                    coalesced.set(j, s)?;
                }
                o.set("coalesced", coalesced)?;
                o.set("timestamp", touch.timestamp)?;
                points.set(i, o)?;
            }
            obj.set("points", points)?;
        }
    }
    Ok(obj.into_value())
}

/// A map payload's fields as one object, in their order.
fn map_object<'js>(
    cx: &Ctx<'js>,
    fields: &[(&'static str, PayloadValue)],
) -> rquickjs::Result<Value<'js>> {
    let obj = rquickjs::Object::new(cx.clone())?;
    for (key, value) in fields {
        obj.set(*key, payload_value(cx, value)?)?;
    }
    Ok(obj.into_value())
}

/// JSON as a JS value (owned), for natives.
pub(crate) fn json_to_js(raw: *mut qjs::JSContext, json: &nsh_core::JsonValue) -> qjs::JSValue {
    // SAFETY: a context reference; the value's ownership moves out.
    let cx = unsafe { Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
    match json_value(&cx, json) {
        // A value of our own; the wrapper (and its context reference) go.
        Ok(v) => unsafe { qjs::JS_DupValue(raw, v.as_raw()) },
        Err(_) => qjs::JS_UNDEFINED,
    }
}

/// JSON (a native component's event data) as a JS value.
fn json_value<'js>(cx: &Ctx<'js>, value: &nsh_core::JsonValue) -> rquickjs::Result<Value<'js>> {
    use nsh_core::JsonValue as J;
    Ok(match value {
        J::Null => Value::new_null(cx.clone()),
        J::Bool(b) => Value::new_bool(cx.clone(), *b),
        J::Number(n) => Value::new_float(cx.clone(), n.as_f64().unwrap_or(0.0)),
        J::String(s) => rquickjs::String::from_str(cx.clone(), s)?.into_value(),
        J::Array(items) => {
            let array = rquickjs::Array::new(cx.clone())?;
            for (i, item) in items.iter().enumerate() {
                array.set(i, json_value(cx, item)?)?;
            }
            array.into_value()
        }
        J::Object(fields) => {
            let object = rquickjs::Object::new(cx.clone())?;
            for (key, item) in fields {
                let item = json_value(cx, item)?;
                if key == "__proto__" {
                    // A property as `JSON.parse` makes it: assigned, it
                    // would be the object's prototype.
                    let own = rquickjs::object::Property::from(item);
                    object.prop(key.as_str(), own.writable().enumerable().configurable())?;
                } else {
                    object.set(key.as_str(), item)?;
                }
            }
            object.into_value()
        }
    })
}

/// A `Point` (`{ x, y }`).
fn point_object<'js>(
    cx: &Ctx<'js>,
    p: nsh_core::geometry::Point<nsh_core::geometry::Points>,
) -> rquickjs::Result<rquickjs::Object<'js>> {
    let obj = rquickjs::Object::new(cx.clone())?;
    obj.set("x", p.x.0)?;
    obj.set("y", p.y.0)?;
    Ok(obj)
}

/// A `Size` (`{ width, height }`).
fn size_object<'js>(
    cx: &Ctx<'js>,
    s: nsh_core::geometry::Size<nsh_core::geometry::Points>,
) -> rquickjs::Result<rquickjs::Object<'js>> {
    let obj = rquickjs::Object::new(cx.clone())?;
    obj.set("width", s.width.0)?;
    obj.set("height", s.height.0)?;
    Ok(obj)
}

/// A `Bounds` (`{ origin, size }`).
fn bounds_object<'js>(
    cx: &Ctx<'js>,
    b: nsh_core::geometry::Bounds<nsh_core::geometry::Points>,
) -> rquickjs::Result<rquickjs::Object<'js>> {
    let obj = rquickjs::Object::new(cx.clone())?;
    obj.set("origin", point_object(cx, b.origin)?)?;
    obj.set("size", size_object(cx, b.size)?)?;
    Ok(obj)
}

/// The fields of a JS `Modifiers` object (GPUI's names) with their values
/// in `m`: the one mapping for every event that carries modifiers, the
/// rquickjs builder here and the raw one of touch events.
pub(crate) fn modifier_fields(m: &nsh_core::keymap::Modifiers) -> [(&'static CStr, bool); 5] {
    [
        (c"control", m.ctrl),
        (c"alt", m.alt),
        (c"shift", m.shift),
        (c"platform", m.cmd),
        (c"altGraph", m.alt_graph),
    ]
}

/// `Modifiers` (`{ control, alt, shift, platform, altGraph }`, GPUI's names).
fn modifiers_object<'js>(
    cx: &Ctx<'js>,
    m: &nsh_core::keymap::Modifiers,
) -> rquickjs::Result<rquickjs::Object<'js>> {
    let obj = rquickjs::Object::new(cx.clone())?;
    for (key, value) in modifier_fields(m) {
        // The keys are ASCII literals: borrowed, never replaced.
        obj.set(&*key.to_string_lossy(), value)?;
    }
    Ok(obj)
}

fn payload_value<'js>(cx: &Ctx<'js>, value: &PayloadValue) -> rquickjs::Result<Value<'js>> {
    Ok(match value {
        PayloadValue::Number(n) => Value::new_float(cx.clone(), *n),
        PayloadValue::Bool(b) => Value::new_bool(cx.clone(), *b),
        PayloadValue::Str(s) => rquickjs::String::from_str(cx.clone(), s)?.into_value(),
        PayloadValue::Null => Value::new_null(cx.clone()),
        PayloadValue::Point(p) => point_object(cx, *p)?.into_value(),
        PayloadValue::Size(s) => size_object(cx, *s)?.into_value(),
        PayloadValue::Bounds(b) => bounds_object(cx, *b)?.into_value(),
    })
}

fn describe(value: Value<'_>) -> String {
    match value.as_exception() {
        Some(e) => e.to_string(),
        None => format!("{value:?}"),
    }
}

/// The declarations of the globals besides the web classes and functions
/// (`web/`): the host's (console, timers, frames, below) and QuickJS-NG's
/// that apps use. A test checks that each exists, and that every global
/// the host adds is declared.
pub(crate) const GLOBALS: &str = r#"declare var console: {
  log(...data: unknown[]): void;
  info(...data: unknown[]): void;
  debug(...data: unknown[]): void;
  warn(...data: unknown[]): void;
  error(...data: unknown[]): void;
};

declare var performance: {
  /** Milliseconds since the JS context started, with sub-millisecond precision. */
  now(): number;
};

interface ImportMeta {
  /** Asset directory supplied by the embedding host for a runtime module. */
  readonly assetBase?: string;
  /** The module's own URL: `file:` in the app's directory on desktop hosts,
   * the page's on the web, `asset:/` in packaged mobile apps, so
   * `new URL("./data.json", import.meta.url)` names a file beside it. */
  readonly url: string;
}

declare function setTimeout(handler: (...args: any[]) => void, timeout?: number, ...args: any[]): number;
declare function setInterval(handler: (...args: any[]) => void, timeout?: number, ...args: any[]): number;
declare function clearTimeout(id: number | undefined): void;
declare function clearInterval(id: number | undefined): void;
declare function queueMicrotask(callback: () => void): void;
/** Runs `callback` at the next display frame with its time in milliseconds. */
declare function requestAnimationFrame(callback: (time: number) => void): number;
declare function cancelAnimationFrame(id: number | undefined): void;
declare function atob(data: string): string;
declare function btoa(data: string): string;

/** `<If when={…} else={…}>…</If>`: renders its children while `when` is
 * truthy, else `else`. A function child gets an accessor of `when`'s value,
 * which is set while it shows: `<If when={user()}>{(u) => <Text>{u().name}</Text>}</If>`.
 * A global (no import), like `Each`. */
declare function If<T>(props: {
  when: T;
  else?: import("./types").JSX.Element;
  children?: import("./types").JSX.Element | ((value: () => NonNullable<T>) => import("./types").JSX.Element);
}): import("./types").JSX.Element;
declare function If(props: {
  when: unknown;
  else?: import("./types").JSX.Element;
  children?: import("./types").JSX.Element;
}): import("./types").JSX.Element;
/** `<Each of={items} key={…}>{(item, index) => …}</Each>`: renders
 * `children(item, index)` for each item of `of` (`item()` and `index()`
 * follow the row); rows are kept by `key` (default: the item; objects by
 * identity, other values by value). `key="index"` keeps rows by position:
 * a changed item updates its row's `item()` instead of making a new row
 * (a list of strings streamed in, edited in place). A global. */
declare function Each<T>(props: {
  of: readonly T[] | null | undefined;
  key?: "index" | ((item: T, index: number) => unknown);
  children: (item: () => T, index: () => number) => import("./types").JSX.Element;
}): import("./types").JSX.Element;

declare class DOMException extends Error {
  constructor(message?: string, name?: string);
  readonly name: string;
  readonly message: string;
  readonly code: number;
}
"#;

/// Converts a JS timer delay in milliseconds into a `Duration`; returns
/// `None` when a finite positive value overflows `Duration` so callers can
/// skip scheduling an unreachable deadline without panicking.
fn timer_delay(ms: f64) -> Option<Duration> {
    if !ms.is_finite() || ms <= 0.0 {
        return Some(Duration::ZERO);
    }
    Duration::try_from_secs_f64(ms / 1000.0).ok()
}

/// `setTimeout` / `setInterval`: queues `callback`, which is later called
/// with the extra arguments (`args`) the app gave.
fn add_timer<'js>(
    shared: &Shared,
    callback: Function<'js>,
    delay: Option<f64>,
    args: Vec<Value<'js>>,
    repeat: bool,
) -> u32 {
    let Some(delay) = timer_delay(delay.unwrap_or(0.0)) else {
        return shared.timers.borrow_mut().next_id();
    };
    let ctx = callback.ctx().clone();
    let callback = crate::timers::Callback {
        args: args
            .into_iter()
            .map(|a| Persistent::save(&ctx, a))
            .collect(),
        function: Persistent::save(&ctx, callback),
    };
    shared.timers.borrow_mut().add(callback, delay, repeat)
}

fn install<'js>(cx: &Ctx<'js>, shared: &Rc<Shared>, sandboxed: bool) -> rquickjs::Result<()> {
    let globals = cx.globals();
    console::install(cx)?;
    web::install(cx.as_raw().as_ptr())?;
    if !sandboxed {
        crate::chunks::install(cx.as_raw().as_ptr()).map_err(|_| rquickjs::Error::Exception)?;
    }
    crate::dom::install_globals(cx.as_raw().as_ptr())?;

    for (name, repeat) in [("setTimeout", false), ("setInterval", true)] {
        let s = shared.clone();
        globals.set(
            name,
            Function::new(
                cx.clone(),
                move |callback: Function<'js>,
                      delay: Opt<rquickjs::Coerced<f64>>,
                      args: Rest<Value<'js>>|
                      -> u32 {
                    add_timer(&s, callback, delay.0.map(|d| d.0), args.0, repeat)
                },
            )?,
        )?;
    }
    let s = shared.clone();
    globals.set(
        "requestAnimationFrame",
        Function::new(cx.clone(), move |callback: Function<'_>| -> u32 {
            let id = s.next_frame_id.get().wrapping_add(1).max(1);
            s.next_frame_id.set(id);
            let callback = Persistent::save(&callback.ctx().clone(), callback);
            s.frames.borrow_mut().push((id, callback));
            id
        })?,
    )?;
    let s = shared.clone();
    globals.set(
        "cancelAnimationFrame",
        Function::new(cx.clone(), move |id: Opt<Value<'_>>| {
            if let Some(id) = handle_id(id) {
                s.frames.borrow_mut().retain(|(i, _)| *i != id);
                s.running_frames.borrow_mut().retain(|(i, _)| *i != id);
            }
        })?,
    )?;
    for name in ["clearTimeout", "clearInterval"] {
        let s = shared.clone();
        globals.set(
            name,
            Function::new(cx.clone(), move |id: Opt<Value<'_>>| {
                if let Some(id) = handle_id(id) {
                    s.timers.borrow_mut().cancel(id);
                }
            })?,
        )?;
    }
    Ok(())
}

/// The id `clearTimeout`, `clearInterval` and `cancelAnimationFrame` were
/// given, read as the web reads it (a number, truncated; a numeric string);
/// anything else (`undefined`, `null`, objects) names no timer and is ignored,
/// never thrown at: libraries call these with ids they never got.
fn handle_id(id: Opt<Value<'_>>) -> Option<u32> {
    let id = id.0?;
    let n = match id.as_number() {
        Some(n) => n,
        None => id
            .as_string()?
            .to_string()
            .ok()?
            .trim()
            .parse::<f64>()
            .ok()?,
    };
    let n = n.trunc();
    (n.is_finite() && n >= 1.0 && n <= f64::from(u32::MAX)).then_some(n as u32)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use nsh_core::{
        EventKind, Op,
        geometry::{point, px},
    };

    use super::*;

    /// Cyclic garbage made in one call into JS crosses QuickJS's own
    /// threshold, and the host counts that collection.
    #[test]
    fn records_collections_quickjs_runs_by_itself() {
        let host = Host::new().unwrap();
        assert_eq!(host.take_auto_gcs().0, 0);
        host.eval_script(
            "cycles.js",
            "for (let i = 0; i < 50000; i++) { const a = {}; const b = { a }; a.b = b; }",
        )
        .unwrap();
        let (count, longest) = host.take_auto_gcs();
        assert!(count > 0, "no collection recorded");
        assert!(longest > Duration::ZERO);
        // Taken: the next call starts from zero.
        assert_eq!(host.take_auto_gcs().0, 0);
    }

    /// A collection that leaves the heap at the size the last one did
    /// resets the threshold to the value it had; it is counted all the same
    /// (an animation making the same cyclic garbage every frame).
    #[test]
    fn records_collections_that_leave_the_same_heap() {
        let host = Host::new().unwrap();
        host.eval_script(
            "frame.js",
            "globalThis.keep = Array.from({ length: 100000 }, (_, i) => ({ i }));
             globalThis.frame = () => { for (let i = 0; i < 5000; i++) { const a = {}; const b = { a }; a.b = b; } };",
        )
        .unwrap();
        // A call that shrinks the heap collected (the garbage it made is
        // cyclic: only the collector frees it).
        host.take_auto_gcs();
        let mut collected = 0;
        for _ in 0..200 {
            let before = host.heap_bytes();
            host.eval_script("call.js", "frame()").unwrap();
            let counted = host.take_auto_gcs().0;
            if host.heap_bytes() < before {
                collected += 1;
                assert_eq!(counted, 1, "collection {collected} not counted");
            }
        }
        assert!(collected > 2, "only {collected} collections");
    }

    /// A bundle names the release it is built for; one that names none, or
    /// one the runtime cannot read, is the first compatible release's.
    #[test]
    fn the_bundle_names_the_release_it_is_built_for() {
        use crate::Release;
        assert_eq!(Release::parse("0.10.2"), Some(Release(0, 10, 2)));
        assert_eq!(Release::parse("1.0.0-beta.1"), Some(Release(1, 0, 0)));
        for text in ["", "1.0", "1.0.0.0", "x.1.2"] {
            assert_eq!(Release::parse(text), None, "{text}");
        }
        assert!(Release(0, 10, 0) > Release::FIRST_COMPATIBLE);

        let host = Host::new().unwrap();
        assert_eq!(host.target(), Release::FIRST_COMPATIBLE);
        host.eval_source(r#"import { target } from "nsh:rt"; target("not a release");"#)
            .unwrap();
        assert_eq!(host.target(), Release::FIRST_COMPATIBLE);
        host.eval_source(r#"import { target } from "nsh:rt"; target("0.11.3");"#)
            .unwrap();
        assert_eq!(host.target(), Release(0, 11, 3));
        // Per VM: another host keeps its own.
        assert_eq!(Host::new().unwrap().target(), Release::FIRST_COMPATIBLE);
    }

    /// An interval keeps its rate when the engine wakes late: the next run
    /// is due an interval after this one was due, not after it ran; one
    /// run later than a whole interval starts again from then, without a
    /// burst of catch-up runs.
    #[test]
    fn an_interval_keeps_its_rate_when_runs_wake_late() {
        let host = Host::new().unwrap();
        host.eval_source("globalThis.runs = 0; setInterval(() => globalThis.runs++, 33);")
            .unwrap();
        let ms = Duration::from_millis;
        let first = host.next_timer().unwrap();
        host.run_timers(first + ms(5));
        assert_eq!(host.next_timer(), Some(first + ms(33)));
        host.run_timers(first + ms(33) + ms(40));
        assert_eq!(host.next_timer(), Some(first + ms(33) + ms(40) + ms(33)));
        let runs: i32 = host.cx.with(|cx| cx.globals().get("runs").unwrap());
        assert_eq!(runs, 2);
    }

    /// Nodes inserted before what follows them link in O(1) without scanning
    /// siblings, and arrive in exact order between `before` and `after`.
    #[test]
    fn rows_inserted_before_a_last_child_link_in_order() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"import { append, element, insert, text } from "nsh:rt";
            const view = element("view");
            append(view, text("before"));
            const after = text("after");
            append(view, after);
            insert(view, Array.from({ length: 400 }, (_, i) => text(String(i))), after);"#,
        )
        .unwrap();
        assert!(host.has_pending_ops());
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        assert!(!host.has_pending_ops());
        let mut children = Vec::new();
        let mut texts = std::collections::HashMap::new();
        for op in ops {
            match op {
                nsh_core::Op::CreateText { id, text } => {
                    texts.insert(id, text);
                }
                nsh_core::Op::Insert {
                    parent: 2,
                    child,
                    before,
                } => {
                    let pos = before
                        .and_then(|b| children.iter().position(|&c| c == b))
                        .unwrap_or(children.len());
                    children.insert(pos, child);
                }
                _ => {}
            }
        }
        assert_eq!(children.len(), 402);
        assert_eq!(texts[&children[0]], "before");
        assert_eq!(texts[&children[1]], "0");
        assert_eq!(texts[&children[400]], "399");
        assert_eq!(texts[&children[401]], "after");
    }

    #[test]
    fn strings_outside_a_text_are_reported_once_per_element() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"import { append, element, insert, prop, text } from "nsh:rt";
            const view = element("view");
            insert(view, () => "a");
            insert(view, () => "b");
            const label = element("text");
            insert(label, () => "shown");
            // A Rust component places what is put in it.
            const card = element("view");
            prop(card, "component", "Card");
            insert(card, () => "placed");
            const scroll = element("scroll");
            append(scroll, text("c"));"#,
        )
        .unwrap();
        let tags = host
            .cx
            .with(|cx| crate::dom::unshown_text_tags(cx.as_raw().as_ptr()));
        let bit = |t: nsh_core::Tag| 1u64 << t as u32;
        assert_eq!(tags, bit(nsh_core::Tag::View) | bit(nsh_core::Tag::Scroll));
    }

    #[test]
    fn resources_follow_their_source_and_count_the_latest_load_only() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
import {{ effect, resource, signal }} from "nsh";
const id = signal(1);
const loads = [];
globalThis.report = report;
globalThis.id = id;
globalThis.loads = loads;
globalThis.user = resource(id, (n, info) => new Promise((resolve, reject) => {{
  loads.push({{ n, resolve, reject, info }});
  info.signal.addEventListener("abort", () => report(`aborted ${{n}}`));
}}));
effect(() => report(`${{user.state()}}|${{user() ?? ""}}|${{user.error() ?? ""}}|${{user.loading()}}`));"#
        ))
        .unwrap();
        assert_eq!(reported(&host), ["pending|||true"]);
        let step = |code: &str| {
            host.eval_source(code).unwrap();
            reported(&host)
        };
        // A new source aborts the running load; the old one ending later
        // changes nothing.
        assert_eq!(step("id.set(2);"), ["aborted 1"]);
        assert_eq!(step(r#"loads[0].resolve("one");"#), Vec::<String>::new());
        assert_eq!(step(r#"loads[1].resolve("two");"#), ["ready|two||false"]);
        // A refetch keeps the value and says so to the fetcher.
        assert_eq!(
            step("user.refetch(); report(`refetching ${loads[2].info.refetching}`);"),
            ["refreshing|two||true", "refetching true"]
        );
        // A failure keeps the value too.
        assert_eq!(
            step(r#"loads[2].reject(new Error("boom"));"#),
            ["errored|two|Error: boom|false"]
        );
        // A value set here clears the error; no source loads nothing.
        assert_eq!(step(r#"user.mutate("local");"#), ["ready|local||false"]);
        assert!(step("id.set(null);").is_empty());
        // Three loads in all: none for the unset source.
        host.eval_source("if (loads.length !== 3) throw new Error(`${loads.length} loads`);")
            .unwrap();
    }

    #[test]
    fn resource_function_source_skips_reload_when_value_is_unchanged() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
import {{ resource, signal }} from "nsh";
const route = signal("settings");
const loads = [];
globalThis.route = route;
globalThis.loads = loads;
globalThis.r = resource(
  () => route().startsWith("settings"),
  (active, info) => new Promise((resolve) => {{
    loads.push({{ active, resolve, info }});
    report(`load ${{loads.length}}:${{active}}:${{info.refetching}}`);
    info.signal.addEventListener("abort", () => report(`abort ${{loads.length}}`));
  }}),
);
const throwing = (() => {{
  try {{
    resource(() => {{ throw new Error("bad source"); }}, () => 1);
    return "no-throw";
  }} catch (e) {{
    return String(e);
  }}
}})();
report(throwing);"#
        ))
        .unwrap();
        assert_eq!(reported(&host), ["load 1:true:false", "Error: bad source"]);
        let step = |code: &str| {
            host.eval_source(code).unwrap();
            reported(&host)
        };
        // Route changes while derived boolean stays `true`: neither aborts nor reloads.
        assert!(step(r#"route.set("settings/badges");"#).is_empty());
        // Explicit refetch still reloads and aborts the previous in-flight load.
        assert_eq!(step("r.refetch();"), ["abort 1", "load 2:true:true"]);
        // Changing to `false` aborts without starting a load; back to `true` loads again.
        assert_eq!(step(r#"route.set("home");"#), ["abort 2"]);
        assert_eq!(
            step(r#"route.set("settings/account");"#),
            ["load 3:true:false"]
        );
    }

    #[test]
    fn resources_without_a_source_with_values_and_throws() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
import {{ effect, resource }} from "nsh";
const now = resource(() => 42);
const kept = resource(() => new Promise(() => {{}}), {{ initialValue: "first" }});
const thrown = resource(() => {{ throw new Error("no"); }});
effect(() => report(`${{now.state()}} ${{now()}} | ${{kept.state()}} ${{kept()}} | ${{thrown.state()}} ${{thrown.error()}}`));
// The methods are bound: they work taken off their resource.
const {{ loading, state }} = kept;
report(`${{loading()}} ${{state()}}`);"#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "ready 42 | refreshing first | errored Error: no",
                "true refreshing"
            ]
        );
    }

    #[test]
    fn linked_signals_follow_their_source_until_set() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
import {{ effect, linkedSignal, signal }} from "nsh";
const options = signal(["a", "b"]);
globalThis.options = options;
const selected = linkedSignal(() => options()[0]);
globalThis.selected = selected;
globalThis.report = report;
effect(() => report(selected()));"#
        ))
        .unwrap();
        assert_eq!(reported(&host), ["a"]);
        let step = |code: &str| {
            host.eval_source(code).unwrap();
            reported(&host)
        };
        // Set here: visible on return, and holds.
        assert_eq!(
            step(r#"selected.set("b"); report(`read ${selected()}`);"#),
            ["b", "read b"]
        );
        assert_eq!(step(r#"selected.update((v) => v + "!");"#), ["b!"]);
        // The source changes: the derived value again, even when equal to before.
        assert_eq!(step(r#"options.set(["a", "c"]);"#), ["a"]);
        assert_eq!(step(r#"selected.set("c"); options.set(["c"]);"#), ["c"]);
        assert!(step(r#"selected.set("c");"#).is_empty());
    }

    #[test]
    fn async_computeds_are_resources_tracking_their_reads() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
import {{ computed, effect, signal }} from "nsh";
const id = signal(1);
const loads = [];
globalThis.id = id;
globalThis.loads = loads;
globalThis.user = computed(async (info) => {{
  const n = id();
  report(`load ${{n}} ${{info.refetching}}`);
  info.signal.addEventListener("abort", () => report(`aborted ${{n}}`));
  return await new Promise((resolve) => loads.push(resolve));
}});
// Chained: what it reads after an await is not tracked; a resource read before is.
globalThis.greeting = computed(async () => `hi ${{user() ?? "-"}}`);
effect(() => report(`${{user.state()}}|${{user() ?? ""}}|${{greeting()}}`));"#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            ["load 1 false", "pending||undefined", "pending||hi -"]
        );
        let step = |code: &str| {
            host.eval_source(code).unwrap();
            reported(&host)
        };
        // A new read value supersedes the running load; the old one ending changes nothing.
        assert_eq!(step("id.set(2);"), ["aborted 1", "load 2 false"]);
        assert!(step(r#"loads[0]("one");"#).is_empty());
        assert_eq!(
            step(r#"loads[1]("two");"#),
            ["ready|two|hi -", "ready|two|hi two"]
        );
        // Loading again keeps the value.
        assert_eq!(
            step("user.refetch();"),
            ["load 2 true", "refreshing|two|hi two"]
        );
    }

    #[test]
    fn a_resource_going_with_its_owner_aborts_its_load() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
import {{ cond, component, element, insert }} from "nsh:rt";
import {{ effect, resource, signal }} from "nsh";
const shown = signal(true);
globalThis.shown = shown;
function Card() {{
  const r = resource((info) => new Promise((resolve) => {{
    globalThis.later = resolve;
    info.signal.addEventListener("abort", () => report("aborted"));
  }}));
  effect(() => report(r.state()));
  return element("view");
}}
const root = element("view");
insert(root, cond(() => shown(), () => component(Card, {{}})));"#
        ))
        .unwrap();
        assert_eq!(reported(&host), ["pending"]);
        host.eval_source("shown.set(false);").unwrap();
        assert_eq!(reported(&host), ["aborted"]);
        // Its load ending later finds nothing to change.
        host.eval_source(r#"later("late");"#).unwrap();
        assert!(reported(&host).is_empty());
    }

    #[test]
    fn a_function_an_effect_returns_is_its_cleanup() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
import {{ cond, component, element, insert }} from "nsh:rt";
import {{ effect, signal }} from "nsh";
const n = signal(0);
const shown = signal(true);
globalThis.n = n;
globalThis.shown = shown;
function Ticker() {{
  effect(() => {{
    const v = n();
    report(`run ${{v}}`);
    return () => report(`cleanup ${{v}}`);
  }});
  // An async effect's promise is not a cleanup.
  effect(async () => {{ n(); }});
  return element("view");
}}
const root = element("view");
insert(root, cond(() => shown(), () => component(Ticker, {{}})));"#
        ))
        .unwrap();
        assert_eq!(reported(&host), ["run 0"]);
        host.eval_source("n.set(1);").unwrap();
        assert_eq!(reported(&host), ["cleanup 0", "run 1"]);
        host.eval_source("shown.set(false);").unwrap();
        assert_eq!(reported(&host), ["cleanup 1"]);
    }

    fn ops(host: &Host) -> Vec<Op> {
        let mut out = Vec::new();
        out.extend(host.take_ops().ops);
        out
    }

    /// Reports `v` as a text node (`report(v)`; the native renderer's ops
    /// are what tests observe).
    const REPORT: &str = r#"import { text } from "nsh:rt";
const report = (v) => text(String(v));
"#;

    /// The text nodes created since the last call.
    fn reported(host: &Host) -> Vec<String> {
        ops(host)
            .into_iter()
            .filter_map(|op| match op {
                Op::CreateText { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn input_actions_capture_immutable_args_and_follow_component_dispatch() {
        use nsh_core::element::JsEvent;

        let host = Host::with_options(HostOptions {
            ui_sets: vec![nsh_base::registry()],
            ..Default::default()
        })
        .unwrap();
        host.eval_source(
            r#"import { Button } from "nsh/base";
            import { inputAction, signal } from "nsh";
            globalThis.log = [];
            globalThis.source = { target: "A", nested: { value: 1 }, text: "x".repeat(70000) };
            const press = (captured) => log.push([
                captured.target, captured.nested.value, captured.text.length,
                Object.isFrozen(captured), Object.isFrozen(captured.nested)
            ].join(":"));
            let rejected = false;
            try { inputAction(press); } catch { rejected = true; }
            if (!rejected) throw Error("missing captured args accepted");
            const sparse = []; sparse.length = 2 ** 31;
            rejected = false;
            try { inputAction(press, sparse); } catch { rejected = true; }
            if (!rejected) throw Error("oversized sparse capture accepted");
            globalThis.action = signal(inputAction(press, source));
            globalThis.rebind = () => action.set(inputAction(press, { ...source, target: 'B' }));
            globalThis.bound = Button({
                get onPress() { return action(); }
            });"#,
        )
        .unwrap();
        let node = host.cx.with(|cx| {
            let node: Value = cx.globals().get("bound").unwrap();
            crate::dom::node_id(cx.as_raw().as_ptr(), node.as_raw()).unwrap()
        });
        host.eval_source("source.nested.value = 99;").unwrap();
        host.cx.with(|cx| {
            cx.eval::<(), _>("Promise.resolve().then(() => log.push('job'));")
                .unwrap();
        });
        host.deliver(JsEvent::Component {
            host: node,
            event: Box::new(nsh_base::ButtonEvent::Press),
        });
        assert_eq!(
            host.cx
                .with(|cx| cx.eval::<String, _>("log.join(',')").unwrap()),
            "A:1:70000:true:true,job",
        );

        host.eval_source("rebind();").unwrap();
        host.cx.with(|cx| {
            cx.eval::<(), _>("Promise.resolve().then(() => log.push('replacement job'));")
                .unwrap();
        });
        host.deliver(JsEvent::Component {
            host: node,
            event: Box::new(nsh_base::ButtonEvent::Press),
        });
        assert_eq!(
            host.cx
                .with(|cx| cx.eval::<String, _>("log.join(',')").unwrap()),
            "A:1:70000:true:true,job,B:99:70000:true:true,replacement job",
        );
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "websocket"))]
    #[test]
    fn native_future_wakes_engine_and_resumes_without_idle_polling() {
        let host = Host::new().unwrap();
        host.scheduler.start_io().unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        host.set_system_wake(Arc::new(move || {
            let _ = send.send(());
        }));
        host.cx.with(|cx| {
            cx.globals().set("nativeFutureDone", false).unwrap();
            let owned = cx.clone();
            cx.spawn(async move {
                tokio::time::sleep(Duration::from_millis(25)).await;
                owned.globals().set("nativeFutureDone", true).unwrap();
            });
        });
        host.run_jobs();
        assert!(host.has_system_tasks());
        assert!(
            !host
                .cx
                .with(|cx| cx.globals().get::<_, bool>("nativeFutureDone").unwrap())
        );
        receive
            .recv_timeout(Duration::from_secs(2))
            .expect("native timer wakes owning engine");
        host.run_system();
        assert!(
            host.cx
                .with(|cx| cx.globals().get::<_, bool>("nativeFutureDone").unwrap())
        );
        assert!(!host.has_system_tasks());
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "websocket"))]
    #[test]
    fn dropping_host_cancels_pending_native_future_and_wake_callback() {
        struct Dropped(Arc<AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let callback_dropped = Arc::new(AtomicBool::new(false));
        let host = Host::new().unwrap();
        host.scheduler.start_io().unwrap();
        let callback_guard = Dropped(callback_dropped.clone());
        host.set_system_wake(Arc::new(move || {
            let _ = &callback_guard;
        }));
        let guard = Dropped(dropped.clone());
        host.cx.with(|cx| {
            let owned = cx.clone();
            cx.spawn(async move {
                let (_guard, _owned) = (guard, owned);
                tokio::time::sleep(Duration::from_secs(60)).await;
            });
        });
        host.run_jobs();
        assert!(host.has_system_tasks());
        drop(host);
        assert!(
            dropped.load(Ordering::SeqCst),
            "pending future must be destroyed with VM"
        );
        assert!(
            callback_dropped.load(Ordering::SeqCst),
            "engine callback must not retain old generation"
        );
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "websocket"))]
    #[test]
    fn stopping_host_cancels_native_work_without_dropping_snapshot() {
        struct Dropped(Arc<AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let callback_dropped = Arc::new(AtomicBool::new(false));
        let host = Host::new().unwrap();
        host.scheduler.start_io().unwrap();
        let callback_guard = Dropped(callback_dropped.clone());
        host.set_system_wake(Arc::new(move || {
            let _ = &callback_guard;
        }));
        let guard = Dropped(dropped.clone());
        host.cx.with(|cx| {
            let owned = cx.clone();
            cx.spawn(async move {
                let (_guard, _owned) = (guard, owned);
                tokio::time::sleep(Duration::from_secs(60)).await;
            });
        });
        host.run_jobs();
        assert!(host.has_system_tasks());
        host.eval_source(&format!("{REPORT}report('frozen UI');"))
            .unwrap();
        host.stop("test stop".into());
        assert!(!host.cx.is_live());
        assert!(host.rt.borrow().is_none());
        assert_eq!(reported(&host), ["frozen UI"]);
        assert!(!host.has_system_tasks());
        assert!(!host.has_posted());
        assert!(!host.wants_frame());
        assert!(host.next_timer().is_none());
        assert_eq!(host.object_count(), 0);
        host.run_jobs();
        host.run_system();
        host.run_posted();
        host.run_frame();
        host.collect_garbage();
        host.set_stop_flag(Arc::new(AtomicBool::new(false)));
        host.take_chunk_requests(&mut Vec::new());
        assert!(host.eval_source("throw 1").is_err());
        host.stop("repeated stop".into());
        assert!(
            dropped.load(Ordering::SeqCst),
            "pending future must be destroyed with VM"
        );
        assert!(
            callback_dropped.load(Ordering::SeqCst),
            "engine callback must not retain old generation"
        );
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "websocket"))]
    #[test]
    fn top_level_await_resumes_and_reports_rejection_on_native_wake() {
        let mut host = Host::new().unwrap();
        host.scheduler.start_io().unwrap();
        let errors = Rc::new(RefCell::new(Vec::new()));
        let captured = errors.clone();
        host.set_error_handler(Box::new(move |error| {
            captured.borrow_mut().push(error.message.clone())
        }));
        let (send, receive) = std::sync::mpsc::channel();
        host.set_system_wake(Arc::new(move || {
            let _ = send.send(());
        }));
        host.cx.with(|cx| {
            let promise = Promise::wrap_future(&cx, async {
                tokio::time::sleep(Duration::from_millis(25)).await;
                7
            })
            .unwrap();
            cx.globals().set("nativePending", promise).unwrap();
        });
        host.eval_source("await nativePending; throw new Error('native TLA rejected');")
            .unwrap();
        assert_eq!(host.evaluations.borrow().len(), 1);
        receive.recv_timeout(Duration::from_secs(2)).unwrap();
        host.run_system();
        assert!(host.evaluations.borrow().is_empty());
        assert!(
            errors
                .borrow()
                .iter()
                .any(|error| error.contains("native TLA rejected"))
        );
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "websocket"))]
    #[test]
    fn oom_retires_pending_native_future_without_dropping_host() {
        struct Dropped(Arc<AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let host = sandboxed(Limits {
            memory_bytes: 16 << 20,
            ..Limits::default()
        });
        host.scheduler.start_io().unwrap();
        let guard = Dropped(dropped.clone());
        host.cx.with(|cx| {
            cx.spawn(async move {
                let _guard = guard;
                tokio::time::sleep(Duration::from_secs(60)).await;
            })
        });
        host.run_jobs();
        let _ = host.eval_source(
            "try { const keep=[]; for (;;) keep.push(new Array(100000).fill(1)); } catch (_) {}",
        );
        assert!(host.fatal().is_some());
        assert!(!host.cx.is_live());
        assert!(host.rt.borrow().is_none());
        assert!(dropped.load(Ordering::SeqCst));
        assert!(!host.has_system_tasks());
    }

    #[test]
    fn host_entry_points_on_retired_context_are_noops() {
        let host = sandboxed(Limits {
            memory_bytes: 16 << 20,
            ..Limits::default()
        });
        let _ = host.eval_source(
            "try { const keep=[]; for (;;) keep.push(new Array(100000).fill(1)); } catch (_) {}",
        );
        assert!(host.fatal().is_some());
        assert!(!host.cx.is_live());

        // Calls that arrive after OOM or Host::stop must not panic on a retired JS context.
        host.set_theme_tokens(nsh_core::element::ThemeTokens::default());
        host.set_package_app_info(nsh_core::platform::AppInfo::default());
        host.set_extensions(Vec::new());
        host.set_source_mapper(Rc::new(|site| site.to_owned()));
        host.set_extension_failure_handler(Rc::new(|_, _| {}));
        host.set_extension_runtime_handler(Rc::new(|_| {}));
        host.set_extension_state("demo", nsh_core::runtime::ExtensionState::Failed);
        assert_eq!(
            host.next_extension_chunk("demo"),
            (nsh_core::js::extension_chunk("demo"), false)
        );
        host.set_lazy_rows(true);
        assert_eq!(host.target(), crate::Release::FIRST_COMPATIBLE);
    }

    #[test]
    fn stopping_host_releases_exit_delegate_and_refuses_replacement() {
        let host = Host::new().unwrap();
        let captured = Rc::new(());
        let retained = captured.clone();
        host.set_exit_handler(Rc::new(move |_| {
            let _ = &retained;
        }));
        assert_eq!(Rc::strong_count(&captured), 2);
        host.stop("test exit delegate lifetime".into());
        assert_eq!(Rc::strong_count(&captured), 1);
        assert!(host.shared.system_exit_handler.borrow().is_none());
        let retained = captured.clone();
        host.set_exit_handler(Rc::new(move |_| {
            let _ = &retained;
        }));
        assert_eq!(Rc::strong_count(&captured), 1);
        assert!(host.shared.system_exit_handler.borrow().is_none());
        host.stop("idempotent stop".into());
    }

    /// Two props of one component, which a getter reads.
    #[derive(Default)]
    struct Duo;

    #[derive(Clone, PartialEq, nsh_core::prelude::Props)]
    struct DuoProps {
        #[prop(default)]
        a: nsh_core::element::Prop<u32>,
        #[prop(default)]
        b: nsh_core::element::Prop<u32>,
    }

    impl nsh_core::prelude::Component for Duo {
        type Props = DuoProps;
        type Event = nsh_core::prelude::NoEvent;

        fn view(
            props: DuoProps,
            _: nsh_core::prelude::Scope<nsh_core::prelude::NoEvent>,
        ) -> impl nsh_core::prelude::IntoElement {
            nsh_core::prelude::text(move || format!("{} {}", props.a.get(), props.b.get()))
        }
    }

    /// A host callback that takes the ops while a component's props are being
    /// written (a getter of the first prop calls `process.exit`, whose
    /// handler takes them) leaves no run that ends before it starts: the
    /// run is the ops queued after the take.
    #[test]
    fn a_take_in_the_middle_of_a_props_run_leaves_the_ops_after_it_as_the_run() {
        let mut registry = nsh_core::element::Registry::ui_set("test/duo");
        registry.register::<Duo>();
        let host = Rc::new(
            Host::with_options(HostOptions {
                ui_sets: vec![registry],
                ..HostOptions::default()
            })
            .unwrap(),
        );
        let mut declared = nsh_core::access::Capabilities::default();
        declared.process.exit = true;
        host.set_system_access(
            nsh_core::access::Access {
                declared,
                granted: None,
            },
            None,
        );
        let taken = Rc::new(RefCell::new((Vec::new(), Vec::new())));
        let (watching, into) = (Rc::downgrade(&host), taken.clone());
        host.set_exit_handler(Rc::new(move |_| {
            let taken = watching.upgrade().unwrap().take_ops();
            let (ops, runs) = &mut *into.borrow_mut();
            ops.extend(taken.ops);
            runs.extend(taken.runs);
        }));
        host.eval_source(
            r#"
            import { mount } from "nsh";
            import { exit } from "process";
            import { Duo } from "test/duo";
            mount(() => Duo({ get a() { exit(0); return 1; }, get b() { return 2; } }));
        "#,
        )
        .unwrap();
        assert!(
            !taken.borrow().0.is_empty(),
            "the handler took the ops queued so far"
        );
        let nsh_core::TakenOps { ops, runs } = host.take_ops();
        assert_eq!(
            runs.iter().map(|r| (r.start, r.end)).collect::<Vec<_>>(),
            [(0, 2)],
            "the two props queued after the take: {ops:?}"
        );
        assert!(ops[..2].iter().all(|op| matches!(
            op,
            Op::SetProp {
                prop: nsh_core::Prop::RustProp(..),
                ..
            }
        )));
    }

    #[test]
    fn press_payload_has_both_positions() {
        let host = Host::new().unwrap();
        let event = nsh_core::PressEvent {
            position: point(px(3.0), px(4.5)),
            page_position: point(px(30.0), px(40.5)),
            modifiers: nsh_core::keymap::Modifiers {
                ctrl: true,
                ..Default::default()
            },
            clicks: 2,
        };
        host.cx.with(|cx| {
            let value = payload_object(&cx, &EventPayload::Press(event)).unwrap();
            let obj = value.as_object().unwrap();
            let num = |o: &str, k: &str| {
                let o: rquickjs::Object = obj.get(o).unwrap();
                o.get::<_, f64>(k).unwrap()
            };
            assert_eq!(
                (
                    num("position", "x"),
                    num("position", "y"),
                    num("pagePosition", "x"),
                    num("pagePosition", "y")
                ),
                (3.0, 4.5, 30.0, 40.5)
            );
            let modifiers: rquickjs::Object = obj.get("modifiers").unwrap();
            assert!(modifiers.get::<_, bool>("control").unwrap());
            assert!(!modifiers.get::<_, bool>("shift").unwrap());
            assert!(!modifiers.get::<_, bool>("altGraph").unwrap());
            assert_eq!(obj.get::<_, u32>("clickCount").unwrap(), 2);
        });
    }

    #[test]
    fn a_pointerless_press_has_no_clicks() {
        // A keyboard or assistive technology activation (#2506) must not
        // read as a click at the origin: `clickCount` 0, as the DOM's
        // `detail`, while a real click keeps 1.
        let host = Host::new().unwrap();
        host.eval_source(
            r#"import { element, prop } from "nsh:rt";
            globalThis.counts = [];
            const view = element("view");
            prop(view, "onPress", (e) => globalThis.counts.push(e.clickCount));"#,
        )
        .unwrap();
        host.dispatch_event(2, EventKind::Press, &EventPayload::None);
        host.dispatch_event(
            2,
            EventKind::Press,
            &EventPayload::Press(nsh_core::PressEvent {
                clicks: 1,
                ..Default::default()
            }),
        );
        let counts: Vec<u32> = host.cx.with(|cx| cx.eval("globalThis.counts").unwrap());
        assert_eq!(counts, vec![0, 1]);
    }

    #[test]
    fn mouse_payload_has_both_positions_the_modifiers_and_the_button() {
        let host = Host::new().unwrap();
        let event = nsh_core::MouseEvent::new(
            point(px(3.0), px(4.5)),
            point(px(30.0), px(40.5)),
            nsh_core::keymap::Modifiers {
                shift: true,
                cmd: true,
                ..Default::default()
            },
            Some(nsh_core::MouseButton::Left),
        );
        host.cx.with(|cx| {
            let value = payload_object(&cx, &EventPayload::Mouse(event)).unwrap();
            let obj = value.as_object().unwrap();
            let num = |o: &str, k: &str| {
                let o: rquickjs::Object = obj.get(o).unwrap();
                o.get::<_, f64>(k).unwrap()
            };
            let flag = |k: &str| {
                let m: rquickjs::Object = obj.get("modifiers").unwrap();
                m.get::<_, bool>(k).unwrap()
            };
            assert_eq!(
                (
                    num("position", "x"),
                    num("position", "y"),
                    num("pagePosition", "x"),
                    num("pagePosition", "y")
                ),
                (3.0, 4.5, 30.0, 40.5)
            );
            assert!(flag("shift") && flag("platform"));
            assert!(!flag("alt") && !flag("control"));
            assert_eq!(obj.get::<_, String>("pressedButton").unwrap(), "left");
            let none = nsh_core::MouseEvent::default();
            let value = payload_object(&cx, &EventPayload::Mouse(none)).unwrap();
            let pressed: Value = value.as_object().unwrap().get("pressedButton").unwrap();
            assert!(pressed.is_null());
            let changed: Value = value.as_object().unwrap().get("button").unwrap();
            assert!(changed.is_null());
        });
    }

    #[test]
    fn released_mouse_payload_has_its_button() {
        let host = Host::new().unwrap();
        let event = nsh_core::MouseEvent::released(
            point(px(5.0), px(6.5)),
            point(px(50.0), px(60.5)),
            nsh_core::keymap::Modifiers {
                shift: true,
                ..Default::default()
            },
            nsh_core::MouseButton::Right,
        );
        host.cx.with(|cx| {
            let value = payload_object(&cx, &EventPayload::Mouse(event)).unwrap();
            let obj = value.as_object().unwrap();
            let num = |o: &str, k: &str| {
                let o: rquickjs::Object = obj.get(o).unwrap();
                o.get::<_, f64>(k).unwrap()
            };
            let flag = |k: &str| {
                let m: rquickjs::Object = obj.get("modifiers").unwrap();
                m.get::<_, bool>(k).unwrap()
            };
            assert_eq!(
                (
                    num("position", "x"),
                    num("position", "y"),
                    num("pagePosition", "x"),
                    num("pagePosition", "y")
                ),
                (5.0, 6.5, 50.0, 60.5)
            );
            assert!(flag("shift"));
            assert_eq!(obj.get::<_, String>("button").unwrap(), "right");
            let pressed: Value = obj.get("pressedButton").unwrap();
            assert!(pressed.is_null());
        });
    }

    #[test]
    fn aux_click_payload_omits_native_button_for_named_buttons_and_includes_it_for_other() {
        let host = Host::new().unwrap();
        let named = nsh_core::AuxClickEvent::new(
            point(px(3.0), px(4.5)),
            point(px(30.0), px(40.5)),
            nsh_core::keymap::Modifiers {
                alt: true,
                ..Default::default()
            },
            nsh_core::AuxClickButton::Middle,
        );
        let extra = nsh_core::AuxClickEvent::new(
            point(px(7.0), px(8.0)),
            point(px(70.0), px(80.0)),
            Default::default(),
            nsh_core::AuxClickButton::Other(5),
        );
        host.cx.with(|cx| {
            let named_val = payload_object(&cx, &EventPayload::AuxClick(named)).unwrap();
            let named_obj = named_val.as_object().unwrap();
            assert_eq!(named_obj.get::<_, String>("button").unwrap(), "middle");
            assert!(!named_obj.contains_key("nativeButton").unwrap());
            let modifiers: rquickjs::Object = named_obj.get("modifiers").unwrap();
            assert!(modifiers.get::<_, bool>("alt").unwrap());

            let extra_val = payload_object(&cx, &EventPayload::AuxClick(extra)).unwrap();
            let extra_obj = extra_val.as_object().unwrap();
            assert_eq!(extra_obj.get::<_, String>("button").unwrap(), "other");
            assert_eq!(extra_obj.get::<_, u32>("nativeButton").unwrap(), 5);
        });
    }

    #[test]
    fn pinch_payload_is_as_declared() {
        let host = Host::new().unwrap();
        let event = nsh_core::PinchEvent::new(
            point(px(1.0), px(2.0)),
            point(px(11.0), px(22.0)),
            nsh_core::geometry::Percentage(0.25),
            nsh_core::PinchPhase::Start,
            Default::default(),
        );
        host.cx.with(|cx| {
            let value = payload_object(&cx, &EventPayload::Pinch(event)).unwrap();
            let obj = value.as_object().unwrap();
            assert_eq!(obj.get::<_, f64>("delta").unwrap(), 0.25);
            assert_eq!(obj.get::<_, String>("phase").unwrap(), "start");
            let page: rquickjs::Object = obj.get("pagePosition").unwrap();
            assert_eq!(page.get::<_, f64>("y").unwrap(), 22.0);
            let modifiers: rquickjs::Object = obj.get("modifiers").unwrap();
            assert!(!modifiers.get::<_, bool>("shift").unwrap());
        });
    }

    #[test]
    fn mouse_payload_has_pen_fields() {
        let host = Host::new().unwrap();
        let mouse = nsh_core::MouseEvent::new(
            point(px(1.0), px(2.0)),
            point(px(1.0), px(2.0)),
            Default::default(),
            Some(nsh_core::MouseButton::Left),
        );
        let pen = mouse.with_pointer(nsh_core::PointerType::Pen, 0.75, 30.0, -15.0);
        host.cx.with(|cx| {
            let value = payload_object(&cx, &EventPayload::Mouse(mouse)).unwrap();
            let obj = value.as_object().unwrap();
            assert_eq!(obj.get::<_, String>("pointerType").unwrap(), "mouse");
            // A device without pressure: the DOM's 0.5 with a button down.
            assert_eq!(obj.get::<_, f64>("pressure").unwrap(), 0.5);
            assert_eq!(obj.get::<_, f64>("tiltX").unwrap(), 0.0);
            let value = payload_object(&cx, &EventPayload::Mouse(pen)).unwrap();
            let obj = value.as_object().unwrap();
            assert_eq!(obj.get::<_, String>("pointerType").unwrap(), "pen");
            assert_eq!(obj.get::<_, f64>("pressure").unwrap(), 0.75);
            assert_eq!(obj.get::<_, f64>("tiltX").unwrap(), 30.0);
            assert_eq!(obj.get::<_, f64>("tiltY").unwrap(), -15.0);
        });
    }

    #[test]
    fn context_menu_payload_has_both_positions() {
        let host = Host::new().unwrap();
        let event = nsh_core::ContextMenuEvent::new(
            point(px(1.0), px(2.0)),
            point(px(11.0), px(22.0)),
            nsh_core::keymap::Modifiers {
                ctrl: true,
                ..Default::default()
            },
            Some(nsh_core::PointerType::Mouse),
        );
        host.cx.with(|cx| {
            let value = payload_object(&cx, &EventPayload::ContextMenu(event)).unwrap();
            let obj = value.as_object().unwrap();
            let num = |o: &str, k: &str| {
                let o: rquickjs::Object = obj.get(o).unwrap();
                o.get::<_, f64>(k).unwrap()
            };
            assert_eq!(
                (
                    num("position", "x"),
                    num("position", "y"),
                    num("pagePosition", "x"),
                    num("pagePosition", "y")
                ),
                (1.0, 2.0, 11.0, 22.0)
            );
            let m: rquickjs::Object = obj.get("modifiers").unwrap();
            assert!(m.get::<_, bool>("control").unwrap());
            assert!(!m.get::<_, bool>("platform").unwrap());
            assert_eq!(obj.get::<_, String>("pointerType").unwrap(), "mouse");
            let keyboard = nsh_core::ContextMenuEvent::new(
                event.position,
                event.page_position,
                event.modifiers,
                None,
            );
            let value = payload_object(&cx, &EventPayload::ContextMenu(keyboard)).unwrap();
            let pointer: Value = value.as_object().unwrap().get("pointerType").unwrap();
            assert!(pointer.is_null());
        });
    }

    #[test]
    fn file_drag_entry_delivers_metadata_before_drop_and_keeps_no_argument_handlers() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element, prop } from "nsh:rt";
            globalThis.seen = [];
            const target = element("view");
            prop(target, "onFileDragEnter", (e) => seen.push("enter " + e.uris.join(";") + " " + e.mimeTypes.join(";")));
            prop(target, "onFileDragLeave", () => seen.push("leave"));
            prop(target, "onFileDrop", (e) => seen.push("drop " + e.uris.join(";")));
            const old = element("view");
            prop(old, "onFileDragEnter", () => seen.push("old"));
        "#,
        )
        .unwrap();
        let first = EventPayload::FileDrop(vec![
            "file:///tmp/a%20b.png".into(),
            "file:///tmp/%E4%B8%AD.txt".into(),
        ]);
        let next = EventPayload::FileDrop(vec!["file:///tmp/next.png".into()]);
        host.dispatch_event(2, EventKind::FileDragEnter, &first);
        host.dispatch_event(2, EventKind::FileDragLeave, &EventPayload::None);
        host.dispatch_event(2, EventKind::FileDragEnter, &next);
        host.dispatch_event(2, EventKind::FileDrop, &next);
        host.dispatch_event(4, EventKind::FileDragEnter, &first);
        host.cx.with(|cx| {
            let seen: Vec<String> = cx.globals().get("seen").unwrap();
            assert_eq!(
                seen,
                [
                    "enter file:///tmp/a%20b.png;file:///tmp/%E4%B8%AD.txt image/png;text/plain",
                    "leave",
                    "enter file:///tmp/next.png image/png",
                    "drop file:///tmp/next.png",
                    "old"
                ]
            );
        });
    }

    #[test]
    fn file_drop_payload_keeps_the_native_uri_list() {
        let host = Host::new().unwrap();
        let uris = vec![
            "file:///tmp/a%20b.txt".into(),
            "file:///tmp/%E4%B8%AD%E6%96%87/".into(),
        ];
        host.cx.with(|cx| {
            let value = payload_object(&cx, &EventPayload::FileDrop(uris.clone())).unwrap();
            let actual: Vec<String> = value.as_object().unwrap().get("uris").unwrap();
            assert_eq!(actual, uris);
            let types: Vec<String> = value.as_object().unwrap().get("mimeTypes").unwrap();
            assert_eq!(types, ["text/plain", ""]);
        });
    }

    #[test]
    fn file_contents_payload_delivers_local_uris_and_web_links() {
        let host = Host::new().unwrap();
        let uris = vec!["file:///tmp/notes.txt".to_owned()];
        let links = vec![
            "https://example.com/a.png".to_owned(),
            "http://example.org/page".to_owned(),
        ];
        let contents = nsh_core::FileContents::new(Vec::new(), Vec::new(), None)
            .with_uris(uris.clone())
            .with_links(links.clone());
        host.cx.with(|cx| {
            let value =
                payload_object(&cx, &EventPayload::FileContents(Box::new(contents))).unwrap();
            let obj = value.as_object().unwrap();
            assert_eq!(obj.get::<_, Vec<String>>("uris").unwrap(), uris);
            assert_eq!(
                obj.get::<_, Vec<String>>("mimeTypes").unwrap(),
                ["text/plain"]
            );
            assert_eq!(obj.get::<_, Vec<String>>("links").unwrap(), links);
            let local = payload_object(&cx, &EventPayload::FileDrop(uris.clone())).unwrap();
            let none: Vec<String> = local.as_object().unwrap().get("links").unwrap();
            assert!(none.is_empty());
        });
    }

    #[test]
    fn paste_payload_hands_files_over_as_file_objects() {
        let host = Host::new().unwrap();
        let mut paste = nsh_core::PasteEvent::new("hi");
        paste.files.push(nsh_core::PastedFile::image(vec![
            0x89, b'P', b'N', b'G', 1, 2,
        ]));
        paste.uris.push("file:///tmp/a.txt".into());
        host.cx.with(|cx| {
            let value = payload_object(&cx, &EventPayload::Paste(Box::new(paste))).unwrap();
            cx.globals().set("pasted", value).unwrap();
            let summary: String = cx
                .eval(
                    "const f = pasted.files[0]; \
                     `${pasted.text} ${f instanceof File} ${f.name} ${f.type} ${f.size} ${pasted.uris[0]}`",
                )
                .unwrap();
            assert_eq!(summary, "hi true image.png image/png 6 file:///tmp/a.txt");
        });
    }

    #[test]
    fn styles_decode_shadows_and_corners() {
        let host = Host::new().unwrap();
        host.eval_source(
            r##"import { element, prop } from "nsh:rt";
            prop(element("view"), "style", {
                flexDirection: "row", backgroundColor: "#ff0000", bogus: 1,
                boxShadow: "2px 6px 10px rgb(0 0 0 / 0.25)", textShadow: "0 1px 4px #000",
                borderRadius: 12, borderBottomLeftRadius: 0,
            });"##,
        )
        .unwrap();
        let style = ops(&host)
            .into_iter()
            .find_map(|op| match op {
                Op::SetStyle { style, .. } => Some(style),
                _ => None,
            })
            .unwrap();
        assert_eq!(format!("{:?}", style.layout.flex_direction), "Row");
        assert_eq!(style.view.background_color, nsh_core::Color(0xff00_00ff));
        let shadow = style.view.effects.as_ref().unwrap().box_shadows[0];
        assert_eq!(
            (shadow.offset_x.0, shadow.offset_y.0, shadow.blur.0),
            (2.0, 6.0, 10.0)
        );
        assert_eq!(style.text.shadow_radius.map(|r| r.0), Some(4.0));
        assert_eq!(
            style.view.radii().to_array().map(|r| r.0),
            [12.0, 12.0, 12.0, 0.0]
        );
    }

    /// `style={[base, props.style]}` where `props.style` is itself a list:
    /// nested lists merge left to right, falsy entries skipped.
    #[test]
    fn styles_flatten_nested_lists() {
        let host = Host::new().unwrap();
        host.eval_source(
            r##"import { element, prop } from "nsh:rt";
            const inner = [{ opacity: 0.5 }, false, [null, { backgroundColor: "#00ff00" }]];
            prop(element("view"), "style", [
                { flexDirection: "row", backgroundColor: "#ff0000", opacity: 1 },
                inner,
                undefined,
            ]);"##,
        )
        .unwrap();
        let style = ops(&host)
            .into_iter()
            .find_map(|op| match op {
                Op::SetStyle { style, .. } => Some(style),
                _ => None,
            })
            .unwrap();
        assert_eq!(format!("{:?}", style.layout.flex_direction), "Row");
        assert_eq!(style.view.background_color, nsh_core::Color(0x00ff_00ff));
        assert_eq!(style.view.opacity, 0.5);
    }

    /// `Intl` names local time by the zone it formats it in, whichever the
    /// environment reports (a test's, which moves no local time): the
    /// zone `resolvedOptions()` gives formats as local time does, at any
    /// instant. On a machine outside UTC the reported `UTC` is not local
    /// time; on one in UTC, `+08:00` is not. It holds under any `TZ`:
    /// `Asia/Singapore` (+07:30 at epoch 0), `JST-9`, and
    /// `CET-1CEST,M3.5.0,M10.5.0/3`, whose summer instant shows a zone
    /// named by one offset.
    ///
    /// The fixed-offset environment zones simulate other machines only
    /// where this machine's zone is named or observes no daylight saving:
    /// where neither the C library nor the platform names it (a bare host
    /// on Windows), `resolvedOptions()` reports the current offset, local
    /// time only in the half of the year it was taken from. The named-zone
    /// iteration runs everywhere; it is what real hosts' platforms report.
    #[test]
    fn names_the_zone_it_formats_local_time_in() {
        let host = Host::new().unwrap();
        let script = format!(
            r#"{REPORT}
            const options = {{
              year: "numeric", month: "2-digit", day: "2-digit",
              hour: "2-digit", minute: "2-digit", hourCycle: "h23",
            }};
            const local = new Intl.DateTimeFormat("en-US", options);
            const zone = local.resolvedOptions().timeZone;
            const named = new Intl.DateTimeFormat("en-US", {{ ...options, timeZone: zone }});
            // 1970 (Singapore at +07:30), a northern summer and winter.
            const instants = [0, 1720000000000, 1736000000000];
            const differ = instants.filter((t) => named.format(t) !== local.format(t));
            report(differ.length === 0 ? "agrees" : `${{zone}}: ${{differ.map((t) => named.format(t) + " vs " + local.format(t))}}`);
            "#
        );
        // This machine's zone as the default environment reports it, and
        // whether it observes daylight saving, by the engine's local times.
        host.eval_source(&format!(
            r#"{REPORT}
            report(new Intl.DateTimeFormat().resolvedOptions().timeZone);
            report(new Date(2026, 0, 15).getTimezoneOffset() !== new Date(2026, 6, 15).getTimezoneOffset());
            "#
        ))
        .unwrap();
        let probe = reported(&host);
        let named = probe[0]
            .chars()
            .next()
            .is_some_and(|c| c != '+' && c != '-');
        let observes_dst = probe[1] == "true";
        let mut zones = Vec::new();
        if named || !observes_dst {
            zones.extend(["UTC", "+08:00"]);
        }
        zones.push("Asia/Tokyo");
        let mut expected = Vec::new();
        for zone in zones {
            let mut env = Environment::default();
            env.locale_settings.time_zone = nsh_core::platform::TimeZone::parse(zone).unwrap();
            host.set_environment(&env);
            host.eval_source(&script).unwrap();
            expected.push("agrees");
        }
        assert_eq!(reported(&host), expected);
    }

    /// `Intl` and the `toLocaleString`s format natively, in the device's
    /// locale by default.
    #[test]
    fn formats_numbers_and_dates() {
        let host = Host::new().unwrap();
        // What a bundle listing these languages registers (`nsh:rt`'s
        // `i18n`): the runtime has English only.
        let mut languages = serde_json::Map::new();
        for lang in ["de", "fr", "ja", "ko"] {
            let data = nsh_i18n::language_data(lang).unwrap();
            languages.insert(lang.into(), serde_json::from_str(data).unwrap());
        }
        host.cx
            .with(|cx| crate::web::add_languages(cx.as_raw().as_ptr(), languages));
        host.eval_source(&format!(
            r#"{REPORT}
            report((1234567.891).toLocaleString());
            report((1234.5).toLocaleString("de-DE", {{ style: "currency", currency: "EUR" }}));
            report((0.256).toLocaleString("en-US", {{ style: "percent", maximumFractionDigits: 1 }}));
            report(12345678901234567890n.toLocaleString("en-US"));
            const compact = new Intl.NumberFormat("en", {{ notation: "compact" }});
            report([1234, 1500000, 999999].map(compact.format).join(" "));
            report(new Intl.NumberFormat("en", {{ signDisplay: "always", minimumFractionDigits: 2 }}).format(3));
            report(new Intl.NumberFormat("en", {{ useGrouping: false }}).format(12345));
            report(JSON.stringify(new Intl.NumberFormat("en", {{ style: "currency", currency: "USD" }}).formatToParts(-1.5)));
            report(new Intl.NumberFormat("fr").resolvedOptions().locale);
            const at = Date.UTC(2026, 9, 16, 15, 4, 5);
            const utc = {{ timeZone: "UTC" }};
            report(new Intl.DateTimeFormat("en-US", {{ ...utc, hour: "2-digit", minute: "2-digit", hour12: false }}).format(at));
            report(new Date(at).toLocaleString("en-US", utc));
            report(new Date(at).toLocaleDateString("en-US", {{ ...utc, dateStyle: "full" }}));
            report(new Date(at).toLocaleTimeString("ko-KR", {{ timeZone: "+09:00" }}));
            report(new Intl.DateTimeFormat("en-US", {{ timeZone: "UTC", dateStyle: "medium", timeStyle: "short" }}).format(new Date(at)));
            report(new Intl.DateTimeFormat().resolvedOptions().locale);
            report(new Date(NaN).toLocaleString());
            try {{ new Intl.NumberFormat("en", {{ style: "currency" }}); }} catch (e) {{ report(e.name); }}
            try {{ new Intl.DateTimeFormat("en", {{ timeZone: "Mars/Olympus" }}); }} catch (e) {{ report(e.name); }}
            report(Intl.NumberFormat.supportedLocalesOf(["xx", "ja-jp"]).join());
            report(Object.prototype.toString.call(Intl));
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "1,234,567.891",
                "1.234,50\u{a0}€",
                "25.6%",
                "12,345,678,901,234,567,890",
                "1.2K 1.5M 1M",
                "+3.00",
                "12345",
                r#"[{"type":"minusSign","value":"-"},{"type":"currency","value":"$"},{"type":"integer","value":"1"},{"type":"decimal","value":"."},{"type":"fraction","value":"50"}]"#,
                "fr",
                "15:04",
                "10/16/2026, 3:04:05 PM",
                "Friday, October 16, 2026",
                "오전 12:04:05",
                "Oct 16, 2026, 3:04 PM",
                "en-US",
                "Invalid Date",
                "TypeError",
                "RangeError",
                "ja-JP",
                "[object Intl]",
            ]
        );
    }

    /// `Intl.ListFormat` joins a list by its count with the language's
    /// conjunction, disjunction or unit pattern, and reports the type and
    /// style it resolved.
    #[test]
    fn formats_lists() {
        let host = Host::new().unwrap();
        let mut languages = serde_json::Map::new();
        for lang in ["de", "ja", "tr"] {
            let data = nsh_i18n::language_data(lang).unwrap();
            languages.insert(lang.into(), serde_json::from_str(data).unwrap());
        }
        host.cx
            .with(|cx| crate::web::add_languages(cx.as_raw().as_ptr(), languages));
        host.eval_source(&format!(
            r#"{REPORT}
            const en = (options) => new Intl.ListFormat("en", options);
            report(JSON.stringify(en().format([])));
            report(en().format(["apples"]));
            report(en().format(["apples", "oranges"]));
            report(en().format(["apples", "oranges", "pears"]));
            report([
              en({{ type: "conjunction", style: "long" }}),
              en({{ type: "conjunction", style: "short" }}),
              en({{ type: "conjunction", style: "narrow" }}),
              en({{ type: "disjunction", style: "long" }}),
              en({{ type: "disjunction", style: "short" }}),
              en({{ type: "disjunction", style: "narrow" }}),
              en({{ type: "unit", style: "long" }}),
              en({{ type: "unit", style: "short" }}),
              en({{ type: "unit", style: "narrow" }}),
            ].map((f, i) => f.format(i < 6 ? ["apples", "oranges", "pears"] : ["10", "m", "s"])).join(" | "));
            report(new Intl.ListFormat("tr").format(["Ali", "Ayşe", "Mehmet"]));
            report(new Intl.ListFormat("de").format(["Ali", "Ayşe", "Mehmet"]));
            report(new Intl.ListFormat("ja").format(["Ali", "Ayşe", "Mehmet"]));
            report(JSON.stringify(new Intl.ListFormat("en", {{ type: "disjunction" }}).formatToParts(["tea", "coffee"])));
            report(JSON.stringify(new Intl.ListFormat("en", {{ type: "unit", style: "narrow" }}).formatToParts(["10", "m", "s"])));
            try {{ en().format(["a", 1]); }} catch (e) {{ report(e.name); }}
            try {{ en({{ type: "and" }}); }} catch (e) {{ report(e.name); }}
            try {{ en({{ style: "wide" }}); }} catch (e) {{ report(e.name); }}
            report(JSON.stringify(new Intl.ListFormat("tr", {{ type: "disjunction", style: "short" }}).resolvedOptions()));
            report(new Intl.ListFormat("xx").resolvedOptions().locale);
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                r#""""#,
                "apples",
                "apples and oranges",
                "apples, oranges, and pears",
                "apples, oranges, and pears | apples, oranges, & pears | apples, oranges, pears | apples, oranges, or pears | apples, oranges, or pears | apples, oranges, or pears | 10, m, s | 10, m, s | 10 m s",
                "Ali, Ayşe ve Mehmet",
                "Ali, Ayşe und Mehmet",
                "Ali、Ayşe、Mehmet",
                r#"[{"type":"element","value":"tea"},{"type":"literal","value":" or "},{"type":"element","value":"coffee"}]"#,
                r#"[{"type":"element","value":"10"},{"type":"literal","value":" "},{"type":"element","value":"m"},{"type":"literal","value":" "},{"type":"element","value":"s"}]"#,
                "TypeError",
                "RangeError",
                "RangeError",
                r#"{"locale":"tr","type":"disjunction","style":"short"}"#,
                "en-US",
            ]
        );
    }

    /// `Intl.Collator` and `localeCompare` sort as the language does: accents
    /// with their letter, the language's own letters, numbers by value,
    /// and only the levels `sensitivity` asks for (#5729).
    #[test]
    fn collates_strings() {
        let host = Host::new().unwrap();
        let mut languages = serde_json::Map::new();
        for lang in ["de", "sv"] {
            let data = nsh_i18n::language_data(lang).unwrap();
            languages.insert(lang.into(), serde_json::from_str(data).unwrap());
        }
        host.cx
            .with(|cx| crate::web::add_languages(cx.as_raw().as_ptr(), languages));
        host.eval_source(&format!(
            r#"{REPORT}
            report(typeof Intl.Collator);
            report(["z", "ä", "a"].sort(new Intl.Collator("de").compare).join(" "));
            report(["z", "ä", "a"].sort((a, b) => a.localeCompare(b, "de")).join(" "));
            report(["ö", "z", "å", "ä"].sort(new Intl.Collator("sv").compare).join(" "));
            report(["b", "B", "a", "A"].sort(new Intl.Collator("de").compare).join(" "));
            report(["b", "B", "a", "A"].sort(new Intl.Collator("de", {{ caseFirst: "upper" }}).compare).join(" "));
            report(["Datei 10", "Datei 2", "Datei 1"].sort(new Intl.Collator("de", {{ numeric: true }}).compare).join(" | "));
            report(["Datei 10", "Datei 2"].sort((a, b) => a.localeCompare(b, "de-u-kn")).join(" | "));
            report("a".localeCompare("ä", "de", {{ sensitivity: "base" }}));
            report("a".localeCompare("A", "de", {{ sensitivity: "accent" }}));
            report("a".localeCompare("ä", "de", {{ sensitivity: "accent" }}));
            report("a".localeCompare("b"));
            report(JSON.stringify(new Intl.Collator("de", {{ numeric: true, sensitivity: "base" }}).resolvedOptions()));
            report(Intl.Collator.supportedLocalesOf(["sv", "xx"]).join());
            try {{ new Intl.Collator("de", {{ sensitivity: "all" }}); }} catch (e) {{ report(e.name); }}
            try {{ String.prototype.localeCompare.call(null, "a"); }} catch (e) {{ report(e.name); }}
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "function",
                "a ä z",
                "a ä z",
                "z å ä ö",
                "a A b B",
                "A a B b",
                "Datei 1 | Datei 2 | Datei 10",
                "Datei 2 | Datei 10",
                "0",
                "0",
                "-1",
                "-1",
                r#"{"locale":"de","usage":"sort","sensitivity":"base","ignorePunctuation":false,"collation":"default","numeric":true,"caseFirst":"false"}"#,
                "sv",
                "RangeError",
                "TypeError",
            ]
        );
    }

    /// `Intl.ListFormat` reads any iterable (or `undefined` as empty),
    /// rejects non-iterables, and closes the iterator when an element is
    /// not a string primitive (ECMA-402 `StringListFromIterable`).
    #[test]
    fn formats_lists_iterables() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            const en = () => new Intl.ListFormat("en");
            const throws = (fn) => {{
              try {{ fn(); return "no-throw"; }} catch (e) {{ return e.name; }}
            }};
            report(en().format(new Set(["a", "b"])));
            report(JSON.stringify(en().format()));
            report(JSON.stringify(en().format(undefined)));
            report(String(en().formatToParts().length));
            report(String(en().formatToParts(undefined).length));
            report(en().format(["x", "y"].values()));
            report(en().format((function*() {{ yield "p"; yield "q"; }})()));
            report(en().format("ab"));
            report(JSON.stringify(en().formatToParts("ab")));
            report(throws(() => en().format(null)));
            report(throws(() => en().format(42)));
            report(throws(() => en().format({{ length: 1, 0: "a" }})));
            report(throws(() => en().formatToParts(null)));
            report(throws(() => en().format([new String("a")])));
            let closed = false;
            const bad = {{
              [Symbol.iterator]() {{
                let i = 0;
                return {{
                  next() {{
                    return i++ === 0
                      ? {{ value: "a", done: false }}
                      : {{ value: 123, done: false }};
                  }},
                  return() {{
                    closed = true;
                    return {{ done: true }};
                  }},
                }};
              }},
            }};
            report(throws(() => en().format(bad)) + ":" + closed);
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "a and b",
                r#""""#,
                r#""""#,
                "0",
                "0",
                "x and y",
                "p and q",
                "a and b",
                r#"[{"type":"element","value":"a"},{"type":"literal","value":" and "},{"type":"element","value":"b"}]"#,
                "TypeError",
                "TypeError",
                "TypeError",
                "TypeError",
                "TypeError",
                "TypeError:true",
            ]
        );
    }

    /// A host with the language data of `languages`, registered as the
    /// bundle's `i18n` registers it (`nsh-i18n`).
    fn host_with_languages(languages: &[&str]) -> Host {
        let host = Host::new().unwrap();
        let mut data = serde_json::Map::new();
        for lang in languages {
            let value = nsh_i18n::language_data(lang).unwrap();
            data.insert((*lang).into(), serde_json::from_str(value).unwrap());
        }
        host.cx
            .with(|cx| crate::web::add_languages(cx.as_raw().as_ptr(), data));
        host
    }

    /// `Intl.RelativeTimeFormat` writes past and future counts for every
    /// unit, with the unit's plural.
    #[test]
    fn relative_times_format_past_and_future_for_every_unit() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            const f = new Intl.RelativeTimeFormat("en");
            const cases = [
              ["second", -3, 2], ["minute", -3, 2], ["hour", -3, 2],
              ["day", -3, 2], ["week", -3, 2], ["month", -3, 2],
              ["quarter", -3, 2], ["year", -3, 2],
            ];
            for (const [unit, past, future] of cases) {{
              report(f.format(past, unit) + " / " + f.format(future, unit));
            }}
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "3 seconds ago / in 2 seconds",
                "3 minutes ago / in 2 minutes",
                "3 hours ago / in 2 hours",
                "3 days ago / in 2 days",
                "3 weeks ago / in 2 weeks",
                "3 months ago / in 2 months",
                "3 quarters ago / in 2 quarters",
                "3 years ago / in 2 years",
            ]
        );
    }

    /// `numeric: "auto"` writes the named times a language has, and the
    /// count where it has none.
    #[test]
    fn relative_times_auto_uses_the_named_times() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            const f = new Intl.RelativeTimeFormat("en", {{ numeric: "auto" }});
            report(f.format(-1, "day"));
            report(f.format(1, "day"));
            report(f.format(0, "day"));
            report(f.format(-0, "day"));
            report(f.format(0, "second"));
            report(f.format(0, "minute"));
            report(f.format(-1, "minute"));
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "yesterday",
                "tomorrow",
                "today",
                "today",
                "now",
                "this minute",
                "1 minute ago",
            ]
        );
    }

    /// Each `style` writes its own pattern.
    #[test]
    fn relative_times_write_every_style() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            for (const style of ["long", "short", "narrow"]) {{
              const f = new Intl.RelativeTimeFormat("en", {{ style }});
              report(style + ": " + f.format(-3, "second") + " / " + f.format(2, "day"));
            }}
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "long: 3 seconds ago / in 2 days",
                "short: 3 sec. ago / in 2 days",
                "narrow: 3s ago / in 2d",
            ]
        );
    }

    /// `Intl.NumberFormat`'s units are written in the language's words,
    /// with its plural, and join as browsers join them (#5484).
    #[test]
    fn units_use_other_languages() {
        let host = host_with_languages(&["zh", "ja", "de", "ru"]);
        host.eval_source(&format!(
            r#"{REPORT}
            const unit = (tag, unit, unitDisplay = "long") =>
              new Intl.NumberFormat(tag, {{ style: "unit", unit, unitDisplay }});
            const join = (tag, style, items) =>
              new Intl.ListFormat(tag, {{ type: "unit", style }}).format(items);
            report(join("zh-CN", "long", [unit("zh-CN", "hour").format(1), unit("zh-CN", "minute").format(5)]));
            report(join("ja", "narrow", [
              unit("ja", "hour", "narrow").format(1),
              unit("ja", "minute", "narrow").format(5),
              unit("ja", "second", "narrow").format(30),
            ]));
            report([1, 2].map((n) => unit("de", "hour").format(n)).join(" | "));
            report([1, 2, 5, 1.5].map((n) => unit("ru", "hour").format(n)).join(" | "));
            report(JSON.stringify(unit("zh-CN", "hour").formatToParts(1)));
            report(JSON.stringify(unit("ru", "hour").formatToParts(-5)));
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "1小时5分钟",
                "1h5m30s",
                "1 Stunde | 2 Stunden",
                "1 час | 2 часа | 5 часов | 1,5 часа",
                r#"[{"type":"integer","value":"1"},{"type":"unit","value":"小时"}]"#,
                r#"[{"type":"minusSign","value":"-"},{"type":"integer","value":"5"},{"type":"literal","value":" "},{"type":"unit","value":"часов"}]"#,
            ]
        );
    }

    /// The shipped languages write their own patterns and plural forms.
    #[test]
    fn relative_times_use_other_languages() {
        let host = host_with_languages(&["de", "ja", "pl", "ru", "tr"]);
        host.eval_source(&format!(
            r#"{REPORT}
            const f = (locale, options) => new Intl.RelativeTimeFormat(locale, options);
            report(f("tr").format(-5, "minute"));
            report(f("de").format(-3, "day"));
            report(f("de", {{ numeric: "auto" }}).format(2, "day"));
            report(f("ru").format(-1, "minute"));
            report(f("ru").format(-2, "minute"));
            report(f("ru").format(-5, "minute"));
            report(f("pl").format(-5, "minute"));
            report(f("ja").format(-2, "week"));
            report(f("ja", {{ numeric: "auto" }}).format(0, "day"));
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "5 dakika önce",
                "vor 3 Tagen",
                "übermorgen",
                "1 минуту назад",
                "2 минуты назад",
                "5 минут назад",
                "5 minut temu",
                "2 週間前",
                "今日",
            ]
        );
    }

    /// `formatToParts` gives the number and literal parts in order, the
    /// number parts naming their unit; `resolvedOptions` reports the
    /// style, numeric and numbering system.
    #[test]
    fn relative_times_report_their_parts_and_options() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            const en = new Intl.RelativeTimeFormat("en");
            report(JSON.stringify(en.formatToParts(-1000, "day")));
            report(JSON.stringify(en.formatToParts(-1, "day")));
            const auto = new Intl.RelativeTimeFormat("en", {{ numeric: "auto" }});
            report(JSON.stringify(auto.formatToParts(-1, "day")));
            const options = new Intl.RelativeTimeFormat("en", {{ style: "short", numeric: "auto" }}).resolvedOptions();
            report([options.locale, options.style, options.numeric, options.numberingSystem].join());
            report(en.format(-0, "day") + " / " + en.format(0, "day") + " / " + en.format(1.5, "day"));
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                r#"[{"type":"integer","value":"1","unit":"day"},{"type":"group","value":",","unit":"day"},{"type":"integer","value":"000","unit":"day"},{"type":"literal","value":" days ago"}]"#,
                r#"[{"type":"integer","value":"1","unit":"day"},{"type":"literal","value":" day ago"}]"#,
                r#"[{"type":"literal","value":"yesterday"}]"#,
                "en,short,auto,latn",
                "0 days ago / in 0 days / in 1.5 days",
            ]
        );
    }

    /// `resolvedOptions().numberingSystem` names a language's own digits
    /// where a class reports it.
    #[test]
    fn resolved_options_report_the_numbering_system() {
        let host = host_with_languages(&["fa", "de"]);
        host.eval_source(&format!(
            r#"{REPORT}
            report(new Intl.DateTimeFormat("fa").resolvedOptions().numberingSystem);
            report(new Intl.RelativeTimeFormat("fa").resolvedOptions().numberingSystem);
            report(new Intl.DateTimeFormat("de").resolvedOptions().numberingSystem);
            report(new Intl.RelativeTimeFormat("de").resolvedOptions().numberingSystem);
            "#
        ))
        .unwrap();
        assert_eq!(reported(&host), ["arabext", "arabext", "latn", "latn"]);
    }

    /// A tag's numbering system (`-u-nu-`) is honored where CLDR has its
    /// digits: `NumberFormat`, `DateTimeFormat` and `RelativeTimeFormat`
    /// write them, report the tag with the system, and ignore one browsers
    /// spell by rules. The values are Node 26's (ICU 78.3), on the Gregorian
    /// calendar and in UTC.
    #[test]
    fn a_tags_numbering_system_is_honored() {
        let host = host_with_languages(&["fa", "de", "ko", "vi"]);
        host.eval_source(&format!(
            r#"{REPORT}
            const nf = (tag, options) => new Intl.NumberFormat(tag, options);
            const date = new Date(Date.UTC(2026, 0, 5, 14, 3, 7));
            const dt = (tag, options) => new Intl.DateTimeFormat(tag, {{ timeZone: "UTC", ...options }}).format(date);
            const resolved = (f) => [f.resolvedOptions().locale, f.resolvedOptions().numberingSystem].join(" ");
            // Persian with Latin digits: Latin separators, a space after the currency.
            report(nf("fa-u-nu-latn").format(1234567.89));
            report(nf("fa-u-nu-latn", {{ style: "percent" }}).format(0.5));
            report(nf("fa-u-nu-latn", {{ style: "currency", currency: "USD" }}).format(1234.5));
            report((1234567.89).toLocaleString("fa-u-nu-latn"));
            // CLDR root's `arab` where a language has no symbols of its own, and the
            // language's symbols with any other system's digits.
            report(nf("en-US-u-nu-arab").format(1234567.89));
            report(nf("en-US-u-nu-arab", {{ notation: "scientific" }}).format(12345));
            report(nf("en-US-u-nu-arab", {{ style: "currency", currency: "USD" }}).format(1234.5));
            report(nf("de-DE-u-nu-beng").format(1234567.89));
            // A system browsers spell by rules is ignored, as `fa`'s keyword with
            // several values is.
            report(nf("en-US-u-nu-roman").format(1234567.89));
            report(resolved(nf("en-US-u-nu-roman")));
            report(resolved(nf("fa-u-nu-latn-arab")));
            // Dates take the digits; names keep theirs.
            report(dt("fa-u-nu-latn", {{ year: "numeric", month: "numeric", day: "numeric" }}));
            report(dt("fa-u-nu-arab", {{ year: "numeric", month: "numeric", day: "numeric" }}));
            report(dt("en-US-u-nu-arab", {{ year: "numeric", month: "long", day: "numeric" }}));
            report(dt("ko-u-nu-fullwide", {{ year: "numeric", month: "long", day: "numeric" }}));
            report(dt("vi-u-nu-fullwide", {{ day: "numeric", month: "long" }}));
            report(dt("fa-u-nu-arab", {{ hour: "numeric", minute: "numeric", second: "numeric", fractionalSecondDigits: 3 }}));
            report(date.toLocaleDateString("fa-u-nu-arab", {{ timeZone: "UTC" }}));
            report(date.toLocaleTimeString("fa-u-nu-latn", {{ timeZone: "UTC" }}));
            // The classes that honor the system report the tag with it.
            report(resolved(nf("fa-u-nu-latn")));
            report(resolved(nf("fa-IR-u-nu-arabext")));
            report(resolved(new Intl.DateTimeFormat("fa-u-nu-latn")));
            report(resolved(new Intl.RelativeTimeFormat("fa-u-nu-latn")));
            report(new Intl.ListFormat("fa-u-nu-latn").resolvedOptions().locale);
            report(new Intl.RelativeTimeFormat("fa-u-nu-latn").format(-3, "day"));
            report(new Intl.RelativeTimeFormat("en-US-u-nu-arab").format(-3, "day"));
            // The canonical tag keeps the keyword.
            report(JSON.stringify(Intl.getCanonicalLocales("FA-u-nu-LATN")));
            report(JSON.stringify(Intl.getCanonicalLocales("en-US-u-nu-roman")));
            report(JSON.stringify(Intl.NumberFormat.supportedLocalesOf(["fa-u-nu-latn"])));
            // A sign's mark is a literal of its own, as the currency's is.
            report(JSON.stringify(nf("fa").formatToParts(-1234.5)));
            report(JSON.stringify(nf("en-US-u-nu-arab", {{ style: "percent" }}).formatToParts(0.5)));
            report(JSON.stringify(new Intl.DateTimeFormat("ko-u-nu-fullwide", {{ timeZone: "UTC", year: "numeric", month: "long", day: "numeric" }}).formatToParts(date)));
            "#,
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "1,234,567.89",
                "50%",
                "\u{200e}$\u{a0}1,234.50",
                "1,234,567.89",
                "١٬٢٣٤٬٥٦٧٫٨٩",
                "١٫٢٣٥اس٤",
                "١٬٢٣٤٫٥٠\u{a0}$",
                "১.২৩৪.৫৬৭,৮৯",
                "1,234,567.89",
                "en-US latn",
                "fa arabext",
                "2026/1/5",
                "٢٠٢٦/١/٥",
                "January ٥, ٢٠٢٦",
                "２０２６년 1월 ５일",
                "５ tháng 1",
                "١٤:٠٣:٠٧٫٠٠٠",
                "٢٠٢٦/١/٥",
                "14:03:07",
                "fa-u-nu-latn latn",
                "fa-IR-u-nu-arabext arabext",
                "fa-u-nu-latn latn",
                "fa-u-nu-latn latn",
                "fa",
                "3 روز پیش",
                "٣ days ago",
                "[\"fa-u-nu-latn\"]",
                "[\"en-US-u-nu-roman\"]",
                "[\"fa-u-nu-latn\"]",
                "[{\"type\":\"literal\",\"value\":\"\u{200e}\"},{\"type\":\"minusSign\",\"value\":\"−\"},{\"type\":\"integer\",\"value\":\"۱\"},{\"type\":\"group\",\"value\":\"٬\"},{\"type\":\"integer\",\"value\":\"۲۳۴\"},{\"type\":\"decimal\",\"value\":\"٫\"},{\"type\":\"fraction\",\"value\":\"۵\"}]",
                "[{\"type\":\"integer\",\"value\":\"٥٠\"},{\"type\":\"percentSign\",\"value\":\"٪\"},{\"type\":\"literal\",\"value\":\"\u{61c}\"}]",
                r#"[{"type":"year","value":"２０２６"},{"type":"literal","value":"년 "},{"type":"month","value":"1월"},{"type":"literal","value":" "},{"type":"day","value":"５"},{"type":"literal","value":"일"}]"#,
            ]
        );
    }

    /// An invalid value, unit, style or numeric option throws, and
    /// `format` needs a `RelativeTimeFormat`.
    #[test]
    fn relative_times_reject_invalid_arguments() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            const en = new Intl.RelativeTimeFormat("en");
            try {{ en.format(NaN, "day"); }} catch (e) {{ report(e.name); }}
            try {{ en.format(Infinity, "day"); }} catch (e) {{ report(e.name); }}
            try {{ en.format(undefined, "day"); }} catch (e) {{ report(e.name); }}
            try {{ en.format(-1, "fortnight"); }} catch (e) {{ report(e.name); }}
            try {{ en.format(-1, "DAY"); }} catch (e) {{ report(e.name); }}
            try {{ en.format(1n, "day"); }} catch (e) {{ report(e.name); }}
            try {{ new Intl.RelativeTimeFormat("en", {{ style: "wide" }}); }} catch (e) {{ report(e.name); }}
            try {{ new Intl.RelativeTimeFormat("en", {{ numeric: "sometimes" }}); }} catch (e) {{ report(e.name); }}
            try {{ Intl.RelativeTimeFormat("en"); }} catch (e) {{ report(e.name); }}
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "RangeError",
                "RangeError",
                "RangeError",
                "RangeError",
                "RangeError",
                "TypeError",
                "RangeError",
                "RangeError",
                "TypeError",
            ]
        );
    }

    /// A locale without data resolves to English, as the other formats do.
    #[test]
    fn relative_times_fall_back_to_english() {
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            const f = new Intl.RelativeTimeFormat("xx");
            report(f.resolvedOptions().locale);
            report(f.format(2, "day"));
            "#
        ))
        .unwrap();
        assert_eq!(reported(&host), ["en-US", "in 2 days"]);
    }

    /// A named zone the app ships (nsh.json `timeZones`, packed into the
    /// bundle's `i18n` by `nsh-i18n`) formats at its offset at each
    /// instant: across daylight saving time in New York, at half an hour
    /// in Kolkata, with Lord Howe's half-hour daylight saving time, and
    /// by its rule after its last transition. A zone the app does not
    /// ship still throws.
    #[test]
    fn formats_in_the_named_zones_the_app_ships() {
        let host = Host::new().unwrap();
        let zones = ["America/New_York", "Asia/Kolkata", "Australia/Lord_Howe"].map(String::from);
        let bundle =
            nsh_i18n::bundle_json(&Default::default(), Some(&["de".to_owned()]), &zones, |w| {
                panic!("{w}")
            })
            .unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            import {{ i18n }} from "nsh:rt";
            i18n({bundle:?});
            const time = (timeZone) => new Intl.DateTimeFormat("en-US", {{
              timeZone, year: "numeric", month: "2-digit", day: "2-digit",
              hour: "2-digit", minute: "2-digit", hourCycle: "h23", timeZoneName: "short",
            }});
            const ny = time("america/new_york");
            report(ny.resolvedOptions().timeZone);
            // Daylight saving time starts at 2:00 EST on March 8, 2026 and
            // ends at 2:00 EDT on November 1.
            for (const at of [Date.UTC(2026, 2, 8, 6, 59), Date.UTC(2026, 2, 8, 7, 0),
                              Date.UTC(2026, 10, 1, 5, 59), Date.UTC(2026, 10, 1, 6, 0)]) {{
              report(ny.format(at));
            }}
            report(time("Asia/Kolkata").format(Date.UTC(2026, 0, 1, 0, 0)));
            // Lord Howe: +10:30, and +11 from 2:00 on October 4, 2026.
            const howe = time("Australia/Lord_Howe");
            report(howe.format(Date.UTC(2026, 9, 3, 15, 29)));
            report(howe.format(Date.UTC(2026, 9, 3, 15, 30)));
            // Past the last transition: the zone's rule.
            report(ny.format(Date.UTC(2200, 6, 1, 12, 0)));
            report(ny.format(Date.UTC(2200, 11, 1, 12, 0)));
            report(new Date(Date.UTC(2026, 6, 4, 16, 0)).toLocaleTimeString("en-US", {{ timeZone: "America/New_York" }}));
            report(new Intl.DateTimeFormat("en-US", {{ timeZone: "America/New_York", timeStyle: "long" }}).format(Date.UTC(2026, 6, 4, 16, 0)));
            report(new Intl.DateTimeFormat("de", {{ timeZone: "America/New_York", timeStyle: "long" }}).format(Date.UTC(2026, 0, 1)));
            // A zone the app doesn't ship is a RangeError, unless it is the
            // machine's own: local time is always there to name.
            const local = new Intl.DateTimeFormat().resolvedOptions().timeZone;
            const unshipped = ["Pacific/Chatham", "America/Sao_Paulo"].find((zone) => zone !== local);
            try {{ new Intl.DateTimeFormat("en", {{ timeZone: unshipped }}); }} catch (e) {{ report(e.name); }}
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "America/New_York",
                "03/08/2026, 01:59 EST",
                "03/08/2026, 03:00 EDT",
                "11/01/2026, 01:59 EDT",
                "11/01/2026, 01:00 EST",
                "01/01/2026, 05:30 GMT+5:30",
                "10/04/2026, 01:59 GMT+10:30",
                "10/04/2026, 02:30 GMT+11",
                "07/01/2200, 08:00 EDT",
                "12/01/2200, 07:00 EST",
                "12:00:00 PM",
                "12:00:00 PM EDT",
                "19:00:00 GMT-5",
                "RangeError",
            ]
        );
    }

    /// A host with `zones` shipped and `time(zone, name)` formatting an
    /// hour and minute in `en`.
    fn host_with_zones(zones: &[&str]) -> Host {
        let host = Host::new().unwrap();
        let zones = zones
            .iter()
            .map(|zone| (*zone).to_owned())
            .collect::<Vec<_>>();
        let bundle =
            nsh_i18n::bundle_json(&Default::default(), None, &zones, |w| panic!("{w}")).unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            import {{ i18n }} from "nsh:rt";
            i18n({bundle:?});
            globalThis.time = (timeZone, timeZoneName) => new Intl.DateTimeFormat("en", {{
              timeZone, timeZoneName, hour: "2-digit", minute: "2-digit", hourCycle: "h23",
            }});
            "#
        ))
        .unwrap();
        host
    }

    /// `timeZoneName: "long"` writes the English long name for a North
    /// American zone by the instant's daylight saving time.
    #[test]
    fn long_zone_names_follow_daylight_saving_time() {
        let host = host_with_zones(&["America/New_York"]);
        host.eval_source(&format!(
            r#"{REPORT}
            report(time("America/New_York", "long").format(Date.UTC(2026, 0, 15, 17, 0)));
            report(time("America/New_York", "long").format(Date.UTC(2026, 6, 15, 16, 0)));
            report(time("America/New_York", "long").resolvedOptions().timeZoneName);
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "12:00 Eastern Standard Time",
                "12:00 Eastern Daylight Time",
                "long",
            ]
        );
    }

    /// A zone without a bundled long name writes its long offset, and the
    /// offset forms ignore the abbreviation.
    #[test]
    fn long_zone_names_fall_back_to_the_long_offset() {
        let host = host_with_zones(&["Asia/Kolkata"]);
        host.eval_source(&format!(
            r#"{REPORT}
            report(time("Asia/Kolkata", "long").format(Date.UTC(2026, 0, 15, 0, 0)));
            report(time("Asia/Kolkata", "longOffset").format(Date.UTC(2026, 0, 15, 0, 0)));
            report(time("Asia/Kolkata", "shortOffset").format(Date.UTC(2026, 0, 15, 0, 0)));
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            ["05:30 GMT+05:30", "05:30 GMT+05:30", "05:30 GMT+5:30",]
        );
    }

    /// `timeZoneName: "short"` writes what it did before long names.
    #[test]
    fn short_zone_names_are_unchanged() {
        let host = host_with_zones(&["America/New_York", "Asia/Kolkata"]);
        host.eval_source(&format!(
            r#"{REPORT}
            report(time("America/New_York", "short").format(Date.UTC(2026, 0, 15, 17, 0)));
            report(time("America/New_York", "short").format(Date.UTC(2026, 6, 15, 16, 0)));
            report(time("Asia/Kolkata", "short").format(Date.UTC(2026, 0, 15, 0, 0)));
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            ["12:00 EST", "12:00 EDT", "05:30 GMT+5:30"]
        );
    }

    /// `Intl.supportedValuesOf("timeZone")` lists the shipped zones,
    /// sorted, as a new array.
    #[test]
    fn supported_values_of_lists_the_shipped_zones_sorted() {
        let host = host_with_zones(&[
            "America/New_York",
            "Asia/Kolkata",
            "Australia/Lord_Howe",
            "Europe/Istanbul",
        ]);
        host.eval_source(&format!(
            r#"{REPORT}
            const list = Intl.supportedValuesOf("timeZone");
            report(list.join(","));
            report([list.includes("America/New_York"), list.includes("Europe/Istanbul")].join());
            report([...list].sort().join(",") === list.join(","));
            report(list.length);
            report(Intl.supportedValuesOf("timeZone") !== list);
            try {{ Intl.supportedValuesOf("calendar"); }} catch (e) {{ report(e.name); }}
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "America/New_York,Asia/Kolkata,Australia/Lord_Howe,Europe/Istanbul",
                "true,true",
                "true",
                "4",
                "true",
                "RangeError",
            ]
        );
    }

    /// A local `Date` built from fields across a daylight saving change
    /// resolves at the offset in force at that local time (ECMA-262
    /// `UTC(t)`): a repeated time takes the earlier instant, a skipped one
    /// the offset before the change (#5483). The zone is the process's `TZ`,
    /// so each zone runs in a child test process.
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    #[test]
    fn local_dates_resolve_across_daylight_saving_changes() {
        let cases: &[(&str, &[&str])] = &[
            ("Australia/Sydney", &["2026-04-04T13:00:00.000Z 0:0"]),
            (
                "Australia/Lord_Howe",
                &[
                    "2026-04-04T13:00:00.000Z 0:0",
                    "2026-10-03T13:30:00.000Z 0:0",
                ],
            ),
            (
                "America/Santiago",
                &[
                    "2026-04-05T02:30:00.000Z 23:30",
                    "2026-04-05T04:00:00.000Z 0:0",
                    "2026-09-06T04:00:00.000Z 1:0",
                ],
            ),
            (
                "Europe/London",
                &[
                    "2026-03-29T01:30:00.000Z 2:30",
                    "2026-10-25T00:30:00.000Z 1:30",
                ],
            ),
        ];
        let mut ran = 0;
        for (zone, expected) in cases {
            // Without the zone's tzdata `TZ` falls back to UTC.
            if !std::path::Path::new("/usr/share/zoneinfo")
                .join(zone)
                .exists()
            {
                eprintln!("{zone}: no tzdata on this machine, skipped");
                continue;
            }
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "host::tests::local_dates_across_daylight_saving_changes_child",
                    "--ignored",
                    "--nocapture",
                ])
                .env("TZ", zone)
                .env("NSH_DST_DATE_CHILD", zone)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{zone}: {stdout}\n{stderr}");
            let line = stdout
                .lines()
                .find_map(|line| line.split_once("dst-dates: ").map(|(_, rest)| rest))
                .unwrap_or_else(|| panic!("{zone}: no result\n{stdout}\n{stderr}"));
            assert_eq!(line, expected.join(" | "), "{zone}");
            ran += 1;
        }
        assert!(ran > 0, "no zone had tzdata in /usr/share/zoneinfo");
    }

    /// The child of `local_dates_resolve_across_daylight_saving_changes`,
    /// run with `TZ` set to the zone under test.
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    #[test]
    #[ignore = "run by local_dates_resolve_across_daylight_saving_changes"]
    fn local_dates_across_daylight_saving_changes_child() {
        let Ok(zone) = std::env::var("NSH_DST_DATE_CHILD") else {
            return;
        };
        let fields = match zone.as_str() {
            // Both back to standard time at 03:00 on April 5; Lord Howe
            // (half an hour) also moves forward at 02:00 on October 4.
            "Australia/Sydney" => "[2026, 3, 5]",
            "Australia/Lord_Howe" => "[2026, 3, 5], [2026, 9, 4]",
            // Changes at midnight: 23:00-24:00 on April 4 repeats, and
            // 00:00-01:00 on September 6 is skipped.
            "America/Santiago" => "[2026, 3, 4, 23, 30], [2026, 3, 5], [2026, 8, 6]",
            // 01:30 is skipped on March 29 and repeated on October 25.
            "Europe/London" => "[2026, 2, 29, 1, 30], [2026, 9, 25, 1, 30]",
            other => panic!("unknown zone {other}"),
        };
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
            report([{fields}].map((f) => {{
              const d = new Date(...f);
              return `${{d.toISOString()}} ${{d.getHours()}}:${{d.getMinutes()}}`;
            }}).join(" | "));
            "#
        ))
        .unwrap();
        let reported = reported(&host);
        println!("dst-dates: {}", reported.join(""));
    }

    /// On Windows a local `Date` uses the offset in force at its own instant,
    /// not today's (ECMA-262 `UTC(t)`; the `_WIN32` offset lookup ignored its
    /// instant, #6489). Expected offsets come from
    /// `SystemTimeToTzSpecificLocalTime` for the machine's zone, so this
    /// catches the bug only where the zone observes daylight time; Windows
    /// reads the system zone, so unlike the Unix test above there is no
    /// per-process zone to iterate.
    #[cfg(all(windows, not(target_arch = "wasm32")))]
    #[test]
    fn local_dates_use_offset_at_their_instant_on_windows() {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SystemTimeToTzSpecificLocalTime(
                zone: *const core::ffi::c_void,
                utc: *const SystemTime,
                local: *mut SystemTime,
            ) -> i32;
        }
        // Minutes from local time to UTC at the 15th of `month` in `year`,
        // 16:00 UTC, as JS `getTimezoneOffset` returns it.
        fn expected_offset(year: u16, month: u16) -> i64 {
            let utc = SystemTime {
                year,
                month,
                day: 15,
                hour: 16,
                ..Default::default()
            };
            let mut local = SystemTime::default();
            // SAFETY: `utc` and `local` are valid `SYSTEMTIME` values, and a
            // null zone selects the machine's time zone.
            assert_ne!(
                unsafe { SystemTimeToTzSpecificLocalTime(core::ptr::null(), &utc, &mut local) },
                0
            );
            (15 - local.day as i64) * 1440 + 16 * 60
                - (local.hour as i64 * 60 + local.minute as i64)
        }

        let mut script = String::from(REPORT);
        let mut expected = Vec::new();
        // Both halves of 2026, plus March 2006: US daylight time then began
        // on the first Sunday of April, not the second Sunday of March, so
        // the year's own rules decide it.
        for (year, month) in [(2026, 1), (2026, 4), (2026, 7), (2026, 10), (2006, 3)] {
            let offset = expected_offset(year, month);
            let local_minutes = 16 * 60 - offset;
            let (hour, minute) = (local_minutes.div_euclid(60), local_minutes.rem_euclid(60));
            let js_month = month - 1;
            script.push_str(&format!(
                "report(new Date(Date.UTC({year}, {js_month}, 15, 16)).getTimezoneOffset());\n"
            ));
            script.push_str(&format!(
                "report(new Date({year}, {js_month}, 15, {hour}, {minute}).toISOString());\n"
            ));
            expected.push(offset.to_string());
            expected.push(format!("{year}-{month:02}-15T16:00:00.000Z"));
        }
        let host = Host::new().unwrap();
        host.eval_source(&script).unwrap();
        assert_eq!(reported(&host), expected);
    }

    #[test]
    fn intl_plural_rules_and_traditional_chinese_dates() {
        let host = Host::new().unwrap();
        let mut languages = serde_json::Map::new();
        for lang in ["zh", "ja", "ko", "es", "fr", "de", "pt", "ru", "it", "sv"] {
            let data = nsh_i18n::language_data(lang).unwrap();
            languages.insert(lang.into(), serde_json::from_str(data).unwrap());
        }
        host.cx
            .with(|cx| crate::web::add_languages(cx.as_raw().as_ptr(), languages));
        host.eval_source(&format!(
            r#"{REPORT}
            report([0, 1, 1.5, 2].map((n) => new Intl.PluralRules("en").select(n)).join(","));
            report(new Intl.PluralRules("en", {{ minimumFractionDigits: 1 }}).select(1));
            report([1, 1.5, 2, 2.5, 3, 11, 21, 22, 23].map((n) => new Intl.PluralRules("en", {{ type: "ordinal" }}).select(n)).join(","));
            report([0, 0.5, 1, 1.5, 2, 1000000].map((n) => new Intl.PluralRules("fr").select(n)).join(","));
            report(new Intl.PluralRules("fr", {{ minimumFractionDigits: 1 }}).select(1000000));
            report([0, 0.5, 1, 1.5, 2, 1000000].map((n) => new Intl.PluralRules("pt-BR").select(n)).join(","));
            report([1, 1000000].map((n) => new Intl.PluralRules("es").select(n)).join(","));
            report(new Intl.PluralRules("es", {{ minimumFractionDigits: 1 }}).select(1));
            report(new Intl.PluralRules("it", {{ minimumFractionDigits: 1 }}).select(1));
            report([8, 8.5, 11, 80, 800].map((n) => new Intl.PluralRules("it", {{ type: "ordinal" }}).select(n)).join(","));
            report([1, 2, 11, 12, 21, 22].map((n) => new Intl.PluralRules("sv", {{ type: "ordinal" }}).select(n)).join(","));
            report([0, 1, 2, 5, 11, 21, 1.5].map((n) => new Intl.PluralRules("ru").select(n)).join(","));
            report([NaN, Infinity, -Infinity].map((n) => new Intl.PluralRules("ru").select(n)).join(","));
            report(["zh-CN", "zh-HK", "ja", "ko"].map((l) => new Intl.PluralRules(l).select(1)).join(","));
            report([0, 1, 1.5, 1000000].map((n) => new Intl.PluralRules("pt-PT").select(n)).join(","));
            report([0, 1, 1.5, 1000000].map((n) => new Intl.PluralRules("pt-BR").select(n)).join(","));
            report(new Intl.PluralRules("en", {{ minimumFractionDigits: 1, trailingZeroDisplay: "stripIfInteger" }}).select(1));
            report(new Intl.PluralRules("en", {{ minimumFractionDigits: 1, maximumFractionDigits: 1, trailingZeroDisplay: "stripIfInteger" }}).select(1.001));
            report([1.2, 0.2, -1.2].map((n) => new Intl.PluralRules("en", {{ maximumFractionDigits: 0, roundingMode: "ceil" }}).select(n)).join(","));
            report(new Intl.PluralRules("en", {{ maximumFractionDigits: 0, roundingMode: "floor" }}).select(-1.2));
            report([0.5, 1.5].map((n) => new Intl.PluralRules("en", {{ maximumFractionDigits: 0, roundingMode: "halfEven" }}).select(n)).join(","));
            const opts = new Intl.PluralRules("ru", {{ minimumFractionDigits: 1, roundingMode: "ceil", trailingZeroDisplay: "stripIfInteger" }}).resolvedOptions();
            report(opts.locale + "|" + opts.type + "|" + opts.minimumFractionDigits + "|" + opts.roundingMode + "|" + opts.trailingZeroDisplay + "|" + opts.pluralCategories.join(","));
            const reentrant = new Intl.PluralRules("en");
            report(reentrant.select({{ valueOf() {{ reentrant.select(1); return 2; }} }}));
            try {{ new Intl.PluralRules("en", {{ type: "bogus" }}); }} catch (e) {{ report(e.name); }}
            try {{ new Intl.PluralRules("en", {{ minimumFractionDigits: 4, maximumFractionDigits: 2 }}); }} catch (e) {{ report(e.name); }}
            const at = Date.UTC(2026, 9, 16, 15, 4, 5);
            report(new Intl.DateTimeFormat("zh-TW", {{ timeZone: "UTC", hour: "numeric", hour12: false }}).format(at));
            report(new Intl.DateTimeFormat("zh-HK", {{ timeZone: "UTC", hour: "numeric", hour12: false }}).format(at));
            report(new Intl.DateTimeFormat("zh-CN", {{ timeZone: "UTC", hour: "numeric", hour12: false }}).format(at));
            "#
        ))
        .unwrap();
        assert_eq!(
            reported(&host),
            [
                "other,one,other,other",
                "other",
                "one,other,two,other,few,other,one,two,few",
                "one,one,one,one,other,many",
                "other",
                "one,one,one,one,other,many",
                "one,many",
                "one",
                "other",
                "many,other,many,many,many",
                "one,one,other,other,one,one",
                "many,one,few,many,many,one,other",
                "other,other,other",
                "other,other,other,other",
                "other,one,other,many",
                "one,one,one,many",
                "one",
                "one",
                "other,one,one",
                "other",
                "other,other",
                "ru|cardinal|1|ceil|stripIfInteger|one,few,many,other",
                "other",
                "RangeError",
                "RangeError",
                "15時",
                "15時",
                "15时",
            ]
        );
    }

    #[test]
    fn timers_fire_in_order_and_cancel() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            globalThis.log = [];
            setTimeout(() => log.push("b"), 20);
            setTimeout(() => log.push("a"), 0);
            const c = setTimeout(() => log.push("cancelled"), 10);
            clearTimeout(c);
            Promise.resolve().then(() => log.push("micro"));
            "#,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_millis(30);
        while let Some(next) = host.next_timer() {
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            host.run_timers(Instant::now());
            assert!(Instant::now() < deadline + Duration::from_secs(1));
        }
        host.eval_source(&format!("{REPORT}report(log.join(\",\"));"))
            .unwrap();
        assert_eq!(reported(&host), ["micro,a,b"]);
    }

    /// A frame's callbacks get the time the display frame began, all the
    /// same, however late the engine gets to the frame (#5377).
    #[test]
    fn animation_frames_get_the_frame_time_not_the_run_time() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            globalThis.times = [];
            globalThis.before = performance.now();
            requestAnimationFrame((t) => times.push(t));
            requestAnimationFrame((t) => times.push(t));
            "#,
        )
        .unwrap();
        let frame_began = nsh_core::time::now();
        // The engine thread is busy elsewhere before it handles the frame.
        std::thread::sleep(Duration::from_millis(80));
        host.run_frame_at(frame_began);
        host.eval_source(&format!(
            "{REPORT}const late = performance.now() - times[0];\n\
             report(`${{times.length}} ${{times[0] === times[1]}} ${{times[0] >= before && times[0] <= before + 20}} ${{late >= 70}}`);"
        ))
        .unwrap();
        assert_eq!(reported(&host), ["2 true true true"]);
    }

    #[test]
    fn clearing_ids_that_name_no_timer_is_ignored() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            globalThis.log = [];
            const t = setTimeout(() => log.push("timeout"), 0);
            const i = setInterval(() => { log.push("interval"); clearInterval(i); }, 0);
            const f = requestAnimationFrame(() => log.push("frame"));
            for (const clear of [clearTimeout, clearInterval, cancelAnimationFrame]) {
                clear();
                for (const id of [undefined, null, 0, -1, NaN, Infinity, 1e12, 0.5, 99999, "x", "", {}, [], true, Symbol()])
                    clear(id);
            }
            const gone = setTimeout(() => log.push("cancelled by string"), 0);
            clearTimeout(String(gone));
            const gone2 = setTimeout(() => log.push("cancelled by fraction"), 0);
            clearTimeout(gone2 + 0.7);
            const gone3 = requestAnimationFrame(() => log.push("cancelled frame"));
            cancelAnimationFrame(gone3);
            "#,
        )
        .unwrap();
        host.run_frame();
        while let Some(next) = host.next_timer() {
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            host.run_timers(Instant::now());
        }
        host.eval_source(&format!("{REPORT}report(log.join(\",\"));"))
            .unwrap();
        assert_eq!(reported(&host), ["frame,timeout,interval"]);
    }

    /// A frame callback cancels a later callback of the same frame: it does
    /// not run, as when the cancel comes between frames.
    #[test]
    fn a_frame_callback_cancels_a_later_one_of_the_same_frame() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            globalThis.log = [];
            let later;
            requestAnimationFrame(() => { log.push("first"); cancelAnimationFrame(later); });
            later = requestAnimationFrame(() => log.push("cancelled"));
            requestAnimationFrame(() => log.push("third"));
            "#,
        )
        .unwrap();
        host.run_frame();
        host.eval_source(&format!("{REPORT}report(log.join(\",\"));"))
            .unwrap();
        assert_eq!(reported(&host), ["first,third"]);
    }

    /// The microtasks of a frame callback run before the next callback of
    /// the frame, as the HTML standard's "run the animation frame callbacks"
    /// invokes each callback with a microtask checkpoint after it.
    #[test]
    fn a_frame_callbacks_microtasks_run_before_the_next_callback() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            globalThis.log = [];
            requestAnimationFrame(() => {
                log.push("a");
                queueMicrotask(() => log.push("a-micro"));
                Promise.resolve().then(() => log.push("a-then"));
            });
            requestAnimationFrame(() => {
                log.push("throws");
                queueMicrotask(() => log.push("throws-micro"));
                throw new Error("boom");
            });
            requestAnimationFrame(() => log.push("b"));
            "#,
        )
        .unwrap();
        host.run_frame();
        host.eval_source(&format!("{REPORT}report(log.join(\",\"));"))
            .unwrap();
        assert_eq!(reported(&host), ["a,a-micro,a-then,throws,throws-micro,b"]);
    }

    /// A delay is converted as the web converts it, `undefined` (a debounce
    /// called without its optional wait) being 0.
    #[test]
    fn timer_delays_convert_to_numbers() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            globalThis.log = [];
            const add = (name, delay) => {
                setTimeout((a) => log.push(name + a), delay, "!");
                const i = setInterval(() => { clearInterval(i); log.push(name); }, delay);
            };
            add("undefined", undefined);
            add("null", null);
            add("text", "soon");
            add("string", "20");
            add("object", { valueOf: () => 20 });
            "#,
        )
        .unwrap();
        while let Some(next) = host.next_timer() {
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            host.run_timers(Instant::now());
        }
        host.eval_source(&format!("{REPORT}report(log.join(\",\"));"))
            .unwrap();
        assert_eq!(
            reported(&host),
            ["undefined!,undefined,null!,null,text!,text,string!,string,object!,object"]
        );
    }

    #[test]
    fn large_and_non_finite_timer_delays_do_not_panic() {
        let host = Host::new().unwrap();
        let start = Instant::now();
        host.eval_source(
            r#"
            globalThis.log = [];
            globalThis.huge = [
                setTimeout(() => log.push("huge1"), 1e308),
                setTimeout(() => log.push("huge2"), Number.MAX_VALUE),
                setTimeout(() => log.push("huge3"), 1e22),
                setInterval(() => log.push("huge4"), 1e308),
            ];
            if (!huge.every((id) => id > 0)) throw new Error("expected positive ids");
            "#,
        )
        .unwrap();
        // `1e22` ms fits a `Duration`, and the time it is due fits an `Instant`
        // only where the clock holds one that far: Windows does, Linux and
        // macOS do not. Where it fits, the timer is queued for that time, and
        // cancelled here: the loop below waits for every timer left.
        if let Some(far) = start.checked_add(Duration::from_secs_f64(1e22 / 1000.0)) {
            assert!(host.next_timer().is_some_and(|at| at >= far));
            host.eval_source("clearTimeout(huge[2]);").unwrap();
        }
        // Unrepresentable delays are skipped instead of panicking or waking the loop.
        assert!(host.next_timer().is_none());
        host.eval_source(
            r#"
            setTimeout(() => log.push("nan"), NaN);
            setTimeout(() => log.push("inf"), Infinity);
            setTimeout(() => log.push("ninf"), -Infinity);
            setTimeout(() => log.push("neg"), -5);
            "#,
        )
        .unwrap();
        while let Some(next) = host.next_timer() {
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            host.run_timers(Instant::now());
        }
        host.eval_source(&format!("{REPORT}report(log.join(\",\"));"))
            .unwrap();
        assert_eq!(reported(&host), ["nan,inf,ninf,neg"]);
    }

    #[test]
    fn timers_pass_their_extra_arguments_to_the_callback() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            globalThis.log = [];
            setTimeout((...a) => log.push("timeout:" + a.join("/")), 0, 1, "two", 3);
            setTimeout((...a) => log.push("none:" + a.length), 0);
            let n = 0;
            const i = setInterval((...a) => {
                log.push("interval:" + a.join("/"));
                if (++n == 2) clearInterval(i);
            }, 1, "x", "y");
            "#,
        )
        .unwrap();
        while let Some(next) = host.next_timer() {
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            host.run_timers(Instant::now());
        }
        host.eval_source(&format!("{REPORT}report(log.join(\",\"));"))
            .unwrap();
        assert_eq!(
            reported(&host),
            ["timeout:1/two/3,none:0,interval:x/y,interval:x/y"]
        );
    }

    fn sandboxed(limits: Limits) -> Host {
        Host::with_options(HostOptions {
            limits,
            harden: true,
            ..HostOptions::default()
        })
        .unwrap()
    }

    #[test]
    fn calls_over_budget_are_interrupted_and_the_vm_goes_on() {
        let mut host = sandboxed(Limits {
            call_budget: Duration::from_millis(50),
            ..Limits::default()
        });
        let errors = Rc::new(RefCell::new(Vec::new()));
        let seen = errors.clone();
        host.set_error_handler(Box::new(move |e| seen.borrow_mut().push(e.message.clone())));
        // Views 2 and 4: the first loops when pressed.
        host.eval_source(
            r#"import { element, prop } from "nsh:rt";
            globalThis.views = [true, false].map((loops) => {
                const view = element("view");
                prop(view, "onPress", () => {
                    // try/catch cannot swallow the interrupt.
                    try { if (loops) for (;;) {} } catch (e) {}
                    element("view");
                });
                return view;
            });"#,
        )
        .unwrap();
        ops(&host);
        let start = Instant::now();
        host.dispatch_event(2, EventKind::Press, &EventPayload::None);
        assert!(start.elapsed() < Duration::from_secs(2));
        let errors = errors.borrow().clone();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("budget of 50 ms"), "{}", errors[0]);
        assert!(ops(&host).is_empty());
        // The next call runs normally.
        host.dispatch_event(4, EventKind::Press, &EventPayload::None);
        let created = ops(&host)
            .into_iter()
            .filter(|op| matches!(op, Op::Create { .. }))
            .count();
        assert_eq!(created, 1);
        assert!(host.fatal().is_none());
    }

    /// An interrupt is no failure of the app's: under an `ErrorBoundary` it
    /// is reported as without one, and the children stay.
    #[test]
    fn an_error_boundary_does_not_catch_an_interrupt() {
        let mut host = sandboxed(Limits {
            call_budget: Duration::from_millis(50),
            ..Limits::default()
        });
        let errors = Rc::new(RefCell::new(Vec::new()));
        let seen = errors.clone();
        host.set_error_handler(Box::new(move |e| seen.borrow_mut().push(e.message.clone())));
        host.eval_source(
            r#"import { mount, signal, ErrorBoundary } from "nsh";
            import { component, element, insert, prop, text } from "nsh:rt";
            const n = signal(0);
            const Child = () => {
                const button = (press) => {
                    const v = element("view");
                    prop(v, "onPress", press);
                    return v;
                };
                const all = element("view");
                insert(all, button(() => { for (;;) {} }));
                insert(all, button(() => n.set(1)));
                insert(all, button(() => n.set(2)));
                insert(all, () => {
                    if (n() === 1) for (;;) {}
                    return "n" + n();
                });
                return all;
            };
            mount(() => component(ErrorBoundary, {
                fallback: (e) => text("caught " + e.message),
                get children() { return component(Child, {}); },
            }));"#,
        )
        .unwrap();
        let listening: Vec<_> = ops(&host)
            .into_iter()
            .filter_map(|op| match op {
                Op::Listen { id, .. } => Some(id),
                _ => None,
            })
            .collect();
        let [in_listener, in_binding, goes_on] = listening[..] else {
            panic!("three listeners: {listening:?}");
        };
        let texts = |host: &Host| -> Vec<String> {
            ops(host)
                .into_iter()
                .filter_map(|op| match op {
                    Op::CreateText { text, .. } | Op::SetText { text, .. } => Some(text),
                    _ => None,
                })
                .collect()
        };
        for (nth, id) in [in_listener, in_binding].into_iter().enumerate() {
            host.dispatch_event(id, EventKind::Press, &EventPayload::None);
            assert_eq!(texts(&host), Vec::<String>::new(), "no fallback");
            let errors = errors.borrow();
            assert_eq!(errors.len(), nth + 1, "{errors:?}");
            assert!(errors[nth].contains("budget of 50 ms"), "{}", errors[nth]);
        }
        // The children are still there and follow the next change.
        host.dispatch_event(goes_on, EventKind::Press, &EventPayload::None);
        assert_eq!(texts(&host), ["n2"]);
        assert!(host.fatal().is_none());
    }

    #[test]
    fn a_popped_page_hears_its_interrupted_push_and_closing_transition_across_gc() {
        use nsh_core::navigation::transition_payload;

        let host = Host::with_options(HostOptions {
            ui_sets: vec![nsh_base::registry()],
            ..Default::default()
        })
        .unwrap();
        host.eval_source(
            r#"import { component, text } from "nsh:rt";
            import { mount } from "nsh";
            import { createNavStack, NavPage, NavStack } from "nsh/base";
            const nav = createNavStack(["root", "detail"]);
            globalThis.popDetail = () => nav.pop();
            mount(() => component(NavStack, {
                state: nav,
                children: route => component(NavPage, {
                    onTransitionStart: e => text(route + ":start:" + e.closing),
                    onTransitionEnd: e => text(route + ":end:" + e.closing),
                }),
            }));"#,
        )
        .unwrap();
        let detail = ops(&host)
            .into_iter()
            .rev()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::Screen,
                } => Some(id),
                _ => None,
            })
            .unwrap();
        host.dispatch_event(
            detail,
            EventKind::TransitionStart,
            &transition_payload(false),
        );
        host.eval_source("popDetail();").unwrap();
        host.collect_garbage();
        host.dispatch_event(detail, EventKind::TransitionEnd, &transition_payload(false));
        host.dispatch_event(
            detail,
            EventKind::TransitionStart,
            &transition_payload(true),
        );
        host.collect_garbage();
        for _ in 0..2 {
            host.dispatch_event(detail, EventKind::TransitionEnd, &transition_payload(true));
        }
        assert_eq!(
            reported(&host),
            [
                "detail:start:false",
                "detail:end:false",
                "detail:start:true",
                "detail:end:true",
            ]
        );
    }

    #[test]
    fn an_event_for_a_components_node_never_reaches_the_js_node_below_its_id() {
        // A Rust component's nodes have odd ids; once the component let go
        // of one (a sheet closed), its late `Dismiss` comes to JS. Node 3 is
        // not JS's node 2: a closed sheet's dismissal ran the handler of the
        // page under it and popped that page.
        let host = Host::new().unwrap();
        host.eval_source(
            r#"import { element, prop } from "nsh:rt";
            globalThis.view = element("view");
            prop(globalThis.view, "onPress", () => element("view"));"#,
        )
        .unwrap();
        ops(&host);
        host.dispatch_event(3, EventKind::Press, &EventPayload::None);
        host.dispatch_event(3, EventKind::Dismiss, &EventPayload::None);
        assert!(ops(&host).is_empty());
        // Its own id still reaches it.
        host.dispatch_event(2, EventKind::Press, &EventPayload::None);
        let created = ops(&host)
            .into_iter()
            .filter(|op| matches!(op, Op::Create { .. }))
            .count();
        assert_eq!(created, 1);
    }

    #[test]
    fn an_interrupt_inside_find_keeps_the_elements_alive() {
        // An interrupt inside QuickJS's `find` family must not free the
        // arrays' elements (quickjs-ng #1826), or a later call crashes the
        // VM. `views[0]` and the second, offset run of each method make the
        // interrupt land in the method itself.
        let mut host = sandboxed(Limits {
            call_budget: Duration::ZERO,
            ..Limits::default()
        });
        let errors = Rc::new(RefCell::new(Vec::new()));
        let seen = errors.clone();
        host.set_error_handler(Box::new(move |e| seen.borrow_mut().push(e.message.clone())));
        host.eval_source(
            r#"import { element, prop } from "nsh:rt";
            const methods = ["find", "findIndex", "findLast", "findLastIndex"];
            globalThis.kept = methods.map(() => ({}));
            globalThis.weak = kept.map((element) => new WeakRef(element));
            globalThis.items = kept.map((element) => new Array(100000).fill(element));
            const press = (handler) => {
                const view = element("view");
                prop(view, "onPress", handler);
                return view;
            };
            const nothing = () => {};
            globalThis.views = [press(() => { for (;;) {} })];
            methods.forEach((method, i) => {
                views.push(press(() => items[i][method](() => false)));
                views.push(press(() => (nothing(), items[i][method](() => false))));
            });"#,
        )
        .unwrap();
        ops(&host);
        // Views 2 (the loop), then 4 to 18: two per method.
        for view in (4..=18).step_by(2) {
            host.dispatch_event(2, EventKind::Press, &EventPayload::None);
            host.dispatch_event(view, EventKind::Press, &EventPayload::None);
        }
        let errors = errors.borrow().clone();
        assert_eq!(errors.len(), 16, "{errors:?}");
        assert!(
            errors.iter().all(|e| e.contains("budget of 0 ms")),
            "{errors:?}"
        );
        // The arrays let their elements go; `kept` still holds them.
        host.eval_source("items = null;").unwrap();
        host.collect_garbage();
        host.eval_source(&format!(
            "{REPORT}report(weak.map((w, i) => w.deref() === kept[i]).join());"
        ))
        .unwrap();
        assert_eq!(reported(&host), ["true,true,true,true"]);
        assert!(host.fatal().is_none());
    }

    #[test]
    fn running_out_of_memory_stops_the_vm() {
        let host = sandboxed(Limits {
            memory_bytes: 16 << 20,
            ..Limits::default()
        });
        let err = host
            .eval_source("const keep = []; for (;;) keep.push(new Array(100000).fill(1));")
            .unwrap_err();
        assert!(err.message.contains("limited to 16 MB"), "{}", err.message);
        assert!(host.fatal().is_some());
        // Nothing runs any more.
        assert!(
            host.eval_source(r#"import { element } from "nsh:rt"; element("view");"#)
                .is_err()
        );
        assert!(ops(&host).is_empty());
    }

    #[test]
    fn running_out_of_memory_in_a_timer_stops_the_vm() {
        let mut host = sandboxed(Limits {
            memory_bytes: 16 << 20,
            ..Limits::default()
        });
        let errors = Rc::new(RefCell::new(Vec::new()));
        let seen = errors.clone();
        host.set_error_handler(Box::new(move |e| seen.borrow_mut().push(e.message.clone())));
        // JSON.parse running out throws a null exception, not the usual
        // InternalError.
        host.eval_source(
            r#"const keep = [];
            setTimeout(() => {
                for (let n = 0; ; n++) {
                    const parts = [];
                    for (let i = 0; i < 1000; i++) parts.push(`{"path":"/a/b/c-${n}-${i}","children":[]}`);
                    keep.push(JSON.parse("[" + parts.join(",") + "]"));
                }
            }, 0);"#,
        )
        .unwrap();
        host.run_timers(Instant::now() + Duration::from_millis(1));
        let errors = errors.borrow().clone();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("limited to 16 MB"), "{}", errors[0]);
        assert!(host.fatal().is_some());
    }

    #[test]
    fn running_out_of_memory_stops_the_vm_even_when_caught() {
        let mut host = sandboxed(Limits {
            memory_bytes: 16 << 20,
            ..Limits::default()
        });
        let errors = Rc::new(RefCell::new(Vec::new()));
        let seen = errors.clone();
        host.set_error_handler(Box::new(move |e| seen.borrow_mut().push(e.message.clone())));
        host.eval_source(
            r#"setTimeout(() => {
                try {
                    const keep = [];
                    for (;;) keep.push(new Array(100000).fill(1));
                } catch (e) {}
            }, 0);"#,
        )
        .unwrap();
        host.run_timers(Instant::now() + Duration::from_millis(1));
        let errors = errors.borrow().clone();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].contains("limited to 16 MB") && errors[0].contains("in pages"),
            "{}",
            errors[0]
        );
        assert!(host.fatal().is_some());
    }

    #[test]
    fn too_many_changes_at_once_stop_the_vm() {
        let host = sandboxed(Limits {
            max_op_values: 1000,
            ..Limits::default()
        });
        assert!(
            host.eval_source(
                r#"import { element } from "nsh:rt"; for (let i = 0; i < 2000; i++) element("view");"#
            )
            .is_err()
        );
        assert!(host.fatal().unwrap().contains("more than 1000 changes"));
    }

    #[test]
    fn running_out_of_node_ids_stops_the_vm() {
        let host = sandboxed(Limits::default());
        host.with_raw(|cx| crate::dom::set_next_id(cx, u32::MAX - 3));
        // Two ids are left (MAX - 3, MAX - 1); the third element stops it
        // with an error instead of a panic across the FFI entry point.
        let result = host.eval_source(
            r#"import { element } from "nsh:rt"; for (let i = 0; i < 3; i++) element("view");"#,
        );
        assert!(result.is_err());
        assert!(host.fatal().unwrap().contains("NSH node ids ran out"));
    }

    #[test]
    fn hardened_vms_run_no_code_from_strings() {
        hardened_vm_runs_no_code_from_strings(&sandboxed(Limits::default()));
    }

    fn hardened_vm_runs_no_code_from_strings(host: &Host) {
        host.eval_source(&(REPORT.to_owned()
            + r#"
            const results = [];
            const attempt = (f) => { try { f(); results.push("ran"); } catch (e) { results.push(e.constructor.name); } };
            attempt(() => eval("1"));
            attempt(() => new Function("return 1")());
            attempt(() => (function () {}).constructor("return 1")());
            attempt(() => (async function () {}).constructor("return 1"));
            attempt(() => (function* () {}).constructor("yield 1"));
            attempt(() => { "use strict"; Array.prototype.map = null; });
            attempt(() => { "use strict"; Object.prototype.polluted = 1; });
            // Ordinary code is unaffected.
            class MyError extends Error { constructor() { super("x"); this.name = "MyError"; } }
            attempt(() => { const e = new MyError(); if (e.name !== "MyError") throw new Error(); });
            attempt(() => [1, 2].map((x) => x * 2));
            // Members of the frozen prototypes can still be overridden on
            // other objects (no override mistake), not on the prototypes.
            attempt(() => {
                "use strict";
                function A() {}
                A.prototype = Object.create(Object.prototype);
                A.prototype.constructor = A;
                const o = { toString: undefined };
                o.toString = () => "mine";
                const d = new Date(0);
                d.toJSON = () => "j";
                if (new A().constructor !== A || String(o) !== "mine" || JSON.stringify(d) !== '"j"') throw new Error();
                if (({}).constructor !== Object || [].toString() !== "") throw new Error();
            });
            attempt(() => { "use strict"; Object.prototype.toString = null; });
            // Functions take an own `constructor` (libraries such as axios copy
            // a prototype's members onto a function), while the shared one
            // stays blocked.
            attempt(() => {
                "use strict";
                const f = function () {};
                f.constructor = Object;
                if (f.constructor !== Object || (function () {}).constructor === Object) throw new Error();
            });
            attempt(() => { "use strict"; Function.prototype.constructor = Object; });
            attempt(() => Object.getPrototypeOf(function () {}).constructor("return 1")());
            report(results.join(","));
            "#))
        .unwrap();
        assert_eq!(
            reported(host),
            [
                "ReferenceError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,ran,ran,ran,TypeError,ran,TypeError,TypeError"
            ]
        );
    }

    #[test]
    fn development_vms_keep_eval() {
        let host = Host::new().unwrap();
        host.eval_source(&format!("{REPORT}report(eval(\"1 + 1\"));"))
            .unwrap();
        assert_eq!(reported(&host), ["2"]);
    }

    /// Captures the `js` errors logged on this thread (each test runs on
    /// a thread of its own, its host too).
    mod logs {
        use std::cell::RefCell;

        struct Capture;

        thread_local! {
            static LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        }

        thread_local! {
            static WARNINGS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        }

        /// The reactive graph's debug warnings (`warn_write`).
        fn reactive(metadata: &log::Metadata<'_>) -> bool {
            metadata.target() == "nsh_core::reactive" && metadata.level() == log::Level::Warn
        }

        impl log::Log for Capture {
            fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
                (metadata.target() == "js" && metadata.level() == log::Level::Error)
                    || reactive(metadata)
            }

            fn log(&self, record: &log::Record<'_>) {
                if reactive(record.metadata()) {
                    WARNINGS.with_borrow_mut(|lines| lines.push(record.args().to_string()));
                } else if self.enabled(record.metadata()) {
                    LINES.with_borrow_mut(|lines| lines.push(record.args().to_string()));
                }
            }

            fn flush(&self) {}
        }

        static CAPTURE: Capture = Capture;

        /// Captures from here on (the logger is the process's: installed
        /// once).
        pub(super) fn capture() {
            static INSTALL: std::sync::Once = std::sync::Once::new();
            INSTALL.call_once(|| {
                if log::set_logger(&CAPTURE).is_ok() {
                    log::set_max_level(log::LevelFilter::Warn);
                }
            });
            LINES.with_borrow_mut(Vec::clear);
            WARNINGS.with_borrow_mut(Vec::clear);
        }

        /// The lines logged since the last call.
        pub(super) fn take() -> Vec<String> {
            LINES.with_borrow_mut(std::mem::take)
        }

        /// The reactive graph's warnings logged since the last call.
        #[cfg(debug_assertions)]
        pub(super) fn take_warnings() -> Vec<String> {
            WARNINGS.with_borrow_mut(std::mem::take)
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn async_computeds_starting_a_load_are_no_signal_writes() {
        logs::capture();
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
import {{ computed, effect, signal }} from "nsh";
const id = signal(1);
globalThis.id = id;
const user = computed(async () => `user ${{id()}}`);
effect(() => report(`${{user.state()}} ${{user() ?? "-"}}`));"#
        ))
        .unwrap();
        host.run_jobs();
        host.eval_source("id.set(2);").unwrap();
        host.run_jobs();
        assert_eq!(
            reported(&host),
            [
                "pending -",
                "ready user 1",
                "refreshing user 1",
                "ready user 2"
            ]
        );
        assert_eq!(logs::take_warnings(), Vec::<String>::new());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn resources_made_in_an_effect_under_loading_are_no_signal_writes() {
        logs::capture();
        let host = Host::new().unwrap();
        host.eval_source(&format!(
            r#"{REPORT}
import {{ Loading, computed, effect, resource, signal }} from "nsh";
const id = signal(1);
globalThis.id = id;
const view = Loading({{
  fallback: "loading",
  get children() {{
    effect(() => {{
      const user = computed(async () => `user ${{id()}}`);
      const plain = resource(() => "plain");
      effect(() => report(`${{user() ?? "-"}} ${{plain() ?? "-"}}`));
    }});
    return "loaded";
  }},
}});
effect(() => report(String(view())));"#
        ))
        .unwrap();
        host.run_jobs();
        host.eval_source("id.set(2);").unwrap();
        host.run_jobs();
        let reports = reported(&host);
        assert!(reports.contains(&"user 2 plain".to_string()), "{reports:?}");
        assert_eq!(logs::take_warnings(), Vec::<String>::new());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn signals_written_in_an_effect_are_reported() {
        logs::capture();
        let host = Host::new().unwrap();
        host.eval_source(
            r#"import { computed, effect, linkedSignal, signal } from "nsh";
const source = signal(1);
const copy = signal(0);
// Computeds the write brings up to date are not reported along with it.
const double = computed(() => copy() * 2);
const quadruple = computed(() => double() * 2);
effect(() => quadruple());
effect(() => copy.set(source()));
// A linked signal's `set` is the app's write: still reported.
const picked = linkedSignal(() => source());
effect(() => picked.set(source() + 1));
source.set(2);"#,
        )
        .unwrap();
        let warnings = logs::take_warnings();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings.iter().all(|w| w.contains("written in an effect")),
            "{warnings:?}"
        );
        // Each names the script line that wrote.
        assert!(
            warnings[0].contains(" at <anonymous> (bundle.js:8:"),
            "{warnings:?}"
        );
        assert!(
            warnings[1].contains(" at <anonymous> (bundle.js:11:"),
            "{warnings:?}"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn signals_written_at_one_place_are_reported_once() {
        logs::capture();
        let host = Host::new().unwrap();
        host.eval_source(
            r#"import { effect, signal } from "nsh";
const source = signal(1);
const rows = [signal(0), signal(0), signal(0)];
for (const row of rows) effect(() => row.set(source()));
source.set(2);"#,
        )
        .unwrap();
        let warnings = logs::take_warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }

    /// Lines about unhandled rejections among `lines`.
    fn rejections(lines: &[String]) -> Vec<&String> {
        lines
            .iter()
            .filter(|l| l.contains("unhandled rejection"))
            .collect()
    }

    #[test]
    fn unhandled_rejections_are_logged_once_the_turn_ends() {
        logs::capture();
        let host = Host::new().unwrap();
        host.eval_source(
            r#"function fail() { return Promise.reject(new Error("boom")); }
            fail();
            Promise.reject("plain");"#,
        )
        .unwrap();
        let lines = logs::take();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].starts_with("unhandled rejection: Error: boom")
                && lines[0].contains("at fail"),
            "{}",
            lines[0]
        );
        assert_eq!(lines[1], "unhandled rejection: plain");
        // Reported once: the next turns have nothing left.
        host.run_jobs();
        host.collect_garbage();
        assert!(logs::take().is_empty());
        assert_eq!(host.pending_rejections(), 0);
    }

    #[test]
    fn rejections_handled_in_the_same_turn_are_not_logged() {
        logs::capture();
        let host = Host::new().unwrap();
        host.eval_source(
            r#"// A handler attached later in the same code.
            const p = Promise.reject(new Error("later"));
            const other = 1 + 1;
            p.catch(() => {});
            // One attached by a microtask of the same turn.
            const q = Promise.reject(new Error("micro"));
            Promise.resolve().then(() => Promise.resolve()).then(() => q.catch(() => {}));
            // Handled the usual ways.
            Promise.reject(new Error("caught")).catch(() => {});
            Promise.reject(new Error("then")).then(undefined, () => {});
            Promise.reject(new Error("chain")).then(() => 1).catch(() => {});
            (async () => { try { await Promise.reject(new Error("awaited")); } catch (e) {} })();
            Promise.allSettled([Promise.reject(new Error("settled"))]);"#,
        )
        .unwrap();
        assert_eq!(logs::take(), Vec::<String>::new());
        assert_eq!(host.pending_rejections(), 0);
    }

    #[test]
    fn a_rejection_left_by_a_chain_is_logged_once() {
        logs::capture();
        let host = Host::new().unwrap();
        // The first promise is handled by `then`, which rejects in turn.
        host.eval_source(r#"Promise.reject(new Error("chained")).then(() => 1);"#)
            .unwrap();
        let lines = logs::take();
        assert_eq!(rejections(&lines).len(), 1, "{lines:?}");
        assert!(lines[0].contains("chained"), "{}", lines[0]);
    }

    #[test]
    fn async_functions_that_throw_unawaited_are_logged() {
        logs::capture();
        let host = Host::new().unwrap();
        host.eval_source(
            r#"async function now() { throw new Error("at once"); }
            async function later() { await null; throw new TypeError("after await"); }
            setTimeout(() => { now(); later(); }, 0);"#,
        )
        .unwrap();
        assert!(logs::take().is_empty());
        host.run_timers(Instant::now() + Duration::from_millis(1));
        let lines = logs::take();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].contains("at once") && lines[0].contains("at now"),
            "{}",
            lines[0]
        );
        assert!(lines[1].contains("after await"), "{}", lines[1]);
    }

    #[test]
    fn a_rejection_handled_in_a_later_turn_is_logged_once() {
        logs::capture();
        let host = Host::new().unwrap();
        host.eval_source(
            r#"const p = Promise.reject(new Error("too late"));
            setTimeout(() => p.catch(() => {}), 0);"#,
        )
        .unwrap();
        assert_eq!(rejections(&logs::take()).len(), 1);
        host.run_timers(Instant::now() + Duration::from_millis(1));
        assert!(logs::take().is_empty());
        assert_eq!(host.pending_rejections(), 0);
    }

    #[test]
    fn rejections_go_to_the_handler_not_the_error_handler() {
        logs::capture();
        let mut host = Host::new().unwrap();
        let (errors, rejected) = (
            Rc::new(RefCell::new(Vec::new())),
            Rc::new(RefCell::new(Vec::new())),
        );
        let seen = errors.clone();
        host.set_error_handler(Box::new(move |e| seen.borrow_mut().push(e.message.clone())));
        let seen = rejected.clone();
        host.set_rejection_handler(Box::new(move |e| seen.borrow_mut().push(e.message.clone())));
        host.eval_source(r#"Promise.reject(new Error("to the handler"));"#)
            .unwrap();
        assert!(errors.borrow().is_empty());
        assert_eq!(rejected.borrow().len(), 1);
        assert!(rejected.borrow()[0].starts_with("Error: to the handler"));
        assert!(logs::take().is_empty());
    }

    #[test]
    fn a_failing_bundle_is_not_an_unhandled_rejection() {
        logs::capture();
        let host = Host::new().unwrap();
        let err = host
            .eval_source(r#"throw new Error("top level");"#)
            .unwrap_err();
        assert!(err.message.contains("top level"), "{}", err.message);
        assert!(rejections(&logs::take()).is_empty());
        assert_eq!(host.pending_rejections(), 0);
    }

    #[test]
    fn collecting_gives_back_the_graph_slots_of_a_tree_that_is_gone() {
        let host = Host::new().unwrap();
        let slots = |host: &Host| {
            host.cx.with(|cx| {
                // SAFETY: the host's state; no JS runs meanwhile.
                unsafe { crate::reactive::graph(cx.as_raw().as_ptr()) }.slots()
            })
        };
        host.collect_garbage();
        let (_, before) = slots(&host);
        host.eval_source(
            r#"import { cond } from "nsh:rt";
            import { computed, signal } from "nsh";
            const shown = signal(true);
            const branch = cond(() => shown(), () => {
                for (let i = 0; i < 20000; i++) computed(() => i)();
                return null;
            });
            branch();
            globalThis.hide = () => { shown.set(false); branch(); };"#,
        )
        .unwrap();
        assert!(slots(&host).1 >= before + 20000);
        host.eval_script("hide.js", "hide();").unwrap();
        host.collect_garbage();
        let (_, after) = slots(&host);
        assert!(after < before + 100, "{before} → {after} slots");
    }

    #[test]
    fn many_rejections_leave_nothing_behind() {
        logs::capture();
        let host = Host::new().unwrap();
        host.eval_source(
            r#"globalThis.reject = (n) => {
                for (let i = 0; i < n; i++) {
                    Promise.reject(new Error("unhandled " + i));
                    Promise.reject(new Error("handled " + i)).catch(() => {});
                    (async () => { throw new Error("async " + i); })();
                }
            };
            setTimeout(() => reject(1), 0);"#,
        )
        .unwrap();
        host.run_timers(Instant::now() + Duration::from_millis(1));
        logs::take();
        host.collect_garbage();
        let before = host.object_count();
        host.eval_script(
            "rounds.js",
            "for (let i = 0; i < 20; i++) setTimeout(() => reject(50), 0);",
        )
        .unwrap();
        host.run_timers(Instant::now() + Duration::from_millis(1));
        assert_eq!(rejections(&logs::take()).len(), 20 * 50 * 2);
        assert_eq!(host.pending_rejections(), 0);
        host.collect_garbage();
        // The 3000 promises and their errors are gone.
        assert!(
            host.object_count() < before + 100,
            "{} → {}",
            before,
            host.object_count()
        );
    }

    #[test]
    fn interrupts_and_running_out_of_memory_are_not_rejections() {
        logs::capture();
        let mut host = sandboxed(Limits {
            call_budget: Duration::from_millis(50),
            ..Limits::default()
        });
        let errors = Rc::new(RefCell::new(Vec::new()));
        let seen = errors.clone();
        host.set_error_handler(Box::new(move |e| seen.borrow_mut().push(e.message.clone())));
        host.eval_source(
            r#"setTimeout(async () => { await null; for (;;) {} }, 0);
            setTimeout(async () => { try { for (;;) {} } catch (e) {} }, 0);"#,
        )
        .unwrap();
        host.run_timers(Instant::now() + Duration::from_millis(1));
        assert_eq!(errors.borrow().len(), 2, "{:?}", errors.borrow());
        assert!(
            errors
                .borrow()
                .iter()
                .all(|e| e.contains("budget of 50 ms"))
        );
        assert_eq!(rejections(&logs::take()), Vec::<&String>::new());
        assert_eq!(host.pending_rejections(), 0);

        let mut host = sandboxed(Limits {
            memory_bytes: 16 << 20,
            ..Limits::default()
        });
        let errors = Rc::new(RefCell::new(Vec::new()));
        let seen = errors.clone();
        host.set_error_handler(Box::new(move |e| seen.borrow_mut().push(e.message.clone())));
        host.eval_source(
            r#"setTimeout(async () => {
                const keep = [];
                for (;;) keep.push(new Array(100000).fill(1));
            }, 0);"#,
        )
        .unwrap();
        host.run_timers(Instant::now() + Duration::from_millis(1));
        assert_eq!(errors.borrow().len(), 1, "{:?}", errors.borrow());
        assert!(errors.borrow()[0].contains("limited to 16 MB"));
        assert_eq!(rejections(&logs::take()), Vec::<&String>::new());
    }

    #[test]
    fn dispatch_event_without_handler_allocates_no_payload_objects() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element } from "nsh:rt";
            globalThis.node = element("view");
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let id = ops
            .iter()
            .find_map(|o| match *o {
                Op::Create { id, .. } => Some(id),
                _ => None,
            })
            .unwrap();

        let mouse = EventPayload::Mouse(nsh_core::MouseEvent::new(
            point(px(10.0), px(20.0)),
            point(px(110.0), px(120.0)),
            nsh_core::keymap::Modifiers {
                shift: true,
                ..Default::default()
            },
            Some(nsh_core::MouseButton::Left),
        ));
        let scroll = EventPayload::Scroll(point(px(0.0), px(42.0)));

        let (bytes_before, objs_before) = host.heap_usage();
        for _ in 0..1_000 {
            host.dispatch_event(id, EventKind::MouseMove, &mouse);
            host.dispatch_event(id, EventKind::Scroll, &scroll);
            host.dispatch_event(999_998, EventKind::MouseMove, &mouse);
        }
        let (bytes_after, objs_after) = host.heap_usage();
        assert_eq!(
            objs_after, objs_before,
            "unhandled events must not allocate JS objects"
        );
        assert_eq!(
            bytes_after, bytes_before,
            "unhandled events must not grow the JS heap"
        );

        // Once a handler is attached, the event payload is constructed and delivered.
        host.eval_source(
            r#"
            import { prop } from "nsh:rt";
            globalThis.seen = "";
            prop(globalThis.node, "onMouseMove", (e) => {
                globalThis.seen = `${e.position.x},${e.pagePosition.y},${e.modifiers.shift}`;
            });
            "#,
        )
        .unwrap();
        host.dispatch_event(id, EventKind::MouseMove, &mouse);
        let seen: String = host.cx.with(|cx| cx.eval("globalThis.seen").unwrap());
        assert_eq!(seen, "10,120,true");
    }

    #[test]
    fn payloads_without_their_own_fields_convert_without_an_object() {
        let host = Host::new().unwrap();
        host.cx.with(|cx| {
            let json = |payload: &EventPayload| -> String {
                let value = payload_object(&cx, payload).unwrap();
                cx.globals().set("payload", value).unwrap();
                cx.eval("payload === undefined ? 'undefined' : JSON.stringify(payload)")
                    .unwrap()
            };
            assert_eq!(json(&EventPayload::None), "undefined");
            assert_eq!(json(&EventPayload::Value(PayloadValue::Number(7.5))), "7.5");
            assert_eq!(
                json(&EventPayload::Value(PayloadValue::Str("ok".into()))),
                r#""ok""#
            );
            assert_eq!(
                json(&EventPayload::Map(vec![
                    ("width", PayloadValue::Number(320.0)),
                    ("height", PayloadValue::Number(48.5)),
                    ("label", PayloadValue::Str("x".into())),
                ])),
                r#"{"width":320,"height":48.5,"label":"x"}"#
            );
            assert_eq!(
                json(&EventPayload::Json(
                    serde_json::json!({ "detent": "large", "n": [1, 2] })
                )),
                r#"{"detent":"large","n":[1,2]}"#
            );
            assert_eq!(
                json(&EventPayload::Window(Box::new(
                    nsh_core::desktop::WindowEvent::TitleBar(nsh_core::geometry::Edges::default())
                ))),
                "undefined"
            );
        });
    }

    #[test]
    fn handled_events_get_undefined_json_and_a_nested_content_size() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element, prop } from "nsh:rt";
            const node = element("view");
            globalThis.node = node;
            globalThis.seen = [];
            prop(node, "onFocus", (...args) => {
                globalThis.seen.push(`focus:${args.length}:${typeof args[0]}`);
            });
            prop(node, "onDetentChange", (e) => {
                globalThis.seen.push(`detent:${e.detent}:${e.admin}:${Object.keys(e).sort()}`);
            });
            prop(node, "onContentSizeChange", (e) => {
                globalThis.seen.push(
                    `size:${Object.keys(e)}:${Object.keys(e.size)}:${e.size.width}x${e.size.height}`,
                );
            });
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let id = ops
            .iter()
            .find_map(|o| match *o {
                Op::Create { id, .. } => Some(id),
                _ => None,
            })
            .unwrap();

        host.dispatch_event(id, EventKind::Focus, &EventPayload::None);
        host.dispatch_event(
            id,
            EventKind::DetentChange,
            &EventPayload::Json(serde_json::json!({
                "detent": "large",
                "__proto__": { "admin": true },
            })),
        );
        host.dispatch_event(
            id,
            EventKind::ContentSizeChange,
            &EventPayload::Map(vec![
                ("width", PayloadValue::Number(320.0)),
                ("height", PayloadValue::Number(48.5)),
            ]),
        );
        let seen: String = host
            .cx
            .with(|cx| cx.eval("globalThis.seen.join('|')").unwrap());
        assert_eq!(
            seen,
            "focus:1:undefined|detent:large:undefined:__proto__,detent|size:size:width,height:320x48.5"
        );
    }

    #[test]
    fn composition_change_exposes_only_composing_and_text() {
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element, prop } from "nsh:rt";
            const node = element("input");
            globalThis.node = node;
            globalThis.seen = [];
            prop(node, "onCompositionChange", (e) => {
                globalThis.seen.push(JSON.stringify(e));
            });
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let id = ops
            .iter()
            .find_map(|o| match *o {
                Op::Create { id, .. } => Some(id),
                _ => None,
            })
            .unwrap();

        host.dispatch_event(
            id,
            EventKind::CompositionChange,
            &EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(true)),
                ("text", PayloadValue::Str("a".into())),
                ("start", PayloadValue::Number(0.0)),
            ]),
        );
        host.dispatch_event(
            id,
            EventKind::CompositionChange,
            &EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(false)),
                ("text", PayloadValue::Str(String::new())),
            ]),
        );
        let seen: String = host
            .cx
            .with(|cx| cx.eval("globalThis.seen.join('|')").unwrap());
        assert_eq!(
            seen,
            r#"{"composing":true,"text":"a"}|{"composing":false,"text":""}"#
        );
    }

    /// A failure after `state::install` (here, stack overflow during post-state
    /// JS initialization such as LLRT standard globals / hardening) must
    /// uninstall the context state and return the original `JsError` without
    /// aborting inside `JS_FreeRuntime`.
    #[test]
    fn with_options_cleans_up_when_init_hits_stack_limit() {
        let err = Host::with_options(HostOptions {
            limits: Limits {
                stack_bytes: 1,
                ..Limits::default()
            },
            harden: true,
            ..HostOptions::default()
        })
        .err()
        .expect("tiny stack limit should fail after state::install");
        assert!(
            !err.message.contains("uninitialized"),
            "unexpected uninitialized error: {}",
            err.message
        );
        assert!(
            err.message.contains("stack"),
            "expected stack overflow error, got: {}",
            err.message
        );
    }

    /// Sampling the heap limit across every initialization step (`Context::full`,
    /// `state::install`, host globals, `standard::install`, manual clock, and
    /// hardening) must always return a real allocation error cleanly rather than
    /// aborting inside QuickJS, until enough memory is available for a working
    /// host.
    #[test]
    fn with_options_cleans_up_on_oom_across_init() {
        let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let _guard = clock.enter();
        let mut saw_err = false;
        let mut succeeded = false;
        for kib in 64..=2048 {
            let options = HostOptions {
                limits: Limits {
                    memory_bytes: kib * 1024,
                    ..Limits::default()
                },
                harden: true,
                ..HostOptions::default()
            };
            match Host::with_options(options) {
                Ok(host) => {
                    assert!(!host.has_exception());
                    succeeded = true;
                    break;
                }
                Err(err) => {
                    saw_err = true;
                    assert!(
                        !err.message.is_empty() && !err.message.contains("uninitialized"),
                        "misleading error at {kib} KiB: {}",
                        err.message
                    );
                    let msg = err.message.to_ascii_lowercase();
                    assert!(
                        err.null || msg.contains("memory") || msg.contains("allocation"),
                        "expected allocation/OOM error at {kib} KiB, got: {}",
                        err.message
                    );
                }
            }
        }
        assert!(saw_err, "expected at least one OOM failure during sweep");
        assert!(succeeded, "expected Host::with_options to succeed by 2 MiB");

        // Follow-up sanity check on a separate roomy host: thread-local state
        // and runtime teardown must remain clean after repeated init failures.
        let roomy = Host::with_options(HostOptions {
            harden: true,
            ..HostOptions::default()
        })
        .unwrap();
        assert!(!roomy.has_exception());
        let ok: bool = roomy.cx.with(|cx| cx.eval("true").unwrap());
        assert!(ok);
    }

    /// Micro-benchmark for handled events whose payload is no object of its
    /// own fields, or a size map nested in one (`cargo test --release -p nsh-js
    /// --lib bench_handled_event_payloads -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn bench_handled_event_payloads() {
        use std::time::Instant;

        const N: usize = 100_000;
        const WARM: usize = 1_000;
        let host = Host::new().unwrap();
        host.eval_source(
            r#"
            import { element, prop } from "nsh:rt";
            const node = element("view");
            globalThis.node = node;
            globalThis.count = 0;
            const count = () => {
                globalThis.count += 1;
            };
            for (const name of ["onFocus", "onDetentChange", "onContentSizeChange"]) {
                prop(node, name, count);
            }
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let id = ops
            .iter()
            .find_map(|o| match *o {
                Op::Create { id, .. } => Some(id),
                _ => None,
            })
            .unwrap();

        let none = EventPayload::None;
        let json = EventPayload::Json(serde_json::json!({ "detent": "large" }));
        let size = EventPayload::Map(vec![
            ("width", PayloadValue::Number(320.0)),
            ("height", PayloadValue::Number(48.5)),
        ]);
        let cases = [
            ("focus (none)", EventKind::Focus, &none),
            ("detentChange (json)", EventKind::DetentChange, &json),
            (
                "contentSizeChange (map)",
                EventKind::ContentSizeChange,
                &size,
            ),
        ];
        for (name, kind, payload) in cases {
            for _ in 0..WARM {
                host.dispatch_event(id, kind, payload);
            }
            let t0 = Instant::now();
            for _ in 0..N {
                host.dispatch_event(id, kind, payload);
            }
            let ns = t0.elapsed().as_nanos() as f64 / N as f64;
            println!("{N} handled {name}: {ns:.1} ns/event");
        }
        let count: f64 = host.cx.with(|cx| cx.eval("globalThis.count").unwrap());
        assert_eq!(count, (cases.len() * (N + WARM)) as f64);
    }
}
