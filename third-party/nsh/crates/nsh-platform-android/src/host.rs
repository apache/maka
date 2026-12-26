//! The native peer of one `NshView`: runs the engine, hands commits to the
//! UI thread and owns the UI-thread animator. Every `Native.java` method is
//! exported here.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use jni::{
    JNIEnv,
    objects::{
        GlobalRef, JByteArray, JClass, JFloatArray, JIntArray, JObject, JObjectArray, JString,
        JValue,
    },
    signature::{Primitive, ReturnType},
    sys::{jboolean, jfloat, jfloatArray, jint, jlong},
};
use nsh_core::{
    EventKind, EventPayload, ImageData, MountBatch, MountItem, NodeId, PayloadValue, Points, Size,
    canvas::render::RenderFailure,
    geometry::{DevicePixels, point, px, size},
    platform::{Network, NetworkKind},
};
use nsh_engine::{
    App, AppError, AppErrorKind, Assets, Bundle, ColorScheme, DatePattern, Edges, Engine,
    EngineConfig, EngineControl, Environment, HourCycle, Idiom, Languages, Lifecycle, Locale,
    LocaleSettings, MountSink, Policy, Root, TimeZone,
};

use crate::{
    animation::UiAnimation,
    encode::{self, Obj},
    java::{java, with_env},
    text::{AndroidTextEngine, Density},
};

pub(crate) struct Host {
    /// The `NshView`.
    pub(crate) view: GlobalRef,
    density: Density,
    trace: bool,
    engine: Mutex<Option<Engine>>,
    /// Fences WebView completions from engines replaced on this surface.
    web_generation: AtomicU64,
    /// The running engine's control, for answers the sink gives itself
    /// (never locked while an engine stops, unlike `engine`).
    answers: Mutex<Option<EngineControl>>,
    /// The app, waiting for the first non-empty size.
    pending: Mutex<Option<App>>,
    viewport: Mutex<Size<Points>>,
    environment: Mutex<Environment>,
    /// Animation items of submitted batches, by batch number, applied on the
    /// UI thread once Java has applied that batch.
    animation_queue: Mutex<VecDeque<(u64, Vec<MountItem>)>>,
    /// The pixel buffers whose last source went as batches were submitted,
    /// by batch number: their bitmaps leave the decoded image cache on the
    /// UI thread once Java has applied that batch, after the last view that
    /// showed them let go ([`crate::image_cache::forget_pixels`]).
    gone_pixels: Mutex<VecDeque<(u64, Vec<Arc<str>>)>>,
    /// Functions the app runs on the UI thread
    /// ([`MountSink::run_on_main_thread`]), until Java's post runs them.
    main_thread_tasks: Mutex<VecDeque<nsh_engine::MainThreadTask>>,
    seq: AtomicU64,
    ui: Mutex<UiAnimation>,
    /// The GPU views mounted so far, on the engine thread: their props go
    /// to the UI thread's renderers (`encode::encode`, [`crate::gpu`]).
    gpu_views: Mutex<rustc_hash::FxHashSet<nsh_core::NodeId>>,
    epoch: Instant,
    /// What the embedding app grants loaded apps at most
    /// (`NshView.setGrantedCapabilities`).
    granted: Mutex<Option<nsh_engine::Capabilities>>,
    /// The VM limits of loaded apps (`NshView.setLimits`).
    limits: Mutex<nsh_engine::Limits>,
    /// Whether scroll views make their content's native views only near
    /// their viewport (`NshView.setContentCulling`, on by default).
    content_culling: AtomicBool,
    /// The embedding app's runtime for apps loaded from now on.
    runtime: Mutex<Option<tokio::runtime::Handle>>,
    /// Where loaded apps keep their data, each in a directory named by its
    /// id ([`EngineConfig::support_dir`]): `nsh` in the files directory.
    pub(crate) support_dir: Option<std::path::PathBuf>,
    /// The directory loaded apps keep their storage in, overriding their own
    /// (`NshView.setStorageDirectory`); `None`: theirs.
    storage: Mutex<Option<std::path::PathBuf>>,
    /// What the running app may reach (web view navigations check it).
    access: Mutex<Arc<nsh_engine::Access>>,
    /// The embedding app's theme overrides (`NshView.setThemeOverrides`).
    host_tokens: Mutex<Option<nsh_engine::Tokens>>,
    /// What the system handed the app before an engine started: the links
    /// it opened it with (`NshView.openUrl`, the app's address when its
    /// code first runs) and the text another app shared to it
    /// (`Application.on("openText")`). The next engine applies them before
    /// the app's code first runs.
    early_events: Mutex<Vec<(EventKind, EventPayload)>>,
    /// Font files the embedding app registers (`NshView.registerFont`),
    /// applied to the running app and to every app loaded later.
    fonts: Mutex<Vec<Vec<u8>>>,
    /// The bytes of the in-memory images (`data:` URIs, blobs, pixel
    /// buffers) the app shows, by URI, for `Images.java`
    /// (`Native.imageBytes`, `Native.pixels`).
    inline_images: Mutex<InlineSources>,
    /// The current engine's mount rewrite (`nsh_core::flatten`): which nodes
    /// have no `View`, for lookups by node id outside batches.
    pub(crate) flattener: Arc<Mutex<nsh_core::flatten::Flattener>>,
    /// Where loaded apps keep their caches (`NshView.setCacheOptions`).
    cache: Mutex<nsh_engine::CacheOptions>,
    /// What [`nsh_engine::CacheLocation::System`] is here: `nsh` in the
    /// Context's cache directory (only the platform knows it).
    system_cache_dir: Option<std::path::PathBuf>,
    /// The running app's disk cache of downloaded images, for
    /// `Images.java` (`Native.imageCacheLookup` / `imageCacheComplete`).
    image_cache: Mutex<Option<nsh_core::image::DiskCache>>,
    /// The embedding app's channel with the apps (`nsh/host`; Java
    /// `NshView.setParams`, `send`, `handle`).
    host: nsh_engine::HostChannel,
    /// Per-surface Rust native components (`#[native_components(android)]`).
    pub(crate) components: Mutex<crate::component::HostComponents>,
    /// The app's keyboard shortcuts, and the keys consumed by them or by
    /// a capture rule, matched on the UI thread.
    pub(crate) keymap: Mutex<crate::keymap::KeymapState>,
    /// The view a mouse wheel's notches stay on while they keep coming.
    wheel: Mutex<nsh_core::input::WheelLatch<NodeId>>,
    /// The performance monitor while it runs (`Native.perfMonitor`), used
    /// on the UI thread; each engine started meanwhile records its commits
    /// in it.
    fps: Mutex<Option<crate::fps::Fps>>,
    plugin_children: Mutex<rustc_hash::FxHashMap<NodeId, Arc<Host>>>,
    plugin_error_target: Mutex<Option<(EngineControl, NodeId)>>,
    #[cfg(feature = "dev")]
    pub(crate) dev: Mutex<Option<crate::dev::DevSession>>,
    /// A test session's model of the app (`nsh test --target android`):
    /// every batch and error goes to it.
    #[cfg(feature = "dev")]
    pub(crate) test_model: Mutex<Option<Arc<nsh_testing::agent::Model>>>,
}

impl Host {
    /// The display's density: pixels per point.
    pub(crate) fn density(&self) -> f32 {
        self.density.get()
    }

    /// The channel with the apps this surface runs.
    pub(crate) fn channel(&self) -> nsh_engine::HostChannel {
        self.host.clone()
    }

    /// Whether the native animation graph runs an animation that ends by
    /// itself (not one looping forever, which no test step waits for).
    #[cfg(feature = "dev")]
    pub(crate) fn animating(&self) -> bool {
        self.ui.lock().is_ok_and(|ui| ui.finishing())
    }

    pub(crate) fn control(&self) -> Option<EngineControl> {
        self.engine.lock().ok()?.as_ref().map(Engine::control)
    }

    /// The running performance monitor's readings, for an engine starting.
    fn perf_monitor(&self) -> Option<Arc<nsh_engine::perf::PerfMonitor>> {
        let fps = self.fps.lock().unwrap_or_else(|e| e.into_inner());
        fps.as_ref().map(|fps| fps.monitor.clone())
    }

    /// The user gave the surface input with `modality` (a finger, a mouse
    /// or a hardware key going down): told before it acts, so the focus
    /// it moves shows or not (`focus-visible:`).
    pub(crate) fn input_with(&self, modality: nsh_core::platform::InputModality) {
        if let Some(control) = self.control() {
            control.set_input_modality(modality);
        }
    }

    /// Hands event `kind` of node `id` to the running app.
    pub(crate) fn dispatch(&self, id: NodeId, kind: EventKind, payload: EventPayload) {
        if let Some(control) = self.control() {
            control.dispatch_event(id, kind, payload);
        }
    }

    /// The VM limits of the apps loaded from now on.
    pub(crate) fn set_limits(&self, limits: nsh_engine::Limits) {
        *self.limits.lock().expect("limits") = limits;
    }

    /// Turns content culling on or off for the running app and the apps
    /// loaded from now on.
    pub(crate) fn set_content_culling(&self, enabled: bool) {
        self.content_culling.store(enabled, Ordering::Relaxed);
        if let Some(control) = self.control() {
            control.set_content_culling(enabled);
        }
    }

    /// The embedding app's theme overrides (`None`: the app's own theme):
    /// sent to the running app at once, and to every app loaded later
    /// before its first frame.
    pub(crate) fn set_host_tokens(&self, tokens: Option<nsh_engine::Tokens>) {
        *self.host_tokens.lock().expect("tokens") = tokens.clone();
        if let Some(control) = self.control() {
            control.set_tokens(tokens.clone());
        }
        let children: Vec<Arc<Host>> = self
            .plugin_children
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for child in children {
            child.set_host_tokens(tokens.clone());
        }
    }

    pub(crate) fn set_host_tokens_from_parent(&self, tokens: Option<nsh_engine::Tokens>) {
        *self.host_tokens.lock().expect("tokens") = tokens;
    }

    pub(crate) fn current_host_tokens(&self) -> Option<nsh_engine::Tokens> {
        self.host_tokens.lock().expect("tokens").clone()
    }

    pub(crate) fn current_environment(&self) -> Environment {
        *self.environment.lock().expect("environment")
    }

    pub(crate) fn set_viewport_and_environment(&self, size: Size<Points>, env: Environment) {
        *self.viewport.lock().expect("viewport") = size;
        *self.environment.lock().expect("environment") = env;
    }

    pub(crate) fn resize_plugin(&self, size: Size<Points>, env: Environment) {
        *self.viewport.lock().expect("viewport") = size;
        *self.environment.lock().expect("environment") = env;
        if let Some(control) = self.control() {
            control.resize(size);
            control.set_environment(env);
        }
    }

    pub(crate) fn set_plugin_error_target(&self, target: Option<(EngineControl, NodeId)>) {
        *self
            .plugin_error_target
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = target;
    }

    pub(crate) fn register_plugin_child(&self, id: NodeId, child: Arc<Host>) {
        self.plugin_children
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, child);
    }

    pub(crate) fn unregister_plugin_child(&self, id: NodeId) {
        self.plugin_children
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }

    pub(crate) fn stop(self: &Arc<Self>) {
        *self.answers.lock().expect("answers") = None;
        let old = self.engine.lock().expect("engine").take();
        if let Some(old) = old {
            drop(old);
            self.app_stopped();
        }
        *self.animation_queue.lock().expect("queue") = VecDeque::new();
        self.keymap
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.ui.lock().expect("ui").reset();
        self.gpu_views
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.components
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_app_state();
    }

    pub(crate) fn load_with_config(self: &Arc<Self>, config: EngineConfig) {
        *self.access.lock().expect("access") = Arc::new(
            Policy {
                granted: Some(nsh_engine::Capabilities::default()),
                ..Policy::default()
            }
            .access(),
        );
        self.stop();
        *self.flattener.lock().unwrap_or_else(|e| e.into_inner()) = Default::default();
        let web_generation = self.web_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let density = self.density.clone();
        let tokens = self.host_tokens.lock().expect("tokens").clone();
        let fonts = self.fonts.lock().expect("fonts").clone();
        let sink = Sink(self.clone(), web_generation);
        let setup = move |control: &EngineControl| {
            if tokens.is_some() {
                control.set_tokens(tokens);
            }
            for font in fonts {
                control.register_font(font);
            }
        };
        match Engine::start_with(
            config,
            move || AndroidTextEngine::new(density.clone()),
            sink,
            setup,
        ) {
            Ok(engine) => {
                *self.image_cache.lock().expect("image cache") = engine.image_cache();
                *self.answers.lock().expect("answers") = Some(engine.control());
                *self.engine.lock().expect("engine") = Some(engine);
            }
            Err(err) => {
                let message = format!("failed to start the plugin engine: {err}");
                log::error!("{message}");
                if let Some((control, id)) = self
                    .plugin_error_target
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                {
                    control.dispatch_event(id, EventKind::Error, EventPayload::Error { message });
                }
            }
        }
    }

    /// Registers a font file (TrueType, OpenType, WOFF or WOFF2) for the
    /// running app and every app loaded later. The family name is the one
    /// in the file.
    fn register_font(&self, data: Vec<u8>) -> Result<(), String> {
        nsh_core::font_family(&data)?;
        let mut fonts = self.fonts.lock().expect("fonts");
        if !nsh_core::keep_font(&mut fonts, &data) {
            return Ok(());
        }
        if let Some(control) = self.control() {
            control.register_font(data);
        }
        Ok(())
    }

    /// Runs `app`, replacing the running app.
    pub(crate) fn load(self: &Arc<Self>, app: impl Into<App>) {
        let mut app = app.into();
        let access = match &mut app {
            App::Js(bundle) => {
                if let Some(granted) = self.granted.lock().expect("granted").clone() {
                    bundle.policy.granted = Some(granted);
                }
                bundle.policy.access()
            }
            // Native code reaches what the platform allows.
            App::Rust(_) => Policy::default().access(),
        };
        *self.access.lock().expect("access") = Arc::new(access);
        let viewport = *self.viewport.lock().expect("viewport");
        if viewport.width <= px(0.0) || viewport.height <= px(0.0) {
            *self.pending.lock().expect("pending") = Some(app);
            return;
        }
        // Stop the old engine first: its batches must not reach the new app.
        *self.answers.lock().expect("answers") = None;
        let (old, web_generation) = {
            let mut engine = self.engine.lock().expect("engine");
            let generation = self.web_generation.fetch_add(1, Ordering::Relaxed) + 1;
            (engine.take(), generation)
        };
        if let Some(old) = old {
            drop(old);
            // No `Delete` follows for its views: its native components
            // are told here (`NshComponent.destroy`).
            self.app_stopped();
        }
        *self.animation_queue.lock().expect("queue") = VecDeque::new();
        self.keymap
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.ui.lock().expect("ui").reset();
        self.gpu_views
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.components
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_app_state();
        let mut cache = self.cache.lock().expect("cache options").clone();
        if cache.location == nsh_engine::CacheLocation::System {
            cache.location = match &self.system_cache_dir {
                Some(dir) => nsh_engine::CacheLocation::Dir(dir.clone()),
                None => nsh_engine::CacheLocation::Off,
            };
        }
        #[allow(unused_mut)]
        let mut config = EngineConfig {
            app,
            viewport,
            trace: self.trace,
            content_culling: self.content_culling.load(Ordering::Relaxed),
            network: Some(crate::net::network()),
            websocket: None,
            refuse_connections: None,
            filesystem: None,
            assets: Some(Arc::new(ViewAssets(self.clone()))),
            chunk_loader: None,
            environment: *self.environment.lock().expect("environment"),
            // Android's toolbar is 56dp; it has no large titles.
            header_heights: (nsh_core::Points(56.0), nsh_core::Points(56.0)),
            limits: *self.limits.lock().expect("limits"),
            ui_sets: crate::ui_sets(),
            runtime: self.runtime.lock().expect("runtime").clone(),
            support_dir: self.support_dir.clone(),
            data_dir: None,
            cache,
            storage: self.storage.lock().expect("storage").as_ref().map(|dir| {
                nsh_engine::FileStorage::open(dir) as Arc<dyn nsh_engine::StorageBackend>
            }),
            clock: Default::default(),
            context: Default::default(),
            pinned: Default::default(),
            clipboard: None,
            host: self.host.clone(),
            picker: None,
            audio: None,
            windows: None,
            login_item: None,
        };
        let density = self.density.clone();
        // A new core numbers its nodes afresh.
        *self.flattener.lock().unwrap_or_else(|e| e.into_inner()) = Default::default();
        let sink = Sink(self.clone(), web_generation);
        // A test session's app: the test's storage, network and trace.
        #[cfg(feature = "dev")]
        if let Some(model) = &*self.test_model.lock().unwrap_or_else(|e| e.into_inner()) {
            model.set_up_engine(&mut config);
        }
        // The embedding app's theme overrides are in the first frame, and
        // the links that came before are the app's address when its code
        // first runs.
        let tokens = self.host_tokens.lock().expect("tokens").clone();
        let early = std::mem::take(&mut *self.early_events.lock().expect("early events"));
        let fonts = self.fonts.lock().expect("fonts").clone();
        let monitor = self.perf_monitor();
        let components_host = Arc::clone(self);
        let setup = move |control: &EngineControl| {
            components_host
                .components
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_control(control.clone());
            if tokens.is_some() {
                control.set_tokens(tokens);
            }
            for font in fonts {
                control.register_font(font);
            }
            if monitor.is_some() {
                control.set_perf_monitor(monitor);
            }
            for (kind, payload) in early {
                control.dispatch_event(nsh_core::ROOT_ID, kind, payload);
            }
        };
        match Engine::start_with(
            config,
            move || AndroidTextEngine::new(density.clone()),
            sink,
            setup,
        ) {
            Ok(engine) => {
                // The app's downloaded images go through its disk cache.
                *self.image_cache.lock().expect("image cache") = engine.image_cache();
                // The test moves its clock through the engine.
                #[cfg(feature = "dev")]
                if let Some(model) = &*self.test_model.lock().unwrap_or_else(|e| e.into_inner()) {
                    model.engine_started(engine.control());
                }
                *self.answers.lock().expect("answers") = Some(engine.control());
                *self.engine.lock().expect("engine") = Some(engine);
            }
            Err(err) => {
                let message = format!("failed to start the engine: {err}");
                log::error!("{message}");
                with_env(|env| {
                    let message = env.new_string(&message)?;
                    env.call_method(
                        self.view.as_obj(),
                        "engineFailed",
                        "(Ljava/lang/String;)V",
                        &[JValue::Object(&message)],
                    )
                    .map(drop)
                });
            }
        }
    }

    /// Applies a development update to the running app; false when no app
    /// runs yet.
    #[cfg(feature = "dev")]
    pub(crate) fn hot_update(&self, update: nsh_engine::HotUpdate) -> bool {
        match self.control() {
            Some(control) => {
                control.hot_update(update);
                true
            }
            None => false,
        }
    }

    /// Tells Java the running app stopped for another one.
    fn app_stopped(&self) {
        with_env(|env| {
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_method_unchecked(
                    self.view.as_obj(),
                    java().view_app_stopped,
                    ReturnType::Primitive(Primitive::Void),
                    &[],
                )
            }
            .map(|_| ())
        });
    }

    fn report(&self, error: &AppError) {
        with_env(|env| {
            let message = env.new_string(&error.message)?;
            let stack = match &error.stack {
                Some(stack) => JObject::from(env.new_string(stack)?),
                None => JObject::null(),
            };
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_method_unchecked(
                    self.view.as_obj(),
                    java().view_report_error,
                    ReturnType::Primitive(Primitive::Void),
                    &[
                        JValue::Int(app_error_kind(error)).as_jni(),
                        JValue::Object(&message).as_jni(),
                        JValue::Object(&stack).as_jni(),
                    ],
                )
            }
            .map(|_| ())
        });
    }

    #[cfg(feature = "dev")]
    pub(crate) fn dev_status(&self, status: Option<&str>) {
        with_env(|env| {
            let status = match status {
                Some(s) => JObject::from(env.new_string(s)?),
                None => JObject::null(),
            };
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_method_unchecked(
                    self.view.as_obj(),
                    java().view_dev_status,
                    ReturnType::Primitive(Primitive::Void),
                    &[JValue::Object(&status).as_jni()],
                )
            }
            .map(|_| ())
        });
    }

    /// Shows (or with `None`, hides) the development error screen; `prose`
    /// wraps the message, otherwise its lines are kept (code frames, stack
    /// traces) and it scrolls sideways.
    #[cfg(feature = "dev")]
    pub(crate) fn dev_error(&self, error: Option<(&str, &str)>, prose: bool) {
        with_env(|env| {
            let (title, message) = match error {
                Some((t, m)) => (
                    JObject::from(env.new_string(t)?),
                    JObject::from(env.new_string(m)?),
                ),
                None => (JObject::null(), JObject::null()),
            };
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_method_unchecked(
                    self.view.as_obj(),
                    java().view_dev_error,
                    ReturnType::Primitive(Primitive::Void),
                    &[
                        JValue::Object(&title).as_jni(),
                        JValue::Object(&message).as_jni(),
                        JValue::Bool(prose.into()).as_jni(),
                    ],
                )
            }
            .map(|_| ())
        });
    }
}

/// The in-memory images the app shows, by URI.
#[derive(Default)]
struct InlineSources {
    images: nsh_core::image::InlineImages,
    /// Which of them are pixel buffers: a pixel buffer's URI is its own and
    /// never comes back, so its bitmaps go when it does.
    pixels: rustc_hash::FxHashSet<Arc<str>>,
}

/// The images `item` shows.
fn image_sources(item: &MountItem) -> impl Iterator<Item = &nsh_core::ImageSource> {
    use nsh_core::{Command, notifications::NotificationCommand};
    let (first, second) = match item {
        MountItem::Image {
            source, options, ..
        } => (source.as_ref(), options.placeholder.as_ref()),
        MountItem::Command {
            command: Command::Notification(NotificationCommand::Show { notification, .. }),
            ..
        } => (notification.icon.as_ref(), None),
        _ => (None, None),
    };
    first.into_iter().chain(second)
}

/// Makes the bytes of the in-memory images `batch` shows (`data:` URIs,
/// blobs, pixel buffers) reachable by their URI for `Images.java`, and
/// forgets those no view's source holds any more: returns the pixel buffers
/// among them.
fn register_inline_images(host: &Host, batch: &MountBatch) -> Vec<Arc<str>> {
    let mut inline = None;
    for item in &batch.items {
        for source in image_sources(item) {
            let Some(data) = &source.data else { continue };
            let inline =
                inline.get_or_insert_with(|| host.inline_images.lock().expect("inline images"));
            if inline.images.register(source) && data.rgba().is_some() {
                inline.pixels.insert(source.uri.clone());
            }
        }
    }
    let Some(mut inline) = inline else {
        return Vec::new();
    };
    let InlineSources { images, pixels } = &mut *inline;
    images
        .prune()
        .into_iter()
        .filter(|uri| pixels.remove(uri))
        .collect()
}

/// Hands commits to the UI thread: one `NshView.submit(bytes, objects, seq)`
/// call per batch. Layout-only nodes get no `View` (`nsh_core::flatten`):
/// the batch is rewritten after the test model saw the logical tree.
struct Sink(Arc<Host>, u64);

impl MountSink for Sink {
    fn submit(&self, mut batch: MountBatch) {
        let host = &self.0;
        #[cfg(feature = "dev")]
        if let Some(model) = &*host.test_model.lock().unwrap_or_else(|e| e.into_inner()) {
            model.apply(&batch);
        }
        host.flattener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .rewrite(&mut batch);
        let gone_pixels = register_inline_images(host, &batch);
        let seq = host.seq.fetch_add(1, Ordering::Relaxed) + 1;
        if !gone_pixels.is_empty() {
            host.gone_pixels
                .lock()
                .expect("gone pixels")
                .push_back((seq, gone_pixels));
        }
        crate::component::extract_batch_steps(host, seq, &mut batch);
        let mut encoded = {
            let mut gpu_views = host.gpu_views.lock().unwrap_or_else(|e| e.into_inner());
            encode::encode(batch, self.1, &mut gpu_views)
        };
        if let Some(keymap) = encoded.keymap.take() {
            host.keymap
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set(keymap);
        }
        if !encoded.animation.is_empty() {
            host.animation_queue
                .lock()
                .expect("queue")
                .push_back((seq, encoded.animation));
        }
        with_env(|env| {
            let bytes = env.byte_array_from_slice(&encoded.bytes)?;
            let objects = env.new_object_array(
                encoded.objects.len() as i32,
                "java/lang/Object",
                JObject::null(),
            )?;
            for (i, obj) in encoded.objects.iter().enumerate() {
                match obj {
                    Obj::Str(s) => {
                        let s = env.new_string(s)?;
                        env.set_object_array_element(&objects, i as i32, s)?;
                    }
                    Obj::Bytes(bytes) => {
                        let array = env.byte_array_from_slice(bytes.bytes())?;
                        env.set_object_array_element(&objects, i as i32, array)?;
                    }
                    Obj::RawBytes(bytes) => {
                        let array = env.byte_array_from_slice(bytes)?;
                        env.set_object_array_element(&objects, i as i32, array)?;
                    }
                    Obj::Layout(layout) => {
                        env.set_object_array_element(&objects, i as i32, layout.as_obj())?;
                    }
                }
            }
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_method_unchecked(
                    host.view.as_obj(),
                    java().view_submit,
                    ReturnType::Primitive(Primitive::Void),
                    &[
                        JValue::Object(&bytes).as_jni(),
                        JValue::Object(&objects).as_jni(),
                        JValue::Long(seq as i64).as_jni(),
                    ],
                )
            }
            .map(|_| ())
        });
    }

    fn request_frame(&self) {
        let view = &self.0.view;
        with_env(|env| {
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_method_unchecked(
                    view.as_obj(),
                    java().view_request_frame,
                    ReturnType::Primitive(Primitive::Void),
                    &[],
                )
            }
            .map(|_| ())
        });
    }

    fn run_on_main_thread(&self, task: nsh_engine::MainThreadTask) {
        self.0
            .main_thread_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(task);
        let view = &self.0.view;
        with_env(|env| {
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_method_unchecked(
                    view.as_obj(),
                    java().view_run_main_thread_tasks,
                    ReturnType::Primitive(Primitive::Void),
                    &[],
                )
            }
            .map(|_| ())
        });
    }

    #[cfg(feature = "js")]
    fn installed_extension_assets(&self, dirs: &[std::path::PathBuf]) {
        with_env(|env| {
            let dirs: Vec<_> = dirs.iter().map(|dir| dir.as_path()).collect();
            crate::package::set_asset_dirs(env, &self.0, "useInstalledExtensionAssets", &dirs)
        });
    }

    #[cfg(feature = "dev")]
    fn hot_update_failed(&self) {
        if let Some(dev) = self.0.dev.lock().ok().as_ref().and_then(|d| d.as_ref()) {
            dev.reload(&self.0);
        }
    }

    fn report(&self, error: &AppError) {
        if let Some((control, id)) = self
            .0
            .plugin_error_target
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            control.dispatch_event(
                id,
                EventKind::Error,
                EventPayload::Error {
                    message: error.to_string(),
                },
            );
            return;
        }
        #[cfg(feature = "dev")]
        if let Some(model) = &*self.0.test_model.lock().unwrap_or_else(|e| e.into_inner()) {
            model.error(error.to_string());
        }
        #[cfg(feature = "dev")]
        if let Some(dev) = self.0.dev.lock().ok().as_ref().and_then(|d| d.as_ref()) {
            dev.show_error(&self.0, "Uncaught error", &error.to_string());
        }
        self.0.report(error);
    }
}

/// `NshAppError.java`'s `LOAD`, `UNCAUGHT`, `STOPPED`, `HOT_UPDATE` and
/// `ASSET`.
const APP_ERROR_LOAD: jint = 0;
const APP_ERROR_UNCAUGHT: jint = 1;
const APP_ERROR_STOPPED: jint = 2;
const APP_ERROR_HOT_UPDATE: jint = 3;
const APP_ERROR_ASSET: jint = 4;

/// The `APP_ERROR_*` of `error`. A kind the engine has and Java does not is
/// the one that says the same of whether the app goes on.
fn app_error_kind(error: &AppError) -> jint {
    match error.kind {
        AppErrorKind::Load => APP_ERROR_LOAD,
        AppErrorKind::Uncaught => APP_ERROR_UNCAUGHT,
        AppErrorKind::Stopped => APP_ERROR_STOPPED,
        AppErrorKind::HotUpdate => APP_ERROR_HOT_UPDATE,
        AppErrorKind::Asset => APP_ERROR_ASSET,
        _ if error.is_fatal() => APP_ERROR_STOPPED,
        _ => APP_ERROR_UNCAUGHT,
    }
}

/// `asset:/…` files through `NshView.readAsset` (APK assets, or the dev
/// server).
struct ViewAssets(Arc<Host>);

impl Assets for ViewAssets {
    fn read(&self, uri: &str) -> Result<Vec<u8>, String> {
        let bytes: Option<Vec<u8>> = with_env(|env| {
            let uri = env.new_string(uri)?;
            // SAFETY: matches the signature checked in `java::init`.
            let array = unsafe {
                env.call_method_unchecked(
                    self.0.view.as_obj(),
                    java().view_read_asset,
                    ReturnType::Array,
                    &[JValue::Object(&uri).as_jni()],
                )
            }?
            .l()?;
            if array.is_null() {
                return Ok(None);
            }
            env.convert_byte_array(JByteArray::from(array)).map(Some)
        });
        bytes.ok_or_else(|| format!("cannot read {uri}"))
    }
}

// --- JNI exports (`com.longbridge.nsh.Native`) ------------------------------------------

/// # Safety
///
/// `handle` must be a live handle: one `Native.create` returned that
/// `destroy` has not freed, or one `Native.retain` returned that `release`
/// has not freed.
pub(crate) unsafe fn host<'a>(handle: jlong) -> &'a Arc<Host> {
    // SAFETY: guaranteed by the caller.
    unsafe { &*(handle as *const Arc<Host>) }
}

/// Gives the WebSocket client's TLS verifier (rustls-platform-verifier,
/// `CertificateVerifier.java`) the app's Context, once per process, so
/// `wss://` trusts the system's roots (and those a user or administrator
/// installed) rather than a compiled-in set (#914).
#[cfg(feature = "websocket")]
fn init_tls_verifier(env: &mut JNIEnv<'_>, view: &JObject<'_>) {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| {
        let context = match crate::context::application_context(env, view) {
            Ok(context) => context,
            Err(err) => {
                let _ = env.exception_clear();
                crate::logger::early_error!("nsh: no Context for the TLS verifier: {err}");
                return;
            }
        };
        // SAFETY: the verifier's jni 0.22 wraps this thread's attached
        // JNIEnv and a live local reference of this native call's frame.
        let mut unowned = unsafe { jni_verifier::EnvUnowned::from_raw(env.get_raw().cast()) };
        let outcome = unowned
            .with_env(|env| {
                // SAFETY: as above; the 0.21 wrapper keeps the reference.
                let context = unsafe {
                    jni_verifier::objects::JObject::from_raw(env, context.as_raw().cast())
                };
                rustls_platform_verifier::android::init_with_env(env, context)
            })
            .into_outcome();
        match outcome {
            jni_verifier::Outcome::Ok(()) => {}
            jni_verifier::Outcome::Err(err) => {
                let _ = env.exception_clear();
                crate::logger::early_error!("nsh: TLS verifier setup failed: {err}");
            }
            jni_verifier::Outcome::Panic(_) => {
                crate::logger::early_error!("nsh: TLS verifier setup panicked")
            }
        }
    });
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_create(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    view: JObject<'_>,
    density: jfloat,
    trace: jboolean,
    support_dir: JString<'_>,
    cache_dir: JString<'_>,
    making: jlong,
) -> jlong {
    // SAFETY: 0, or the `Making` on the stack of the `AppView::new` that is
    // making this view, on this thread, until its constructor returns.
    let mut making = unsafe { (making as *mut crate::view::Making).as_mut() };
    let options = making.as_mut().and_then(|making| making.options.take());
    let of_rust = options.is_some();
    let options = options.unwrap_or_default();
    crate::context::init(&mut env, &view);
    #[cfg(feature = "websocket")]
    init_tls_verifier(&mut env, &view);
    crate::init_logger();
    let Ok(view) = env.new_global_ref(view) else {
        return 0;
    };
    let support_dir = env
        .get_string(&support_dir)
        .ok()
        .map(|dir| std::path::PathBuf::from(String::from(dir)));
    let support_dir = options.support_dir.or(support_dir);
    let cache_dir = (!cache_dir.is_null())
        .then(|| env.get_string(&cache_dir).ok())
        .flatten()
        .map(|dir| std::path::PathBuf::from(String::from(dir)));
    let mut ui = UiAnimation::default();
    ui.gpu.set_view(view.clone());
    #[cfg(feature = "shader")]
    {
        let vulkan_guard =
            crate::vulkan_guard::init(&mut env, view.as_obj(), support_dir.as_deref());
        ui.shaders.set_vulkan_guard(vulkan_guard.clone());
        ui.gpu.set_vulkan_guard(vulkan_guard);
    }
    let host = Arc::new(Host {
        view,
        density: Density::new(density),
        trace: trace != 0 || options.trace,
        engine: Mutex::new(None),
        web_generation: AtomicU64::new(0),
        answers: Mutex::new(None),
        pending: Mutex::new(None),
        viewport: Mutex::new(Size::new(px(0.0), px(0.0))),
        environment: Mutex::new(Environment {
            // `OpenPath` of one of the app's own files (`SystemUi.openPath`):
            // the system's viewer reads it through the FilesProvider. The
            // dialogs have no answer here.
            file_requests: true,
            // `OffscreenCanvas`: `CanvasRender.java` replays drawings into
            // bitmaps with the on-screen canvas's painter.
            canvas_render: true,
            web_evaluate: true,
            // `WebBox.sendInput`: touches and keys given to the page's view.
            web_input: true,
            // A web view's downloads (`WebDownloads.java`): the core's
            // `StartDownload` and `CancelDownload`.
            webview_requests: true,
            // wgpu on Vulkan or GLES, in builds with it, until it finds no
            // GPU.
            shaders: nsh_engine::shader::LINKED,
            ..Environment::default()
        }),
        animation_queue: Mutex::new(VecDeque::new()),
        gone_pixels: Mutex::new(VecDeque::new()),
        main_thread_tasks: Mutex::new(VecDeque::new()),
        seq: AtomicU64::new(0),
        ui: Mutex::new(ui),
        gpu_views: Mutex::default(),
        epoch: Instant::now(),
        granted: Mutex::new(options.granted),
        limits: Mutex::new(options.limits),
        content_culling: AtomicBool::new(options.content_culling),
        runtime: Mutex::new(options.runtime),
        support_dir,
        storage: Mutex::new(options.storage),
        access: Mutex::new(Arc::default()),
        host_tokens: Mutex::new(None),
        early_events: Mutex::default(),
        fonts: Mutex::new(Vec::new()),
        inline_images: Mutex::default(),
        flattener: Arc::default(),
        cache: Mutex::new(options.cache),
        system_cache_dir: cache_dir,
        image_cache: Mutex::new(None),
        host: options.host,
        components: Mutex::new(crate::component::HostComponents::new(
            of_rust.then_some(options.components),
        )),
        keymap: Mutex::default(),
        wheel: Mutex::default(),
        fps: Mutex::new(None),
        plugin_children: Mutex::default(),
        plugin_error_target: Mutex::new(None),
        #[cfg(feature = "dev")]
        dev: Mutex::new(None),
        #[cfg(feature = "dev")]
        test_model: Mutex::new(None),
    });
    if let Some(making) = making {
        making.host = Some(host.clone());
    }
    Box::into_raw(Box::new(host)) as jlong
}

/// What the embedding app grants the apps it loads at most (JSON in the
/// form of `nsh.json` `capabilities`; null: no ceiling). Returns false for
/// an invalid grant (which is then ignored). Applies from the next load.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_setGranted(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    json: JString<'_>,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let granted = if json.is_null() {
        None
    } else {
        let Ok(json) = env.get_string(&json) else {
            return 0;
        };
        match nsh_engine::parse_capabilities(&String::from(json)) {
            Ok(caps) => Some(caps),
            Err(err) => {
                log::error!("invalid grant: {err}");
                return 0;
            }
        }
    };
    *host.granted.lock().expect("granted") = granted;
    1
}

/// The VM limits of the apps loaded next: heap (MB), stack (KB), the
/// budgets (ms) of loading and of every other call into JS, and the node
/// quota; 0 keeps a default.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_setLimits(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    memory_mb: jint,
    stack_kb: jint,
    load_ms: jint,
    call_ms: jint,
    max_nodes: jint,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let set = |v: jint| (v > 0).then_some(v as usize);
    let ms = |v: jint| set(v).map(|ms| std::time::Duration::from_millis(ms as u64));
    let limits = nsh_engine::HostLimits {
        memory_bytes: set(memory_mb).map(|mb| mb << 20),
        stack_bytes: set(stack_kb).map(|kb| kb << 10),
        load_budget: ms(load_ms),
        call_budget: ms(call_ms),
        max_nodes: set(max_nodes),
    };
    host.set_limits(limits.limits());
}

/// The apps loaded next run on their own, without limits (the standalone
/// app's activities: `NshView.useStandaloneLimits`).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_setStandaloneLimits(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    host.set_limits(nsh_engine::Limits::standalone());
}

/// Whether scroll views make the native views of their content only near
/// their viewport (the default), or all of it (`NshView.setContentCulling`).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_setContentCulling(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    enabled: jboolean,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    host.set_content_culling(enabled != 0);
}

/// Whether loaded apps may claim an OS `MediaSession` and its playback
/// notification (`NshView.setMediaSessionEnabled`).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_setMediaSession(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    enabled: jboolean,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let enabled = enabled != 0;
    let environment = {
        let mut env = host.environment.lock().expect("environment");
        if env.media_session == enabled {
            return;
        }
        env.media_session = enabled;
        *env
    };
    if let Some(control) = host.control() {
        control.set_environment(environment);
    }
}

/// The directory the storage of the apps loaded next is kept in (null: each
/// app's own in the data directory).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_setStorage(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    dir: JString<'_>,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let dir = if dir.is_null() {
        None
    } else {
        match env.get_string(&dir) {
            Ok(dir) => Some(std::path::PathBuf::from(String::from(dir))),
            Err(err) => return log::error!("invalid storage directory: {err}"),
        }
    };
    *host.storage.lock().expect("storage") = dir;
}

/// Where the apps loaded next keep their caches and how much each keeps
/// (`NshView.setCacheOptions`): `location` 0 the system's (`nsh` in the
/// Context's cache directory), 1 `dir`, 2 none; `images` 0 its default
/// size, 1 `images_max_mb` megabytes, 2 none.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_setCache(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    location: jint,
    dir: JString<'_>,
    images: jint,
    images_max_mb: jint,
) {
    use nsh_engine::{ByteSize, CacheLocation, CacheOptions, CachePolicy};
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let location = match location {
        0 => CacheLocation::System,
        1 => match (!dir.is_null()).then(|| env.get_string(&dir)) {
            Some(Ok(dir)) => CacheLocation::Dir(String::from(dir).into()),
            _ => return log::error!("invalid cache directory"),
        },
        _ => CacheLocation::Off,
    };
    let images = match images {
        0 => CachePolicy::Default,
        1 => CachePolicy::MaxSize(ByteSize::mib(images_max_mb.max(0) as u64)),
        _ => CachePolicy::Off,
    };
    *host.cache.lock().expect("cache options") = CacheOptions::at(location).with_images(images);
}

/// What the running app's disk cache holds for `url`: its bytes (`byte[]`)
/// when they are fresh, the conditional request headers to revalidate a
/// stale copy with (`String[]`, names and values; empty: none), or null (a
/// miss, or no disk cache). A copy that came through a redirect the app may
/// no longer follow is dropped, and a miss. Called on the image threads.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_imageCacheLookup<'local>(
    mut env: JNIEnv<'local>,
    _: JClass<'local>,
    handle: jlong,
    url: JString<'local>,
) -> JObject<'local> {
    use nsh_core::image::Lookup;
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(cache) = host.image_cache.lock().expect("image cache").clone() else {
        return JObject::null();
    };
    let Ok(url) = env.get_string(&url).map(String::from) else {
        return JObject::null();
    };
    let access = host.access.lock().expect("access").clone();
    match cache.lookup(&url, &access) {
        Lookup::Fresh(bytes) => env
            .byte_array_from_slice(&bytes)
            .map(JObject::from)
            .unwrap_or_else(|_| JObject::null()),
        lookup @ Lookup::Stale(_) => {
            let headers = lookup.request_headers();
            let strings: Vec<&str> = headers
                .iter()
                .flat_map(|(name, value)| [*name, value.as_str()])
                .collect();
            string_array(&mut env, &strings).unwrap_or_default()
        }
        Lookup::Miss => JObject::null(),
    }
}

/// The strings of a Java `String[]` (null: none; a null element: empty).
fn read_strings(env: &mut JNIEnv<'_>, array: &JObjectArray<'_>) -> Vec<String> {
    if array.is_null() {
        return Vec::new();
    }
    let len = env.get_array_length(array).unwrap_or(0);
    (0..len)
        .map(|i| {
            env.get_object_array_element(array, i)
                .ok()
                .filter(|o| !o.is_null())
                .and_then(|o| env.get_string(&JString::from(o)).ok().map(String::from))
                .unwrap_or_default()
        })
        .collect()
}

/// `strings` as a Java `String[]`.
fn string_array<'local>(env: &mut JNIEnv<'local>, strings: &[&str]) -> Option<JObject<'local>> {
    let array = env
        .new_object_array(strings.len() as i32, "java/lang/String", JObject::null())
        .ok()?;
    for (i, s) in strings.iter().enumerate() {
        let s = env.new_string(s).ok()?;
        env.set_object_array_element(&array, i as i32, &s).ok()?;
    }
    Some(array.into())
}

/// Ends the download of `url` that `imageCacheLookup` started: `status` 0
/// when the request failed, else the response's status, `headers` (names
/// and values), body (null without one) and `redirects`, the URLs the
/// download was redirected to (null: none). Stores, updates or drops the
/// cached copy, and returns the cached bytes when they are what to show
/// (a `304`; a stale copy when the request failed or the server erred), or
/// null: the response's own body (a `2xx`), or an error. Called on the
/// image threads.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_imageCacheComplete<'local>(
    mut env: JNIEnv<'local>,
    _: JClass<'local>,
    handle: jlong,
    url: JString<'local>,
    status: jint,
    headers: JObjectArray<'local>,
    body: JByteArray<'local>,
    redirects: JObjectArray<'local>,
) -> JByteArray<'local> {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(cache) = host.image_cache.lock().expect("image cache").clone() else {
        return JByteArray::default();
    };
    let Ok(url) = env.get_string(&url).map(String::from) else {
        return JByteArray::default();
    };
    let response = if status <= 0 {
        Err("the request failed".to_owned())
    } else {
        let strings = read_strings(&mut env, &headers);
        let pairs = strings
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[name, value]| (name.as_str(), value.as_str()));
        let body = if body.is_null() {
            Vec::new()
        } else {
            env.convert_byte_array(&body).unwrap_or_default()
        };
        let fetched = nsh_core::image::Fetched::new(
            status as u16,
            nsh_core::image::CacheHeaders::from_pairs(pairs),
            body,
        );
        Ok(fetched.redirected(read_strings(&mut env, &redirects)))
    };
    // A 2xx's bytes are the body Java has.
    let own = (200..300).contains(&status);
    let access = host.access.lock().expect("access").clone();
    match cache.complete(&url, &access, response) {
        Ok(bytes) if !own => env
            .byte_array_from_slice(&bytes)
            .unwrap_or_else(|_| JByteArray::default()),
        _ => JByteArray::default(),
    }
}

/// The embedding app's theme overrides: a theme file of shadcn/ui's
/// (`cssVars`, as `nsh.json`'s `"theme"`), whose tokens win over the app's
/// of the same names (null: the app's own theme again). Applies at once and
/// to every app loaded later. Returns why the file does not parse (nothing
/// changes), or null.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_setThemeOverrides<'local>(
    mut env: JNIEnv<'local>,
    _: JClass<'local>,
    handle: jlong,
    json: JString<'local>,
) -> JString<'local> {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let tokens = if json.is_null() {
        Ok(None)
    } else {
        match env.get_string(&json) {
            Ok(json) => nsh_base::theme_overrides(&String::from(json))
                .map(Some)
                .map_err(|err| format!("invalid theme: {err}")),
            Err(err) => Err(format!("invalid theme: {err}")),
        }
    };
    match tokens {
        Ok(tokens) => {
            host.set_host_tokens(tokens);
            JString::from(JObject::null())
        }
        Err(err) => env
            .new_string(err)
            .unwrap_or_else(|_| JString::from(JObject::null())),
    }
}

/// Registers a font file (TrueType, OpenType, WOFF or WOFF2) for the
/// running app and every app loaded later. Returns why it is not a font
/// (nothing is registered), or null.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_registerFont<'local>(
    env: JNIEnv<'local>,
    _: JClass<'local>,
    handle: jlong,
    bytes: JByteArray<'local>,
) -> JString<'local> {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let data = match env.convert_byte_array(&bytes) {
        Ok(data) => data,
        Err(err) => {
            return env
                .new_string(err.to_string())
                .unwrap_or_else(|_| JString::from(JObject::null()));
        }
    };
    match host.register_font(data) {
        Ok(()) => JString::from(JObject::null()),
        Err(err) => env
            .new_string(err)
            .unwrap_or_else(|_| JString::from(JObject::null())),
    }
}

/// Whether a web view of the running app may navigate to `url`, with its
/// `allowOrigin` `origin` and its `allowNavigation` `hosts` (one pattern
/// per line; null: none), as the core wrote them.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_allowsWebview(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    url: JString<'_>,
    origin: JString<'_>,
    hosts: JString<'_>,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Ok(url) = env.get_string(&url) else {
        return 0;
    };
    let url = String::from(url);
    // An origin that does not read is none: only the app's hosts are granted.
    let origin = (!origin.is_null())
        .then(|| env.get_string(&origin).ok().map(String::from))
        .flatten()
        .and_then(|o| nsh_core::access::WebOrigin::parse(&o).ok());
    // Hosts that do not read narrow to nothing: refusing is the safe side.
    let hosts = (!hosts.is_null())
        .then(|| env.get_string(&hosts).ok().map(String::from))
        .flatten()
        .map(|h| {
            let lines: Vec<&str> = h.lines().filter(|l| !l.is_empty()).collect();
            nsh_core::access::WebHosts::parse(&lines).unwrap_or_default()
        });
    let access = host.access.lock().expect("access").clone();
    access
        .allows_webview_in(&url, origin.as_ref(), hosts.as_ref())
        .into()
}

/// Whether the running app's web pages may capture `kind` (`"microphone"`,
/// `"camera"`).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_allowsWebMedia(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    kind: JString<'_>,
) -> jboolean {
    use nsh_core::access::WebMedia;
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Ok(kind) = env.get_string(&kind) else {
        return 0;
    };
    let media = match String::from(kind).as_str() {
        "microphone" => WebMedia::Microphone,
        "camera" => WebMedia::Camera,
        _ => return 0,
    };
    let access = host.access.lock().expect("access").clone();
    access.allows_web_media(media).into()
}

/// The URL a media load redirected from `base` to `location` goes on to, or
/// null if the running app may not load it.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_mediaRedirect<'local>(
    mut env: JNIEnv<'local>,
    _: JClass<'local>,
    handle: jlong,
    base: JString<'local>,
    location: JString<'local>,
) -> JString<'local> {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let (Ok(base), Ok(location)) = (env.get_string(&base), env.get_string(&location)) else {
        return JString::from(JObject::null());
    };
    let access = host.access.lock().expect("access").clone();
    match access.media_redirect(&String::from(base), &String::from(location)) {
        Ok(url) => env
            .new_string(url)
            .unwrap_or_else(|_| JString::from(JObject::null())),
        Err(_) => JString::from(JObject::null()),
    }
}

/// The bytes of the in-memory image `uri` (a source's `data:` URI or blob,
/// while a view shows it; an `Image.getSize` `data:` URI, decoded), or
/// null. Called on the image threads.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_imageBytes<'local>(
    mut env: JNIEnv<'local>,
    _: JClass<'local>,
    handle: jlong,
    uri: JString<'local>,
) -> JByteArray<'local> {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Ok(uri) = env.get_string(&uri) else {
        return JByteArray::default();
    };
    let uri = String::from(uri);
    let held = host
        .inline_images
        .lock()
        .expect("inline images")
        .images
        .get(&uri);
    // A held image's bytes go to Java as they are, not through a copy.
    let decoded;
    let bytes = match &held {
        Some(data) => data.bytes(),
        None => match nsh_core::image::decode_data_uri(&uri) {
            Ok((_, bytes)) => {
                decoded = bytes;
                &decoded[..]
            }
            Err(_) => return JByteArray::default(),
        },
    };
    env.byte_array_from_slice(bytes)
        .unwrap_or_else(|_| JByteArray::default())
}

/// The pixel buffer `uri` (`ImageSrc::rgba`), while a view's source holds
/// it.
fn held_pixels(env: &mut JNIEnv<'_>, handle: jlong, uri: &JString<'_>) -> Option<ImageData> {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let uri = String::from(env.get_string(uri).ok()?);
    let held = host
        .inline_images
        .lock()
        .expect("inline images")
        .images
        .get(&uri)?;
    held.rgba().is_some().then_some(held)
}

/// `Native.pixelSize(handle, uri, size)`: the width and height of the pixel
/// buffer `uri` a view shows, into `size`; false when no source holds it
/// any more. Called on the image threads.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_pixelSize<'local>(
    mut env: JNIEnv<'local>,
    _: JClass<'local>,
    handle: jlong,
    uri: JString<'local>,
    size: JIntArray<'local>,
) -> jboolean {
    let Some((width, height, _)) = held_pixels(&mut env, handle, &uri)
        .as_ref()
        .and_then(ImageData::rgba)
    else {
        return 0;
    };
    let side = |n: u32| n.min(i32::MAX as u32) as i32;
    env.set_int_array_region(&size, 0, &[side(width), side(height)])
        .is_ok()
        .into()
}

/// `Native.pixels(handle, uri, bitmap, sample)`: writes the pixel buffer
/// `uri` into `bitmap` (`ARGB_8888`, the buffer's size over `sample`),
/// premultiplied, each `sample` × `sample` block one pixel; false when no
/// source holds it any more or the bitmap does not fit it. Called on the
/// image threads.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_pixels<'local>(
    mut env: JNIEnv<'local>,
    _: JClass<'local>,
    handle: jlong,
    uri: JString<'local>,
    bitmap: JObject<'local>,
    sample: jint,
) -> jboolean {
    let Some(data) = held_pixels(&mut env, handle, &uri) else {
        return 0;
    };
    crate::pixels::fill(&env, &bitmap, &data, sample.max(1) as u32).into()
}

/// `Native.trimCaches()`: the app is in the background or the system runs
/// short of memory (`Caches.java`). Drops the process's decoded images and
/// drawings no element shows, as the desktop backends do in the background.
/// Called on the UI thread: the budget's caches are only locked for as long
/// as an entry is looked up or added, never across an engine's turn.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_trimCaches<'local>(
    _: JNIEnv<'local>,
    _: JClass<'local>,
) {
    nsh_core::image::budget().clear();
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_destroy(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
) {
    if handle == 0 {
        return;
    }
    // SAFETY: the handle came from `create` and Java drops it exactly once.
    let host = unsafe { Box::from_raw(handle as *mut Arc<Host>) };
    #[cfg(feature = "dev")]
    drop(host.dev.lock().expect("dev").take());
    let children: Vec<Arc<Host>> = host
        .plugin_children
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, child)| child)
        .collect();
    for child in children {
        child.stop();
    }
    *host.answers.lock().expect("answers") = None;
    drop(host.engine.lock().expect("engine").take());
    // The surface's pixel buffers go with it.
    let shown = std::mem::take(&mut host.inline_images.lock().expect("inline images").pixels);
    let gone = std::mem::take(&mut *host.gone_pixels.lock().expect("gone pixels"));
    for uri in shown
        .into_iter()
        .chain(gone.into_iter().flat_map(|(_, uris)| uris))
    {
        crate::image_cache::forget_pixels(&uri);
    }
    crate::component::destroy_surface(&mut env, &host);
}

/// `Native.retain`: a handle of its own to the host of `handle` (0 for 0),
/// for work off the UI thread that may outlive `NshView.destroy` (an image
/// download, a pick being read). The work passes it where it would pass the
/// view's handle and gives it back with `Native.release`, never `destroy`.
/// It keeps the host alive, not its engine, which `destroy` stops. Called on
/// the UI thread, where `destroy` runs, so the handle Java reads there is
/// live or 0.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_retain(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
) -> jlong {
    if handle == 0 {
        return 0;
    }
    // SAFETY: Java passes its live handle, read on the UI thread, where
    // `destroy` frees it.
    let host = unsafe { host(handle) };
    Box::into_raw(Box::new(Arc::clone(host))) as jlong
}

/// `Native.release`: gives back a handle from `retain` (0: none) after its
/// last use. Any thread: once `destroy` has run, the host holds nothing
/// tied to the UI thread, so the last handle may drop it anywhere.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_release(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
) {
    if handle != 0 {
        // SAFETY: a handle `retain` returned, which Java releases exactly
        // once, after its last use.
        drop(unsafe { Box::from_raw(handle as *mut Arc<Host>) });
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_load(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    code: JByteArray<'_>,
    bytecode: jboolean,
    source_map: JString<'_>,
    capabilities: JString<'_>,
    app: JString<'_>,
    updater: JString<'_>,
    extensions: JString<'_>,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Ok(code) = env.convert_byte_array(code) else {
        return;
    };
    let mut bundle = if bytecode != 0 {
        // SAFETY: Java passes bytecode only from the APK's own (signed)
        // assets (`NshView.loadAssetBundle`).
        unsafe { Bundle::bytecode(code) }
    } else {
        Bundle::source(String::from_utf8_lossy(&code).into_owned())
    };
    if !source_map.is_null()
        && let Ok(map) = env.get_string(&source_map)
    {
        bundle = bundle.with_source_map(String::from(map));
    }
    let declared = if capabilities.is_null() {
        None
    } else {
        env.get_string(&capabilities).ok().map(String::from)
    };
    // `app.json` next to the bundle (`nsh package`).
    if !app.is_null()
        && let Ok(app) = env.get_string(&app)
    {
        bundle = with_app_json(bundle, &String::from(app));
    }
    #[cfg_attr(not(feature = "js"), allow(unused_mut))]
    let mut bundle = match bundle.with_capabilities_json(declared.as_deref()) {
        Ok(bundle) => bundle,
        Err(err) => return log::error!("cannot load the bundle: {err}"),
    };
    // A packaged app (`AppActivity`) runs a newer signed package of its code
    // it downloaded instead, and its extensions beside either.
    #[cfg(feature = "js")]
    if bytecode != 0 && !updater.is_null() {
        if let Some(run) = crate::package::downloaded(&mut env, host, &mut bundle, &updater) {
            bundle = run;
        }
        crate::package::extensions(&mut env, host, &mut bundle, &extensions);
    }
    #[cfg(not(feature = "js"))]
    let _ = (updater, extensions);
    host.load(bundle);
}

/// Sets the runtime for apps loaded next in one `NshView`.
///
/// Call before loading an app or connecting a dev server. Later changes
/// apply from the next load, including an app waiting for its first size;
/// a running engine keeps its runtime. `None` restores NSH's shared runtime.
/// The embedding app owns the runtime and must keep it running until its
/// engines stop. Destroying the view does not shut the runtime down.
///
/// # Safety
///
/// `handle` must be the live native handle of a `NshView` from this linked
/// library (its `handle` field). Call on the view's UI thread, before it is
/// destroyed, so destruction cannot invalidate the handle during this call.
pub unsafe fn set_runtime(handle: jlong, runtime: Option<tokio::runtime::Handle>) {
    // SAFETY: the caller guarantees a live handle that cannot be destroyed.
    let host = unsafe { host(handle) };
    *host.runtime.lock().expect("runtime") = runtime;
}

/// Runs a Rust app's root in the `NshView` with native handle `handle`
/// (its `Native.runRust`, which [`crate::main`] defines in the app's
/// library).
pub fn run_root(handle: jlong, root: Root) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    host.load(root);
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_connectDevServer(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    url: JString<'_>,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Ok(url) = env.get_string(&url) else {
        return 0;
    };
    #[cfg(feature = "dev")]
    {
        let session = crate::dev::DevSession::start(host.clone(), String::from(url));
        *host.dev.lock().expect("dev") = session;
        1
    }
    #[cfg(not(feature = "dev"))]
    {
        let _ = (host, url);
        log::error!("this build of nsh has no development support");
        0
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_resize(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    width: jfloat,
    height: jfloat,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let size = Size::new(Points(width), Points(height));
    *host.viewport.lock().expect("viewport") = size;
    host.environment.lock().expect("environment").window = size;
    if let Some(control) = host.control() {
        control.resize(size);
        control.set_environment(*host.environment.lock().expect("environment"));
    } else if let Some(bundle) = host.pending.lock().expect("pending").take() {
        host.load(bundle);
    }
}

/// `values`: safe area top, right, bottom, left, keyboard height, keyboard
/// animation duration, font scale, right to left (1), reduce motion (1),
/// density, screen reader (1), API level, idiom (0 phone, 1 pad, 3 TV),
/// app state (0 resumed, 1 paused, 2 stopped), 24-hour time (1), the
/// default network's kind (`NetworkState.java`: 0 unknown, 1 none, 2 Wi-Fi,
/// 3 cellular, 4 wired, 5 other), metered (1), Data Saver on it (1).
/// `locale`: `Locale.getDefault()`'s language tag; `regional`: the format
/// locale's, with Android 14's regional preferences as its extension;
/// `short_date`: `DateFormat.getDateFormat`'s pattern, or empty; `accent`: the dynamic colors' primary in light and in dark (ARGB), null
/// before Android 12.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_environment(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    values: JFloatArray<'_>,
    dark: jboolean,
    locale: JString<'_>,
    time_zone: JString<'_>,
    languages: JString<'_>,
    regional: JString<'_>,
    short_date: JString<'_>,
    accent: jni::objects::JIntArray<'_>,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let mut v = [0f32; 19];
    if env.get_float_array_region(&values, 0, &mut v).is_err() {
        return;
    }
    let mut environment = host.environment.lock().expect("environment");
    environment.safe_area = Edges {
        top: Points(v[0]),
        right: Points(v[1]),
        bottom: Points(v[2]),
        left: Points(v[3]),
    };
    environment.keyboard_height = Points(v[4]);
    environment.keyboard_duration = v[5];
    environment.font_scale = v[6];
    environment.rtl = v[7] != 0.0;
    environment.reduce_motion = v[8] != 0.0;
    environment.pixel_ratio = v[9];
    environment.screen_reader = v[10] != 0.0;
    environment.os = nsh_engine::Os::Android;
    environment.notifications = true;
    environment.audio = true;
    // The app's details in the system's settings (`SystemUi.java`
    // `openAppSettings`).
    environment.app_settings = true;
    environment.os_version = (v[11] as u16, 0);
    environment.idiom = match v[12] as u8 {
        1 => Idiom::Pad,
        3 => Idiom::Tv,
        _ => Idiom::Phone,
    };
    // `NshView`'s activity: resumed, paused or stopped.
    environment.lifecycle = match v[13] as u8 {
        1 => Lifecycle::Inactive,
        2 => Lifecycle::Background,
        _ => Lifecycle::Active,
    };
    environment.network = Network::new(match v[15] as u8 {
        1 => NetworkKind::None,
        2 => NetworkKind::Wifi,
        3 => NetworkKind::Cellular,
        4 => NetworkKind::Wired,
        5 => NetworkKind::Other,
        _ => NetworkKind::Unknown,
    })
    .expensive(v[16] != 0.0)
    .constrained(v[17] != 0.0);
    // `NshView.setUiScale` (the engine holds it to its range).
    environment.ui_scale = v[18];
    if let Ok(tag) = env.get_string(&locale) {
        environment.locale = Locale::parse(&String::from(tag)).unwrap_or_default();
    }
    let locale = environment.locale;
    let settings = &mut environment.locale_settings;
    if let Ok(name) = env.get_string(&time_zone) {
        settings.time_zone = TimeZone::parse(&String::from(name)).unwrap_or_default();
    }
    if let Ok(tags) = env.get_string(&languages) {
        settings.languages =
            Languages::parse(String::from(tags).split(',')).unwrap_or(Languages::one(locale));
    }
    if let Ok(tag) = env.get_string(&regional) {
        let preferences = LocaleSettings::parse(&String::from(tag));
        // The user's 24-hour time, the region's cycle where they agree.
        let twelve = v[14] == 0.0;
        settings.hour_cycle = if preferences.hour_cycle.twelve_hour() == twelve {
            preferences.hour_cycle
        } else if twelve {
            HourCycle::H12
        } else {
            HourCycle::H23
        };
        settings.first_day_of_week = preferences.first_day_of_week;
        settings.measurement_system = preferences.measurement_system;
        settings.temperature_unit = preferences.temperature_unit;
        settings.short_date_pattern = preferences.short_date_pattern;
    }
    // The user's short date format over the region's.
    if let Some(pattern) = env
        .get_string(&short_date)
        .ok()
        .and_then(|p| DatePattern::parse(&String::from(p)))
    {
        settings.short_date_pattern = pattern;
    }
    environment.color_scheme = if dark != 0 {
        ColorScheme::Dark
    } else {
        ColorScheme::Light
    };
    let mut shades = [0; 2];
    environment.accent_color = (!accent.is_null()
        && env.get_int_array_region(&accent, 0, &mut shades).is_ok())
    .then(|| {
        let [light, dark] = shades.map(|argb| {
            let [_, r, g, b] = (argb as u32).to_be_bytes();
            nsh_core::Color::rgba(r, g, b, 255)
        });
        nsh_core::element::AdaptiveColor::new(light, dark)
    });
    let environment = *environment;
    // `wm density` or a display change: `NshView` resized the viewport in
    // dp, and every value it converted to pixels is sent again.
    let remount = host.density.set(environment.pixel_ratio);
    if remount {
        host.ui.lock().expect("ui").invalidate_sent();
    }
    if let Some(control) = host.control() {
        control.set_environment(environment);
        if remount {
            control.remount();
        }
    }
    let children: Vec<Arc<Host>> = host
        .plugin_children
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    for child in children {
        let size = *child.viewport.lock().expect("viewport");
        let child_env = crate::plugin_surface::child_environment(environment, size);
        *child.environment.lock().expect("environment") = child_env;
        if let Some(control) = child.control() {
            control.set_environment(child_env);
        }
    }
}

/// The typefaces `TextLayouts` gives changed (the system's bold text): texts
/// and inputs are measured and sent again.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_fontsChanged(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
) {
    // SAFETY: Java passes its live handle.
    if let Some(control) = unsafe { host(handle) }.control() {
        control.fonts_changed();
    }
}

/// The software keyboard moved in the surface's window, and `environment`
/// sent its height: once the engine handled that and posted the batches the
/// app answered with, `NshView.keyboardSettled()` posts after them, so what
/// the keyboard still covers is measured on the app's layout.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_settleKeyboard(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(control) = host.control() else {
        return;
    };
    let view = host.view.clone();
    control.flush(move |_| {
        with_env(|env| {
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_method_unchecked(
                    view.as_obj(),
                    java().view_keyboard_settled,
                    ReturnType::Primitive(Primitive::Void),
                    &[],
                )
            }
            .map(|_| ())
        });
    });
}

/// A native event. The payload depends on `kind` (`EventKind` order):
/// scroll ends carry `(x, y)`, image loads `(width, height)`, errors
/// `text`, text inputs `(text, count)`.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_event(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    kind: jint,
    text: JString<'_>,
    count: jint,
    x: jfloat,
    y: jfloat,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(kind) = encode::kind_from(kind) else {
        return;
    };
    let mut read_text = || -> String {
        if text.is_null() {
            return String::new();
        }
        env.get_string(&text).map(String::from).unwrap_or_default()
    };
    let payload = match kind {
        EventKind::ScrollEnd
        | EventKind::ScrollDragStart
        | EventKind::ScrollDragEnd
        | EventKind::MomentumStart
        | EventKind::MomentumEnd => EventPayload::Scroll(point(px(x), px(y))),
        // The bitmap's width and height: whole pixels.
        EventKind::Load => {
            EventPayload::Image(size(DevicePixels(x as i32), DevicePixels(y as i32)))
        }
        EventKind::Error => EventPayload::Error {
            message: read_text(),
        },
        EventKind::ChangeText | EventKind::SubmitEditing => EventPayload::Text {
            text: read_text(),
            count: count as u32,
        },
        EventKind::AccessibilityAction => {
            EventPayload::Map(vec![("actionName", PayloadValue::Str(read_text()))])
        }
        EventKind::EditAction => {
            EventPayload::Map(vec![("action", PayloadValue::Str(read_text()))])
        }
        // A page's transition: `count` is 1 when it is closing.
        EventKind::TransitionStart | EventKind::TransitionEnd | EventKind::GestureCancel => {
            nsh_core::navigation::transition_payload(count != 0)
        }
        // Insets: x / y carry top / bottom, `count` packs left and right.
        EventKind::Insets => EventPayload::Map(vec![
            ("top", PayloadValue::Number(x as f64)),
            ("right", PayloadValue::Number((count & 0xffff) as f64)),
            ("bottom", PayloadValue::Number(y as f64)),
            ("left", PayloadValue::Number((count >> 16) as f64)),
        ]),
        _ => EventPayload::None,
    };
    if let Some(control) = host.control() {
        control.dispatch_event(id as NodeId, kind, payload);
    }
}

/// The pointer behind a hover (`Native.mouse`'s `pointer`, a touch's kind): a
/// finger, a pen or a mouse.
fn pointer_type(kind: jint) -> nsh_core::PointerType {
    match kind {
        1 => nsh_core::PointerType::Pen,
        2 => nsh_core::PointerType::Mouse,
        _ => nsh_core::PointerType::Touch,
    }
}

/// A mouse event of view `id` (see `Native.mouse`): `onMouseEnter`,
/// `onMouseMove` or `onMouseLeave`, or the `onContextMenu` of its secondary
/// button or of the keyboard.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
extern "system" fn Java_com_longbridge_nsh_Native_mouse(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    kind: jint,
    x: jfloat,
    y: jfloat,
    page_x: jfloat,
    page_y: jfloat,
    modifiers: jint,
    pointer: jint,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(kind) = encode::kind_from(kind).filter(|k| {
        matches!(
            k,
            EventKind::MouseEnter
                | EventKind::MouseMove
                | EventKind::MouseLeave
                | EventKind::ContextMenu
        )
    }) else {
        return;
    };
    let modifiers = nsh_core::keymap::Modifiers {
        ctrl: modifiers & 1 != 0,
        alt: modifiers & 2 != 0,
        shift: modifiers & 4 != 0,
        cmd: modifiers & 8 != 0,
        alt_graph: false,
    };
    let (position, page) = (point(px(x), px(y)), point(px(page_x), px(page_y)));
    let payload = if kind == EventKind::ContextMenu {
        EventPayload::ContextMenu(nsh_core::ContextMenuEvent::new(
            position,
            page,
            modifiers,
            // -1: the keyboard asked.
            (pointer >= 0).then(|| pointer_type(pointer)),
        ))
    } else {
        // Android's hover events only come with no button down.
        EventPayload::Mouse(
            nsh_core::MouseEvent::new(position, page, modifiers, None).with_pointer(
                pointer_type(pointer),
                0.0,
                0.0,
                0.0,
            ),
        )
    };
    if let Some(control) = host.control() {
        control.dispatch_event(id as NodeId, kind, payload);
    }
}

/// Which view hears a mouse wheel, and whether it takes it (see
/// `Native.wheelTarget`): the rules every backend follows
/// ([`nsh_core::input::wheel_listener`], [`nsh_core::input::WheelLatch`]).
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
extern "system" fn Java_com_longbridge_nsh_Native_wheelTarget(
    env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    views: JIntArray<'_>,
    kinds: JIntArray<'_>,
    pan: JFloatArray<'_>,
    horizontal: jboolean,
    control: jboolean,
    alive: jboolean,
    scrolled_horizontal: jboolean,
    scrolled: jlong,
    time: jlong,
) -> jlong {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let count = env.get_array_length(&views).unwrap_or(0) as usize;
    let (mut ids, mut flags) = (vec![0; count], vec![0; count]);
    if env.get_int_array_region(&views, 0, &mut ids).is_err()
        || env.get_int_array_region(&kinds, 0, &mut flags).is_err()
    {
        return -1;
    }
    let activation = (!pan.is_null())
        .then(|| {
            let mut v = [0f32; 6];
            env.get_float_array_region(&pan, 0, &mut v).ok()?;
            Some(encode::pan_activation(v))
        })
        .flatten();
    let (horizontal, time) = (horizontal != 0, time as f64);
    // Notches a scroll view moved by stay with it while they keep coming.
    let scrolling = scrolled >= 0
        && nsh_core::input::latch_holds(
            scrolled_horizontal != 0,
            scrolled as f64,
            horizontal,
            time,
        );
    let routed = host.wheel.lock().expect("wheel").route(
        // Android reports a wheel's notches alone; a touchpad's scroll comes
        // as a finger's drag.
        nsh_core::input::WheelStep::Discrete {
            horizontal,
            precise: false,
            time,
        },
        true,
        scrolling,
        |_| alive != 0,
        || {
            let (view, takes) = nsh_core::input::wheel_listener(
                ids.iter().zip(&flags),
                |(_, kind)| *kind & 1 != 0,
                |(_, kind)| *kind & 2 != 0,
            )?;
            let along = nsh_core::input::wheel_along(activation, horizontal, control != 0);
            Some((*view.0 as NodeId, takes && along))
        },
    );
    match routed {
        Some((id, takes)) => i64::from(id) | i64::from(takes) << 32,
        None => -1,
    }
}

/// `onWheel` of view `id` (see `Native.wheel`).
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
extern "system" fn Java_com_longbridge_nsh_Native_wheel(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    x: jfloat,
    y: jfloat,
    page_x: jfloat,
    page_y: jfloat,
    dx: jfloat,
    dy: jfloat,
    modifiers: jint,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let event = nsh_core::WheelEvent::new(
        point(px(x), px(y)),
        point(px(page_x), px(page_y)),
        nsh_core::WheelDelta::Lines(point(dx, dy)),
        nsh_core::keymap::Modifiers {
            ctrl: modifiers & 1 != 0,
            alt: modifiers & 2 != 0,
            shift: modifiers & 4 != 0,
            cmd: modifiers & 8 != 0,
            alt_graph: false,
        },
    );
    if let Some(control) = host.control() {
        control.dispatch_event(id as NodeId, EventKind::Wheel, EventPayload::Wheel(event));
    }
}

/// A press event of node `id` (see `Native.press`).
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
extern "system" fn Java_com_longbridge_nsh_Native_press(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    kind: jint,
    x: jfloat,
    y: jfloat,
    page_x: jfloat,
    page_y: jfloat,
    modifiers: jint,
    clicks: jint,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(kind) = encode::kind_from(kind) else {
        return;
    };
    if kind == EventKind::PressDown {
        host.input_with(nsh_core::platform::InputModality::Pointer);
    }
    let event = nsh_core::PressEvent {
        position: point(px(x), px(y)),
        page_position: point(px(page_x), px(page_y)),
        modifiers: nsh_core::keymap::Modifiers {
            ctrl: modifiers & 1 != 0,
            alt: modifiers & 2 != 0,
            shift: modifiers & 4 != 0,
            cmd: modifiers & 8 != 0,
            alt_graph: false,
        },
        clicks: clicks.max(1) as u32,
    };
    if let Some(control) = host.control() {
        control.dispatch_event(id as NodeId, kind, EventPayload::Press(event));
    }
}

/// Floats per finger in `Native.touch`'s `coords`: pageX, pageY,
/// locationX, locationY, pressure, tiltX, tiltY, kind, eraser, barrel.
const TOUCH_STRIDE: usize = 10;

/// Doubles per merged sample in `Native.touch`'s `samples`: the finger's
/// index, pageX, pageY, pressure, tiltX, tiltY, time (uptime ms, the clock
/// of the event's `time`).
const SAMPLE_STRIDE: usize = 7;

/// Touches for the JS responder system (see `Native.touch`).
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
extern "system" fn Java_com_longbridge_nsh_Native_touch(
    env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    phase: jint,
    ids: jni::objects::JIntArray<'_>,
    targets: jni::objects::JIntArray<'_>,
    path_lengths: jni::objects::JIntArray<'_>,
    paths: jni::objects::JIntArray<'_>,
    coords: JFloatArray<'_>,
    samples: jni::objects::JDoubleArray<'_>,
    changed: jni::objects::JBooleanArray<'_>,
    time: jlong,
    activated: jint,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let ints = |a: &jni::objects::JIntArray<'_>| -> Vec<i32> {
        let n = env.get_array_length(a).unwrap_or(0) as usize;
        let mut v = vec![0; n];
        if env.get_int_array_region(a, 0, &mut v).is_err() {
            v.clear();
        }
        v
    };
    let (ids, targets, path_lengths, paths) = (
        ints(&ids),
        ints(&targets),
        ints(&path_lengths),
        ints(&paths),
    );
    let n = ids.len();
    let mut c = vec![0.0; n * TOUCH_STRIDE];
    let mut flags = vec![0u8; n];
    let mut merged = vec![0.0; env.get_array_length(&samples).unwrap_or(0).max(0) as usize];
    if targets.len() != n
        || path_lengths.len() != n
        || !merged.len().is_multiple_of(SAMPLE_STRIDE)
        || env.get_float_array_region(&coords, 0, &mut c).is_err()
        || env
            .get_double_array_region(&samples, 0, &mut merged)
            .is_err()
        || env
            .get_boolean_array_region(&changed, 0, &mut flags)
            .is_err()
    {
        return;
    }
    let mut at = 0;
    let mut points: Vec<_> = (0..n)
        .map(|i| {
            let c = &c[i * TOUCH_STRIDE..(i + 1) * TOUCH_STRIDE];
            let len = path_lengths[i].max(0) as usize;
            let path = paths
                .get(at..at + len)
                .map(|p| p.iter().map(|&id| id as NodeId).collect())
                .unwrap_or_default();
            at += len;
            nsh_core::TouchPoint {
                id: ids[i] as u32,
                target: targets[i] as NodeId,
                path,
                page: point(px(c[0]), px(c[1])),
                location: point(px(c[2]), px(c[3])),
                changed: flags[i] != 0,
                pointer_type: pointer_type(c[7] as jint),
                // The lifted finger reports its last pressure: 0 as the DOM.
                pressure: if flags[i] != 0 && phase >= 2 {
                    0.0
                } else {
                    c[4].clamp(0.0, 1.0)
                },
                tilt_x: c[5],
                tilt_y: c[6],
                coalesced: Vec::new(),
                eraser: c[8] != 0.0,
                barrel: c[9] != 0.0,
            }
        })
        .collect();
    for s in merged.as_chunks::<SAMPLE_STRIDE>().0 {
        if let Some(p) = points.get_mut(s[0] as usize) {
            p.push_coalesced(
                point(px(s[1] as f32), px(s[2] as f32)),
                (s[3] as f32).clamp(0.0, 1.0),
                s[4] as f32,
                s[5] as f32,
                s[6],
            );
        }
    }
    if phase == 0 {
        host.input_with(nsh_core::platform::InputModality::Pointer);
    }
    let phase = match phase {
        0 => nsh_core::TouchPhase::Start,
        1 => nsh_core::TouchPhase::Move,
        2 => nsh_core::TouchPhase::End,
        _ => nsh_core::TouchPhase::Cancel,
    };
    if let Some(control) = host.control() {
        control.dispatch_event(
            nsh_core::ROOT_ID,
            EventKind::Touch,
            EventPayload::Touch(Box::new(nsh_core::TouchEvent {
                phase,
                timestamp: time as f64,
                points,
                modifiers: Default::default(),
                activated: (activated >= 0).then_some(activated as NodeId),
            })),
        );
    }
}

/// `onPaste`: the text, the files opened (read here into native memory,
/// each a `File` in JS, the bytes never through JS strings; one larger than
/// `max_bytes` or than memory holds by name, type and size in `tooLarge`)
/// and local files' `file:` URLs. An image is named and typed from its
/// bytes, as a screenshot is; another file keeps its provider's name and
/// type.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
extern "system" fn Java_com_longbridge_nsh_Native_paste(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    text: JString<'_>,
    names: jni::objects::JObjectArray<'_>,
    types: jni::objects::JObjectArray<'_>,
    fds: jni::objects::JIntArray<'_>,
    offsets: jni::objects::JLongArray<'_>,
    lengths: jni::objects::JLongArray<'_>,
    max_bytes: jint,
    uris: jni::objects::JObjectArray<'_>,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let mut paste =
        nsh_core::PasteEvent::new(env.get_string(&text).map(String::from).unwrap_or_default());
    let max = u64::try_from(max_bytes).unwrap_or(0);
    for file in
        crate::picker::read_opened_files(&mut env, &names, &types, &fds, &offsets, &lengths, max)
    {
        match file.read {
            crate::picker::Opened::Read(bytes) if file.mime.starts_with("image/") => {
                paste.files.push(nsh_core::PastedFile::image(bytes));
            }
            crate::picker::Opened::Read(bytes) => {
                let mime = if file.mime.is_empty() {
                    "application/octet-stream".to_owned()
                } else {
                    file.mime
                };
                paste
                    .files
                    .push(nsh_core::PastedFile::new(file.name, mime, bytes));
            }
            crate::picker::Opened::TooLarge(len) => {
                paste
                    .too_large
                    .push(nsh_core::PastedFile::too_large(file.name, file.mime, len));
            }
        }
    }
    for i in 0..env.get_array_length(&uris).unwrap_or(0) {
        let Ok(uri) = env.get_object_array_element(&uris, i) else {
            continue;
        };
        if let Ok(uri) = env.get_string(&JString::from(uri)) {
            paste.uris.push(uri.into());
        }
    }
    if let Some(control) = host.control() {
        control.dispatch_event(
            id as NodeId,
            EventKind::Paste,
            EventPayload::Paste(Box::new(paste)),
        );
    }
}

/// Text dropped on view `id` (see `Native.textDrop`).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_textDrop(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    text: JString<'_>,
    html: JString<'_>,
    x: jfloat,
    y: jfloat,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let text: String = env.get_string(&text).map(Into::into).unwrap_or_default();
    let html: String = env.get_string(&html).map(Into::into).unwrap_or_default();
    if text.is_empty() && html.is_empty() {
        return;
    }
    if let Some(control) = host.control() {
        control.dispatch_event(
            id as NodeId,
            EventKind::TextDrop,
            EventPayload::TextDrop(Box::new(nsh_core::TextDrop::new(
                text,
                html,
                point(px(x), px(y)),
            ))),
        );
    }
}

/// A file drag's enter or drop (`FileDrops.java`): `kind` is
/// `onFileDragEnter` or `onFileDrop`, `uris` the files' `file:` URLs; a
/// drop's point (`x`, `y`) is in the surface's points, as `pageX` / `pageY`.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_fileDrop(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    kind: jint,
    uris: jni::objects::JObjectArray<'_>,
    x: jfloat,
    y: jfloat,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(kind @ (EventKind::FileDragEnter | EventKind::FileDrop)) = encode::kind_from(kind)
    else {
        return;
    };
    let mut list = Vec::new();
    for i in 0..env.get_array_length(&uris).unwrap_or(0) {
        let Ok(uri) = env.get_object_array_element(&uris, i) else {
            continue;
        };
        if let Ok(uri) = env.get_string(&JString::from(uri)) {
            list.push(String::from(uri));
        }
    }
    let payload = if kind == EventKind::FileDrop {
        EventPayload::FileDropAt {
            uris: list,
            page_position: point(px(x), px(y)),
        }
    } else {
        EventPayload::FileDrop(list)
    };
    if let Some(control) = host.control() {
        control.dispatch_event(id as NodeId, kind, payload);
    }
}

/// `Native.canvasImage`'s `failure`: the image could not be drawn or
/// encoded. `CanvasRender.java`'s `RENDER_FAILED`.
const RENDER_FAILED: jint = 0;
/// `Native.canvasImage`'s `failure`: the system could not make a bitmap
/// this large. `CanvasRender.java`'s `RENDER_TOO_LARGE`.
const RENDER_TOO_LARGE: jint = 1;

/// The failure `Native.canvasImage` reports: its `failure` kind
/// ([`RENDER_FAILED`], [`RENDER_TOO_LARGE`]; an unknown one is a plain
/// failure) and message.
fn render_failure(failure: jint, message: String) -> RenderFailure {
    match failure {
        RENDER_TOO_LARGE => RenderFailure::TooLarge(message),
        RENDER_FAILED => RenderFailure::Failed(message),
        _ => RenderFailure::Failed(message),
    }
}

/// The answer to an offscreen canvas render (`CanvasRender.java`): the
/// encoded image's bytes, or when they are null why not, `failure`
/// ([`RENDER_FAILED`], [`RENDER_TOO_LARGE`]) and `error`. The bytes cross
/// as a `byte[]`, never through the event map's boxed values.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_canvasImage(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    request: jint,
    bytes: JByteArray<'_>,
    failure: jint,
    error: JString<'_>,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let result = if bytes.is_null() {
        let error = (!error.is_null())
            .then(|| env.get_string(&error).ok().map(String::from))
            .flatten();
        Err(render_failure(
            failure,
            error.unwrap_or_else(|| "the canvas could not be drawn".into()),
        ))
    } else {
        env.convert_byte_array(&bytes)
            .map_err(|e| format!("the image could not be read: {e}").into())
    };
    if let Some(control) = host.control() {
        control.dispatch_event(
            nsh_core::ROOT_ID,
            EventKind::CanvasImage,
            EventPayload::CanvasImage {
                id: request as u32,
                result,
            },
        );
    }
}

/// Folds the box Java reports as numbers (`boundsX`, `boundsY`,
/// `boundsWidth`, `boundsHeight`, in dp) into the `bounds` of `onCaretMove`
/// (the caret) or `onSelectionChange` (the selected text).
fn fold_bounds(fields: &mut Vec<(&'static str, PayloadValue)>) {
    let mut sides = [0.0f32; 4];
    fields.retain(|(key, value)| {
        let slot = match *key {
            "boundsX" => 0,
            "boundsY" => 1,
            "boundsWidth" => 2,
            "boundsHeight" => 3,
            _ => return true,
        };
        if let PayloadValue::Number(n) = value {
            sides[slot] = *n as f32;
        }
        false
    });
    let [x, y, width, height] = sides;
    fields.push((
        "bounds",
        PayloadValue::Bounds(nsh_core::Bounds {
            origin: point(px(x), px(y)),
            size: size(px(width), px(height)),
        }),
    ));
}

/// `Audio.java`'s report as the core's [`EventPayload::Audio`]: `id` and
/// `kind` (`loaded`, `load`, `playing`, `paused`, `progress`, `buffer`,
/// `ended`, `failed`) with the fields that kind has (`durationMs`,
/// `positionMs`, `bytes`, `truncated`, `buffering`, `error`, `message`).
fn audio_payload(fields: &[(&'static str, PayloadValue)]) -> Option<EventPayload> {
    use std::time::Duration;

    use nsh_core::audio::{AudioError, AudioEvent};

    let get = |key: &str| fields.iter().find(|(k, _)| *k == key).map(|(_, v)| v);
    let number = |key: &str| match get(key) {
        Some(PayloadValue::Number(n)) => Some(*n),
        _ => None,
    };
    let flag = |key: &str| matches!(get(key), Some(PayloadValue::Bool(true)));
    let text = |key: &str| match get(key) {
        Some(PayloadValue::Str(s)) => Some(s.clone()),
        _ => None,
    };
    let millis = |key: &str| number(key).map(|n| Duration::from_millis(n.max(0.0) as u64));
    let id = number("id")? as u32;
    let event = match text("kind")?.as_str() {
        "loaded" => AudioEvent::Loaded {
            duration: millis("durationMs").unwrap_or_default(),
            bytes: number("bytes").unwrap_or(0.0).max(0.0) as u64,
            truncated: flag("truncated"),
        },
        "load" => AudioEvent::Load {
            duration: millis("durationMs"),
        },
        "playing" => AudioEvent::Playing,
        "paused" => AudioEvent::Paused,
        "progress" => AudioEvent::Progress {
            position: millis("positionMs").unwrap_or_default(),
            duration: millis("durationMs"),
        },
        "buffer" => AudioEvent::Buffer {
            buffering: flag("buffering"),
        },
        "ended" => AudioEvent::Ended,
        "failed" => AudioEvent::Failed {
            error: text("error")
                .and_then(|name| AudioError::from_name(&name))
                .unwrap_or(AudioError::Failed),
            message: text("message").unwrap_or_default(),
        },
        _ => return None,
    };
    Some(EventPayload::Audio { id, event })
}

/// An event with an object payload: `keys` and `values` (`Double`,
/// `Boolean` or `String`), or with a single `value` when `keys` is null.
/// Interns a Java event-map key to its static payload field name.
fn intern_event_key(key: &str) -> Option<&'static str> {
    Some(match key {
        "url" => "url",
        "title" => "title",
        "loading" => "loading",
        "canGoBack" => "canGoBack",
        "canGoForward" => "canGoForward",
        "data" => "data",
        "generation" => "generation",
        "message" => "message",
        "code" => "code",
        "duration" => "duration",
        "width" => "width",
        "height" => "height",
        "currentTime" => "currentTime",
        "isBuffering" => "isBuffering",
        "id" => "id",
        "state" => "state",
        "filename" => "filename",
        "path" => "path",
        "bytes" => "bytes",
        "index" => "index",
        "start" => "start",
        "end" => "end",
        "key" => "key",
        "loaded" => "loaded",
        "total" => "total",
        "error" => "error",
        "text" => "text",
        "dragging" => "dragging",
        // `ApplicationOpenText`'s subject (`nsh-core`'s
        // `share_text::SUBJECT`).
        "subject" => "subject",
        "has" => "has",
        // `Mounter.backProgress`'s steps (`BackProgressEvent::from_payload`).
        "phase" => "phase",
        "progress" => "progress",
        "edge" => "edge",
        // `Mounter.java`'s clipboard image and files answers
        // (`ClipboardAnswer::from_payload`).
        "request" => "request",
        "uri" => "uri",
        "files" => "files",
        "tooLarge" => "tooLarge",
        "opened" => "opened",
        "permission" => "permission",
        "shown" => "shown",
        "pressed" => "pressed",
        "reason" => "reason",
        "composing" => "composing",
        "boundsX" => "boundsX",
        "boundsY" => "boundsY",
        "boundsWidth" => "boundsWidth",
        "boundsHeight" => "boundsHeight",
        "kind" => "kind",
        "durationMs" => "durationMs",
        "positionMs" => "positionMs",
        "truncated" => "truncated",
        "buffering" => "buffering",
        "action" => "action",
        "target" => "target",
        "value" => "value",
        // `SelectableView.report`'s ends, under the keys the core
        // reads them by.
        other => nsh_core::selection::END_FIELDS
            .iter()
            .flat_map(|&(node, offset)| [node, offset])
            .find(|&field| field == other)?,
    })
}

/// A Java string, or `None` for null.
fn java_string(env: &mut JNIEnv<'_>, s: &JString<'_>) -> Option<String> {
    if s.is_null() {
        return None;
    }
    env.get_string(s).ok().map(String::from)
}

/// Web view `id`'s page started a download (see `Native.downloadOffer`).
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
extern "system" fn Java_com_longbridge_nsh_Native_downloadOffer(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    download: JString<'_>,
    url: JString<'_>,
    filename: JString<'_>,
    mime_type: JString<'_>,
    source: JString<'_>,
) {
    use nsh_core::webview::{self, DownloadOffer, WebDownloadSource};
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let (Some(download), Some(url)) = (
        java_string(&mut env, &download),
        java_string(&mut env, &url),
    ) else {
        return;
    };
    let source = match java_string(&mut env, &source).as_deref() {
        Some("request") => WebDownloadSource::Request,
        _ => WebDownloadSource::None,
    };
    let offer = DownloadOffer {
        id: download,
        url,
        filename: java_string(&mut env, &filename).unwrap_or_default(),
        mime_type: java_string(&mut env, &mime_type),
        // Not the WebView's length: maybe a compressed one, and the core
        // holds the file to a declared size.
        bytes: None,
        // The listener does not say how the page asked.
        method: None,
        source,
    };
    if let Some(control) = host.control() {
        control.dispatch_event(
            id as NodeId,
            EventKind::DownloadOffer,
            webview::download_offer(&offer),
        );
    }
}

/// A download of web view `id` received bytes (see `Native.downloadProgress`).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_downloadProgress(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    download: JString<'_>,
    received: jlong,
) {
    use nsh_core::webview::{self, DownloadProgress};
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(download) = java_string(&mut env, &download) else {
        return;
    };
    let progress = DownloadProgress {
        id: download,
        received: received.max(0) as u64,
    };
    if let Some(control) = host.control() {
        control.dispatch_event(
            id as NodeId,
            EventKind::DownloadProgress,
            webview::download_progress(&progress),
        );
    }
}

/// A download of web view `id` stopped writing (see `Native.downloadEnd`).
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
extern "system" fn Java_com_longbridge_nsh_Native_downloadEnd(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    download: JString<'_>,
    finished: jboolean,
    bytes: jlong,
    code: JString<'_>,
    message: JString<'_>,
) {
    use nsh_core::webview::{self, DownloadEnd, DownloadOutcome};
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(download) = java_string(&mut env, &download) else {
        return;
    };
    let outcome = if finished != 0 {
        DownloadOutcome::Finished {
            bytes: bytes.max(0) as u64,
        }
    } else {
        DownloadOutcome::Failed {
            code: java_string(&mut env, &code),
            message: java_string(&mut env, &message).unwrap_or_default(),
        }
    };
    let end = DownloadEnd {
        id: download,
        outcome,
    };
    if let Some(control) = host.control() {
        control.dispatch_event(
            id as NodeId,
            EventKind::DownloadEnd,
            webview::download_end(&end),
        );
    }
}

/// The core's web view request was carried out (see `Native.webViewReply`).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_webViewReply(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    request: JString<'_>,
    error: JString<'_>,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    // The id the core gave, written in decimal (`encode.rs`).
    let Some(request) = java_string(&mut env, &request).and_then(|r| r.parse::<u64>().ok()) else {
        return;
    };
    let result = match java_string(&mut env, &error) {
        Some(error) => Err(error),
        None => Ok(nsh_core::JsonValue::Null),
    };
    if let Some(control) = host.control() {
        control.dispatch_event(
            id as NodeId,
            EventKind::WebViewReply,
            nsh_core::webview::reply(request, result),
        );
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_eventMap(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    kind: jint,
    keys: jni::objects::JObjectArray<'_>,
    values: jni::objects::JObjectArray<'_>,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(kind) = encode::kind_from(kind) else {
        return;
    };
    let read = |env: &mut JNIEnv<'_>, i: i32| -> Option<PayloadValue> {
        let v = env.get_object_array_element(&values, i).ok()?;
        if v.is_null() {
            return Some(PayloadValue::Null);
        }
        if env.is_instance_of(&v, "java/lang/String").ok()? {
            let s: String = env.get_string(&JString::from(v)).ok()?.into();
            return Some(PayloadValue::Str(s));
        }
        if env.is_instance_of(&v, "java/lang/Boolean").ok()? {
            let b = env
                .call_method(&v, "booleanValue", "()Z", &[])
                .ok()?
                .z()
                .ok()?;
            return Some(PayloadValue::Bool(b));
        }
        let n = env
            .call_method(&v, "doubleValue", "()D", &[])
            .ok()?
            .d()
            .ok()?;
        Some(PayloadValue::Number(n))
    };
    let payload = if kind == EventKind::FileRequest {
        // "id", "error", and repeated "path" keys: no path separator can
        // be mistaken for a filename character, including newlines.
        let len = if keys.is_null() {
            0
        } else {
            env.get_array_length(&keys).unwrap_or(0)
        };
        let mut id = None;
        let mut error = None;
        let mut paths = Vec::new();
        for i in 0..len {
            let Ok(key) = env.get_object_array_element(&keys, i) else {
                continue;
            };
            let Ok(key) = env.get_string(&JString::from(key)).map(String::from) else {
                continue;
            };
            let Some(v) = read(&mut env, i) else {
                continue;
            };
            match (key.as_str(), v) {
                ("id", PayloadValue::Number(n)) => id = Some(n as u32),
                ("error", PayloadValue::Str(message)) => error = Some(message),
                ("path", PayloadValue::Str(path)) => paths.push(path.into()),
                ("error", PayloadValue::Null) => {}
                _ => {}
            }
        }
        // Without an id an answer could only land on request 0: drop the
        // event instead of letting a stray one finish another request.
        let Some(id) = id else {
            return;
        };
        EventPayload::FileRequest { id, paths, error }
    } else if keys.is_null() {
        match read(&mut env, 0) {
            Some(v) => EventPayload::Value(v),
            None => EventPayload::None,
        }
    } else {
        let len = env.get_array_length(&keys).unwrap_or(0);
        let mut fields = Vec::with_capacity(len as usize);
        for i in 0..len {
            let Ok(key) = env.get_object_array_element(&keys, i) else {
                continue;
            };
            let Ok(key) = env.get_string(&JString::from(key)).map(String::from) else {
                continue;
            };
            // Payload keys are static: intern the known ones.
            let Some(key) = intern_event_key(&key) else {
                continue;
            };
            if let Some(v) = read(&mut env, i) {
                fields.push((key, v));
            }
        }
        // An area's selection without a place, and an input's, have none.
        if fields.iter().any(|(key, _)| *key == "boundsX") {
            fold_bounds(&mut fields);
        }
        if kind == EventKind::Audio {
            // `Audio.java`'s reports are the core's own typed events.
            match audio_payload(&fields) {
                Some(payload) => payload,
                None => return,
            }
        } else {
            EventPayload::Map(fields)
        }
    };
    if kind == EventKind::WebEvaluation {
        let generation = match &payload {
            EventPayload::Map(fields) => fields.iter().find_map(|(key, value)| match value {
                PayloadValue::Str(value) if *key == "generation" => value.parse::<u64>().ok(),
                _ => None,
            }),
            _ => None,
        };
        // Check and capture the control under the same lock load() uses
        // to replace it: a late callback can only reach its own engine.
        let control = {
            let engine = host.engine.lock().expect("engine");
            (generation == Some(host.web_generation.load(Ordering::Relaxed)))
                .then(|| engine.as_ref().map(Engine::control))
                .flatten()
        };
        if let Some(control) = control {
            control.dispatch_event(id as NodeId, kind, payload);
        }
        return;
    }
    match host.control() {
        Some(control) => control.dispatch_event(id as NodeId, kind, payload),
        // A link or a share before the app runs (the launch intent's): the
        // engine that starts next applies it.
        None if matches!(kind, EventKind::UrlScheme | EventKind::ShareText) => {
            let mut early = host.early_events.lock().expect("early events");
            // As many of each kind as the core keeps for a listener, the
            // oldest of that kind dropped: links never push out a share.
            let max = match kind {
                EventKind::ShareText => nsh_core::share_text::MAX_PENDING,
                _ => nsh_core::url_scheme::MAX_PENDING,
            };
            if early.iter().filter(|(k, _)| *k == kind).count() == max
                && let Some(oldest) = early.iter().position(|(k, _)| *k == kind)
            {
                early.remove(oldest);
            }
            early.push((kind, payload));
        }
        None => {}
    }
}

/// Finishes animations, dispatches animated slots for live Rust components,
/// and returns any remaining float outputs for Java.
fn finish_outputs(
    env: &mut JNIEnv<'_>,
    host: &Host,
    mut ui: std::sync::MutexGuard<'_, UiAnimation>,
) -> jfloatArray {
    finish(host, &mut ui);
    let mut anim_updates = Vec::new();
    let out = {
        let comps = host.components.lock().unwrap_or_else(|e| e.into_inner());
        ui.outputs(|id, slot, value| {
            if comps.has_instance(id) {
                anim_updates.push((id, slot, value));
                true
            } else {
                false
            }
        })
    };
    drop(ui);
    crate::component::apply_animated_slots(env, host, &anim_updates);
    floats(env, &out)
}

/// Applies the animation items of batches up to `seq` (already applied by
/// Java) and returns the bound values.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_afterBatch(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    seq: jlong,
) -> jfloatArray {
    // The view can be destroyed during its own batch (a command closes the
    // page synchronously); there is nothing left to bind.
    if handle == 0 {
        return floats(&env, &[]);
    }
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let mut items = Vec::new();
    {
        let mut queue = host.animation_queue.lock().expect("queue");
        while queue.front().is_some_and(|(s, _)| *s <= seq as u64) {
            items.extend(queue.pop_front().expect("front").1);
        }
    }
    // The batch let go of these pixel buffers' views: nothing asks for
    // their bitmaps again (each buffer's URI is its own).
    loop {
        let gone = {
            let mut queue = host.gone_pixels.lock().expect("gone pixels");
            match queue.front().is_some_and(|(s, _)| *s <= seq as u64) {
                true => queue.pop_front().map(|(_, uris)| uris),
                false => None,
            }
        };
        let Some(gone) = gone else { break };
        for uri in gone {
            crate::image_cache::forget_pixels(&uri);
        }
    }
    let mut anim_updates = Vec::new();
    let (unavailable, outputs_vec) = {
        let mut ui = host.ui.lock().expect("ui");
        for item in items {
            ui.apply(item);
        }
        finish(host, &mut ui);
        let unavailable = ui.shaders.take_unavailable();
        let comps = host.components.lock().unwrap_or_else(|e| e.into_inner());
        let out = ui.outputs(|id, slot, value| {
            if comps.has_instance(id) {
                anim_updates.push((id, slot, value));
                true
            } else {
                false
            }
        });
        (unavailable, out)
    };
    crate::component::apply_animated_slots(&mut env, host, &anim_updates);
    crate::component::clear_through(host, seq as u64);
    let outputs = floats(&env, &outputs_vec);
    // No GPU for the shader views just mounted: the app hears it
    // (`shadersAvailable()`).
    if unavailable && let Some(control) = host.control() {
        control.shaders_unavailable();
    }
    outputs
}

/// Runs the next function the app asked to run on the UI thread
/// ([`MountSink::run_on_main_thread`]). On the UI thread.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_runMainThreadTasks(
    _env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    // One post per task, so a task never runs ahead of a batch posted after an earlier task.
    let task = host
        .main_thread_tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pop_front();
    if let Some(task) = task {
        // A module's UI-thread function: this surface is current while it
        // runs (`crate::native_view`, `crate::presenting_activity`).
        crate::presenting::run_for(host.view.clone(), host.flattener.clone(), || task.run());
    }
}

/// Whether `NSH_FPS` asks for the performance monitor at launch
/// (`nsh_engine::perf::enabled_by_env`): `nsh run --fps` and `nsh test
/// --fps` set it with an `nsh.env.NSH_FPS` extra.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_perfMonitorAtLaunch(
    _: JNIEnv<'_>,
    _: JClass<'_>,
) -> jboolean {
    nsh_engine::perf::enabled_by_env().into()
}

/// Starts or stops the performance monitor (`NshView.setMeasuring`, UI
/// thread): the running engine records its commits in it, and Java times
/// the UI thread's work and closes its frames while it runs.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_perfMonitor(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    on: jboolean,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let monitor = {
        let mut fps = host.fps.lock().unwrap_or_else(|e| e.into_inner());
        match (on != 0, fps.is_some()) {
            (true, false) => {
                let started = crate::fps::Fps::new();
                let monitor = started.monitor.clone();
                *fps = Some(started);
                Some(monitor)
            }
            (false, true) => {
                *fps = None;
                None
            }
            _ => return,
        }
    };
    if let Some(control) = host.control() {
        control.set_perf_monitor(monitor);
    }
}

/// The UI thread spent `nanos` on `kind` of work (`NshView.PERF_*`) while
/// the performance monitor runs; `changed`: what the screen shows changed.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_perfWork(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    kind: jint,
    nanos: jlong,
    changed: jboolean,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(work) = crate::fps::Work::from_java(kind) else {
        return;
    };
    if let Some(fps) = &mut *host.fps.lock().unwrap_or_else(|e| e.into_inner()) {
        fps.worked(
            work,
            std::time::Duration::from_nanos(nanos.max(0) as u64),
            changed != 0,
        );
    }
}

/// The display refreshed while the performance monitor runs (its own
/// `Choreographer` frame callback); `period_nanos`: the display's refresh
/// period.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_perfVsync(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    period_nanos: jlong,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    if let Some(fps) = &mut *host.fps.lock().unwrap_or_else(|e| e.into_inner()) {
        fps.refreshed(std::time::Duration::from_nanos(period_nanos.max(0) as u64));
    }
}

/// A `Choreographer` frame (nanoseconds).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_tick(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    frame_nanos: jlong,
) -> jfloatArray {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let mut anim_updates = Vec::new();
    let mut refusals = Vec::new();
    let mut gpu_events = Vec::new();
    let out = {
        let mut ui = host.ui.lock().expect("ui");
        let now = host.epoch.elapsed().as_secs_f64();
        let vsync = if frame_nanos > 0 {
            frame_nanos as f64 * 1e-9
        } else {
            now
        };
        let mut out = if !ui.should_tick(vsync) {
            vec![if ui.animating() { 1.0 } else { 0.0 }]
        } else {
            let changed = ui.tick(now, vsync);
            finish(host, &mut ui);
            // A frame only shader views asked for: no bound value moved.
            let mut out = if changed || ui.animating() {
                let comps = host.components.lock().unwrap_or_else(|e| e.into_inner());
                ui.outputs(|id, slot, value| {
                    if comps.has_instance(id) {
                        anim_updates.push((id, slot, value));
                        true
                    } else {
                        false
                    }
                })
            } else {
                vec![0.0]
            };
            let shading = ui.shaders.render(host.view.as_obj(), &mut refusals);
            out[0] = if ui.animating() || shading { 1.0 } else { 0.0 };
            out
        };
        // GPU views on every frame, capped animations or not: their render
        // thread renders, this only asks for it and takes their events.
        if ui.gpu.tick(host.view.as_obj(), &mut gpu_events) {
            out[0] = 1.0;
        }
        out
    };
    if !gpu_events.is_empty()
        && let Some(control) = host.control()
    {
        for (id, name, data) in gpu_events {
            control.dispatch_event(
                id,
                EventKind::NativeEvent,
                EventPayload::Native { name, data },
            );
        }
    }
    if !refusals.is_empty()
        && let Some(control) = host.control()
    {
        for (id, revision, first_frame) in refusals {
            if first_frame {
                control.shader_first_frame(id, revision);
            } else {
                control.shader_pipeline_refused(id, revision);
            }
        }
    }
    crate::component::apply_animated_slots(&mut env, host, &anim_updates);
    floats(&env, &out)
}

/// Shader view `id` (`Box.java`) is `width` × `height` pixels: its next
/// frame is rendered at that size. Whether frames should come
/// (`NshView.requestFrames`).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_shaderSize(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    width: jint,
    height: jint,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let mut ui = host.ui.lock().expect("ui");
    ui.shaders
        .resized(id as u32, width, height, host.density.get());
    ui.shaders.wants_frame().into()
}

/// Shader view `id`'s frames go to `surface` (its `TextureView`'s
/// `Surface`) with no read-back, or are read back again (null). Whether they
/// are presented to it.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_shaderWindow(
    env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    surface: JObject<'_>,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let window = if surface.is_null() {
        None
    } else {
        match crate::shader::NativeWindow::from_surface(&env, &surface) {
            Some(w) => Some(w),
            None => return false.into(),
        }
    };
    let mut ui = host.ui.lock().expect("ui");
    ui.shaders.set_window(id as u32, window).into()
}

/// GPU view `id`'s texture (`Box.java`) is `width` × `height` pixels: its
/// frames are rendered at that size. Whether frames should come
/// (`NshView.requestFrames`).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_gpuSize(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    width: jint,
    height: jint,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let mut ui = host.ui.lock().expect("ui");
    ui.gpu
        .resized(id as NodeId, width, height, host.density.get());
    ui.gpu.wants_frame().into()
}

/// GPU view `id`'s frames go to `surface` (its `TextureView`'s `Surface`,
/// `width` × `height` pixels), or to none (null: the texture's surface is
/// gone). The render thread renders into a new window at once. Whether
/// frames should come (`NshView.requestFrames`).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_gpuWindow(
    env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    surface: JObject<'_>,
    width: jint,
    height: jint,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let window = if surface.is_null() {
        None
    } else {
        crate::shader::NativeWindow::from_surface(&env, &surface)
    };
    let mut ui = host.ui.lock().expect("ui");
    if window.is_some() {
        ui.gpu
            .resized(id as NodeId, width, height, host.density.get());
    }
    ui.gpu.set_window(id as NodeId, window);
    ui.gpu.wants_frame().into()
}

/// Keeps the virtual list rows holding nodes `ids` rendered wherever they
/// scroll (a text selection's ends); none lets go.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_keepRendered(
    env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    ids: jni::objects::JIntArray<'_>,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let len = env.get_array_length(&ids).unwrap_or(0).max(0) as usize;
    let mut nodes = vec![0; len];
    if env.get_int_array_region(&ids, 0, &mut nodes).is_err() {
        return;
    }
    if let Some(control) = host.control() {
        control.keep_rendered(nodes.into_iter().map(|id| id as NodeId).collect());
    }
}

/// The bytes of a direct `ByteBuffer` (empty when it is not one).
fn direct_bytes<'a>(env: &JNIEnv<'_>, buffer: &'a JObject<'_>) -> &'a [u8] {
    if buffer.is_null() {
        return &[];
    }
    let buffer = <&jni::objects::JByteBuffer>::from(buffer);
    match (
        env.get_direct_buffer_address(buffer),
        env.get_direct_buffer_capacity(buffer),
    ) {
        // SAFETY: Java keeps the buffer alive and unchanged during the call.
        (Ok(ptr), Ok(len)) if !ptr.is_null() => unsafe { std::slice::from_raw_parts(ptr, len) },
        _ => &[],
    }
}

/// Shader view `id`'s picture of `input` (0 content, 1 backdrop, 2 from,
/// 3 to): `height` rows of `width` premultiplied RGBA pixels in `pixels`,
/// `stride` bytes apart (null: none). Whether frames should come.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
extern "system" fn Java_com_longbridge_nsh_Native_shaderInput(
    env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    input: jint,
    pixels: JObject<'_>,
    width: jint,
    height: jint,
    stride: jint,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(&input) = nsh_core::shader::ShaderInput::ALL.get(input.max(0) as usize) else {
        return 0;
    };
    let bytes = direct_bytes(&env, &pixels);
    let (w, h, stride) = (
        width.max(0) as u32,
        height.max(0) as u32,
        stride.max(0) as u32,
    );
    let picture =
        crate::shader::picture_fits(bytes.len(), w, h, stride).then_some((bytes, w, h, stride));
    let mut ui = host.ui.lock().expect("ui");
    ui.shaders.input(id as u32, input, picture);
    ui.shaders.wants_frame().into()
}

/// Shader view `id`'s transition starts, `ms` long (its `from` picture came
/// first). Whether it runs (false without a GPU: the children show as they
/// are); Java then asks for frames.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_shaderTransition(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    ms: jfloat,
    reverse: jboolean,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let mut ui = host.ui.lock().expect("ui");
    let duration = std::time::Duration::from_secs_f32(ms.max(0.0) / 1000.0);
    if reverse != 0 {
        return ui.shaders.reverse_transition(id as u32).into();
    }
    ui.shaders.start_transition(id as u32, duration).into()
}

/// Page or dialog `page` comes or goes (`reverse`) through its
/// `transitionShader` over view `key` (its stack, or the dialog), `width` ×
/// `height` pixels: `from` its lower side, `to` its upper side (RGBA rows
/// `stride` bytes apart). Whether it runs (false: the platform's own
/// animation, as when the user asks for less motion); Java then asks for
/// frames.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
extern "system" fn Java_com_longbridge_nsh_Native_navTransition(
    env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    key: jint,
    page: jint,
    width: jint,
    height: jint,
    from: JObject<'_>,
    from_stride: jint,
    to: JObject<'_>,
    to_stride: jint,
    reverse: jboolean,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let (from, to) = (direct_bytes(&env, &from), direct_bytes(&env, &to));
    let (w, h) = (width.max(0) as u32, height.max(0) as u32);
    let (fs, ts) = (from_stride.max(0) as u32, to_stride.max(0) as u32);
    let fits = crate::shader::picture_fits;
    if !fits(from.len(), w, h, fs) || !fits(to.len(), w, h, ts) {
        return 0;
    }
    let reduce_motion = host.environment.lock().expect("environment").reduce_motion;
    let mut ui = host.ui.lock().expect("ui");
    let runs = ui.shaders.nav_transition(
        key as u32,
        page as u32,
        (width, height),
        host.density.get(),
        (from, fs),
        (to, ts),
        reverse != 0,
        reduce_motion,
    );
    runs.into()
}

/// The page or dialog transition over view `key` ends at once (a change
/// that starts while it runs ended it): no more frames come for it.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_navTransitionEnd(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    key: jint,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    host.ui.lock().expect("ui").shaders.end_nav(key as u32);
}

/// A scroll view moved: the engine (lists) and its scroll value learn the
/// offset. Returns bound values when a scroll value changed, else null.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_scroll(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    x: jfloat,
    y: jfloat,
    applied: jint,
) -> jfloatArray {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    if let Some(control) = host.control() {
        control.scroll(id as NodeId, point(px(x), px(y)), applied as u32);
    }
    let mut ui = host.ui.lock().expect("ui");
    if !ui.scrolled(id as u32, x, y) {
        return std::ptr::null_mut();
    }
    finish_outputs(&mut env, host, ui)
}

/// A multiline input's text scrolled, or its text or size changed, while a
/// bar of the app's follows it (`InputConfig::report_scroll`): the engine
/// learns the offset, the text's size and the viewport's (points).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_inputScroll(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    y: jfloat,
    content_width: jfloat,
    content_height: jfloat,
    width: jfloat,
    height: jfloat,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    if let Some(control) = host.control() {
        control.input_scroll(
            id as NodeId,
            point(px(0.0), px(y)),
            size(px(content_width), px(content_height)),
            size(px(width), px(height)),
        );
    }
}

/// A vertical scroll view is pulled `distance` (points) past its top: its
/// pull value learns it. Returns bound values when one changed, else null.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_pull(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    distance: jfloat,
) -> jfloatArray {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let mut ui = host.ui.lock().expect("ui");
    if !ui.pulled(id as u32, distance) {
        return std::ptr::null_mut();
    }
    finish_outputs(&mut env, host, ui)
}

/// A scroll view came to rest: the snapping values that follow its scroll
/// value settle. Returns bound values when one starts moving, else null.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_scrollEnded(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
) -> jfloatArray {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let mut ui = host.ui.lock().expect("ui");
    if !ui.scroll_ended(id as u32) {
        return std::ptr::null_mut();
    }
    finish_outputs(&mut env, host, ui)
}

/// A zoomable scroll view's zoom scale changed (before its offset report).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_zoom(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    scale: jfloat,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    if let Some(control) = host.control() {
        control.zoom(id as NodeId, scale);
    }
}

/// The stack popped page `id` itself and moved its heroes back into their
/// sources (`HeroFlight`): sent before the page's `Dismiss`, on the same
/// queue, so taking the page out moves none of them again.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_heroesReturned(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    if let Some(control) = host.control() {
        control.heroes_returned(id as NodeId);
    }
}

/// Whether view `id` follows drags (it has `pan` values).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_hasPan(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    host.ui.lock().expect("ui").has_pan(id as u32).into()
}

/// A drag on view `id`: `state` 0 began, 1 moved, 2 ended, 3 cancelled;
/// translation and velocity in points (per second), from where the finger
/// went down in the root view, `(ox, oy)`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
extern "system" fn Java_com_longbridge_nsh_Native_pan(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    state: jint,
    tx: jfloat,
    ty: jfloat,
    vx: jfloat,
    vy: jfloat,
    ox: jfloat,
    oy: jfloat,
) -> jfloatArray {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let control = host.control();
    let mut ui = host.ui.lock().expect("ui");
    if state == 0 {
        ui.pan_began(id as u32);
    }
    if state <= 1 {
        ui.pan_moved(id as u32, tx, ty);
    }
    let (value_x, value_y) = ui.pan_values(id as u32);
    let origin = point(px(ox), px(oy));
    let payload = if state == 3 {
        EventPayload::PanCancelled {
            origin,
            translation: point(px(tx), px(ty)),
            velocity_x: vx,
            velocity_y: vy,
            value_x: value_x.map(Points),
            value_y: value_y.map(Points),
        }
    } else {
        EventPayload::Pan {
            origin,
            translation: point(px(tx), px(ty)),
            velocity_x: vx,
            velocity_y: vy,
            value_x: value_x.map(Points),
            value_y: value_y.map(Points),
        }
    };
    match (state, &control) {
        (0, Some(c)) => c.dispatch_event(id as NodeId, EventKind::PanStart, payload),
        (1, _) | (_, None) => {}
        (_, Some(c)) => c.dispatch_event(id as NodeId, EventKind::PanEnd, payload),
    }
    finish_outputs(&mut env, host, ui)
}

/// A pinch (`rotation` false, `amount` the scale) or two-finger rotation
/// (`amount` in degrees) on view `id`: `state` 0 began, 1 moved, 2 ended,
/// 3 cancelled.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_transformGesture(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    rotation: jboolean,
    state: jint,
    amount: jfloat,
    velocity: jfloat,
) -> jfloatArray {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let rotation = rotation != 0;
    let (start, end, key) = if rotation {
        (EventKind::RotationStart, EventKind::RotationEnd, "rotation")
    } else {
        (EventKind::PinchStart, EventKind::PinchEnd, "scale")
    };
    let payload = EventPayload::Map(vec![
        (key, PayloadValue::Number(amount as f64)),
        ("velocity", PayloadValue::Number(velocity as f64)),
    ]);
    let control = host.control();
    let mut ui = host.ui.lock().expect("ui");
    match state {
        0 => {
            ui.transform_began(id as u32, rotation);
            ui.transform_moved(id as u32, rotation, amount);
            if let Some(c) = &control {
                c.dispatch_event(id as NodeId, start, payload);
            }
        }
        1 => ui.transform_moved(id as u32, rotation, amount),
        _ => {
            if let Some(c) = &control {
                c.dispatch_event(id as NodeId, end, payload);
            }
        }
    }
    finish_outputs(&mut env, host, ui)
}

/// The platform shows root `id` (a modal) at `width` x `height` dp, with
/// insets covered by system UI.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_rootSize(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    width: jfloat,
    height: jfloat,
    top: jfloat,
    right: jfloat,
    bottom: jfloat,
    left: jfloat,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    if let Some(control) = host.control() {
        control.set_root_size(
            id as NodeId,
            Size::new(Points(width), Points(height)),
            nsh_core::EdgeInsets {
                top: px(top),
                right: px(right),
                bottom: px(bottom),
                left: px(left),
            },
        );
    }
}

/// Interaction states of a view the core tracks (`active:`, `hover:`, `focus:`).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_states(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    states: jint,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    if let Some(control) = host.control() {
        control.set_states(id as u32, states as u16);
    }
}

/// A display frame began after `NshView.requestJsFrame`.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_frame(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    if let Some(control) = host.control() {
        control.frame();
    }
}

/// Reports finished animations to JS.
fn finish(host: &Host, ui: &mut UiAnimation) {
    if ui.finished.is_empty() {
        return;
    }
    if let Some(control) = host.control() {
        control.animations_finished(std::mem::take(&mut ui.finished));
    } else {
        ui.finished.clear();
    }
}

fn floats(env: &JNIEnv<'_>, values: &[f32]) -> jfloatArray {
    let Ok(array) = env.new_float_array(values.len() as i32) else {
        return std::ptr::null_mut();
    };
    if env.set_float_array_region(&array, 0, values).is_err() {
        return std::ptr::null_mut();
    }
    array.into_raw()
}

/// The images picked for a pick (`Picker.java`'s answer), prepared as the
/// pick asked.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_picked(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    names: jni::objects::JObjectArray<'_>,
    types: jni::objects::JObjectArray<'_>,
    data: jni::objects::JObjectArray<'_>,
    max_dimension: jint,
    quality: jfloat,
    current: jboolean,
) {
    // The pick's request, as `encode.rs` sent it to `Picker.java`.
    let mut request = nsh_core::picker::PickRequest::default();
    request.max_dimension =
        (max_dimension > 0).then_some(nsh_core::geometry::DevicePixels(max_dimension));
    request.quality = (quality >= 0.0).then_some(nsh_core::geometry::Percentage(quality));
    if current != 0 {
        request.format = nsh_core::picker::PickFormat::Current;
    }
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let count = env.get_array_length(&data).unwrap_or(0).max(0);
    let string = |env: &mut JNIEnv<'_>, array: &jni::objects::JObjectArray<'_>, i: i32| {
        env.get_object_array_element(array, i)
            .ok()
            .filter(|v| !v.is_null())
            .and_then(|v| env.get_string(&JString::from(v)).ok().map(String::from))
            .unwrap_or_default()
    };
    let mut files = Vec::with_capacity(count as usize);
    for i in 0..count {
        let name = string(&mut env, &names, i);
        let mime = string(&mut env, &types, i);
        let Ok(bytes) = env.get_object_array_element(&data, i) else {
            continue;
        };
        // Prepared in a frame of its own for the local references reading
        // it makes.
        let prepared = env.with_local_frame(8, |env| {
            Ok::<_, jni::errors::Error>(crate::picker::prepare_picked(
                env,
                JByteArray::from(bytes),
                &name,
                &mime,
                &request,
            ))
        });
        if let Ok(Some(file)) = prepared {
            files.push(file);
        }
    }
    dispatch_picked(host, id, files);
}

/// The files picked for a pick of files (`Picker.java`'s answer), opened:
/// read here into native memory, at most `max_bytes` each; a larger one, or
/// one memory cannot hold, answers with its name and size only
/// ([`nsh_core::picker::PickedStatus::TooLarge`]).
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
extern "system" fn Java_com_longbridge_nsh_Native_pickedFiles(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    names: jni::objects::JObjectArray<'_>,
    types: jni::objects::JObjectArray<'_>,
    fds: jni::objects::JIntArray<'_>,
    offsets: jni::objects::JLongArray<'_>,
    lengths: jni::objects::JLongArray<'_>,
    max_bytes: jint,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let max = u64::try_from(max_bytes).unwrap_or(0);
    let files =
        crate::picker::read_opened_files(&mut env, &names, &types, &fds, &offsets, &lengths, max)
            .into_iter()
            .map(|file| match file.read {
                crate::picker::Opened::Read(bytes) => nsh_core::picker::PickedFile::new(
                    file.name,
                    file.mime,
                    nsh_core::ImageData::new(bytes),
                ),
                crate::picker::Opened::TooLarge(len) => {
                    log::warn!("the picked {} is not read: {len} bytes", file.name);
                    nsh_core::picker::PickedFile::too_large(file.name, file.mime, len)
                }
            })
            .collect();
    dispatch_picked(host, id, files);
}

/// Answers pick `id` with `files`.
fn dispatch_picked(host: &Host, id: jint, files: Vec<nsh_core::picker::PickedFile>) {
    if let Some(control) = host.control() {
        control.dispatch_event(
            nsh_core::ROOT_ID,
            EventKind::Pick,
            EventPayload::Picked {
                id: id as u32,
                files,
            },
        );
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_componentEvent(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    name: JString<'_>,
    json: JString<'_>,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Ok(name) = env.get_string(&name).map(String::from) else {
        return;
    };
    let data = if json.is_null() {
        nsh_core::JsonValue::Null
    } else {
        match env.get_string(&json).map(String::from) {
            Ok(json) => serde_json::from_str(&json).unwrap_or_else(|err| {
                log::error!("component event data is not JSON: {err}");
                nsh_core::JsonValue::Null
            }),
            Err(_) => return,
        }
    };
    if let Some(control) = host.control() {
        control.dispatch_event(
            id as NodeId,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: name.into(),
                data,
            },
        );
    }
}

/// A registered native component's own size (dp).
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_componentSize(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    id: jint,
    width: jfloat,
    height: jfloat,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    if let Some(control) = host.control() {
        control.set_component_size(id as NodeId, Size::new(Points(width), Points(height)));
    }
}

/// A Java string argument, `None` for null.
fn optional_string(env: &mut JNIEnv<'_>, s: &JString<'_>) -> Option<String> {
    if s.is_null() {
        return None;
    }
    env.get_string(s).ok().map(String::from)
}

/// JSON text from Java (null: `null`), or why it is not JSON.
fn json_value(
    env: &mut JNIEnv<'_>,
    json: &JString<'_>,
    what: &str,
) -> Result<nsh_core::JsonValue, String> {
    match optional_string(env, json) {
        None => Ok(nsh_core::JsonValue::Null),
        Some(text) => {
            serde_json::from_str(&text).map_err(|err| format!("{what} is not JSON: {err}"))
        }
    }
}

/// The launch parameters of the apps loaded from now on (`host.params`):
/// a JSON object (null: none). False when it is not one.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_setHostParams(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    json: JString<'_>,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    match json_value(&mut env, &json, "the parameters") {
        Ok(nsh_core::JsonValue::Null) => host.host.set_params(serde_json::Map::new()),
        Ok(nsh_core::JsonValue::Object(params)) => host.host.set_params(params),
        Ok(_) => {
            log::error!("the parameters are a JSON object");
            return 0;
        }
        Err(err) => {
            log::error!("{err}");
            return 0;
        }
    }
    1
}

/// Sends event `name` with `json` data (null: `null`) to the running app
/// (`host.on`). False when the name or the data is invalid.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_sendHostEvent(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    name: JString<'_>,
    json: JString<'_>,
) -> jboolean {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(name) = optional_string(&mut env, &name) else {
        return 0;
    };
    let sent =
        json_value(&mut env, &json, "the event data").and_then(|data| host.host.send(name, data));
    match sent {
        Ok(()) => 1,
        Err(err) => {
            log::error!("{err}");
            0
        }
    }
}

/// `NshView` handles the app's calls and posts of `name` (`handled`), or no
/// longer does: the channel hands them to `NshView.hostMessage` on the
/// engine thread, which runs the Java handler on the UI thread.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_setHostHandler(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    name: JString<'_>,
    handled: jboolean,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    let Some(name) = optional_string(&mut env, &name) else {
        return;
    };
    if handled == 0 {
        return host.host.remove_handler(&name);
    }
    // The view's reference, not the host's: the channel the host owns keeps
    // the handler.
    let view = host.view.clone();
    host.host.handle(name.clone(), move |mut call| {
        let json = call.take_data().to_string();
        let call = if call.is_post() {
            0
        } else {
            Box::into_raw(Box::new(call)) as jlong
        };
        let delivered = with_env(|env| {
            let name = env.new_string(&name)?;
            let json = env.new_string(&json)?;
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_method_unchecked(
                    view.as_obj(),
                    java().view_host_message,
                    ReturnType::Primitive(Primitive::Void),
                    &[
                        JValue::Object(&name).as_jni(),
                        JValue::Object(&json).as_jni(),
                        JValue::Long(call).as_jni(),
                    ],
                )
            }
            .map(|_| true)
        });
        if !delivered && call != 0 {
            // Java never got it: the call fails rather than waits.
            // SAFETY: made above and not handed over.
            drop(unsafe { Box::from_raw(call as *mut nsh_engine::HostCall) });
        }
    });
}

/// Answers a call `NshView.hostMessage` got (`json`, or `error` when it
/// failed) and frees it. Any thread.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_hostReply(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    call: jlong,
    json: JString<'_>,
    error: JString<'_>,
) {
    if call == 0 {
        return;
    }
    // SAFETY: a call `setHostHandler`'s handler handed to Java, answered once.
    let call = unsafe { Box::from_raw(call as *mut nsh_engine::HostCall) };
    let result = match optional_string(&mut env, &error) {
        Some(message) => Err(message),
        None => json_value(&mut env, &json, "the answer"),
    };
    call.reply(result);
}

/// `NshView` takes the URLs the app opens first (`handled`), or no longer
/// does: the channel hands them to `NshView.openUrlMessage` on the engine
/// thread, which runs the Java handler on the UI thread and answers with
/// `openUrlReply`.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_setOpenUrlHandler(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
    handled: jboolean,
) {
    // SAFETY: Java passes its live handle.
    let host = unsafe { host(handle) };
    if handled == 0 {
        return host.host.remove_open_url_handler();
    }
    // The view's reference, not the host's: the channel the host owns keeps
    // the handler.
    let view = host.view.clone();
    host.host.handle_open_url(move |request| {
        let url = request.url().to_owned();
        let request = Box::into_raw(Box::new(request)) as jlong;
        let delivered = with_env(|env| {
            let url = env.new_string(&url)?;
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_method_unchecked(
                    view.as_obj(),
                    java().view_open_url_message,
                    ReturnType::Primitive(Primitive::Void),
                    &[
                        JValue::Object(&url).as_jni(),
                        JValue::Long(request).as_jni(),
                    ],
                )
            }
            .map(|_| true)
        });
        if !delivered {
            // Java never got it: the system opens the URL.
            // SAFETY: made above and not handed over.
            drop(unsafe { Box::from_raw(request as *mut nsh_engine::OpenUrlRequest) });
        }
    });
}

/// Answers a URL `NshView.openUrlMessage` got (`handled`: the embedding app
/// took it; else the system opens it) and frees it. Any thread.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_openUrlReply(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    request: jlong,
    handled: jboolean,
) {
    if request == 0 {
        return;
    }
    // SAFETY: a request `setOpenUrlHandler`'s handler handed to Java,
    // answered once.
    let request = unsafe { Box::from_raw(request as *mut nsh_engine::OpenUrlRequest) };
    request.answer(handled != 0);
}

/// Frees a call unanswered: it fails in the app. Any thread.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_hostCallFree(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    call: jlong,
) {
    if call != 0 {
        // SAFETY: as in `hostReply`.
        drop(unsafe { Box::from_raw(call as *mut nsh_engine::HostCall) });
    }
}

/// A packaged app's `app.json` (`nsh package`): its id and the links it
/// claims (its URL schemes and web links), read as `Bundle::read` reads
/// them on the other platforms.
fn with_app_json(bundle: Bundle, json: &str) -> Bundle {
    let app = serde_json::from_str::<serde_json::Value>(json).ok();
    let id = app.as_ref().and_then(|app| app.get("id")?.as_str());
    let bundle = bundle.with_app_id(id);
    let Some(app) = app else {
        return bundle;
    };
    // A newer NSH's: what this runtime cannot claim is left out.
    let (links, ignored) = nsh_core::url_scheme::AppLinks::from_json_lenient(&app);
    for what in ignored {
        log::warn!("app.json: {what}, ignored");
    }
    let mut links = links;
    // The files it opens (the share sheet's) come as `file:` URLs
    // (`nsh_core::file_type`).
    if nsh_core::file_type::declares_file_types(&app) {
        let schemes = links.schemes().to_vec();
        links.set_schemes(
            schemes
                .into_iter()
                .chain([nsh_core::file_type::FILE_SCHEME.to_owned()]),
        );
    }
    bundle.with_links(links)
}

#[cfg(test)]
mod app_error_tests {
    use super::*;

    /// Every kind crosses as the value `NshAppError.java` gives it.
    #[test]
    fn app_error_kinds_cross_as_java_reads_them() {
        let java = include_str!("../java/com/longbridge/nsh/NshAppError.java");
        let value = |kind| app_error_kind(&AppError::new(kind, "x"));
        let line = format!(
            "static final int LOAD = {}, UNCAUGHT = {}, STOPPED = {}, HOT_UPDATE = {}, ASSET = {};",
            value(AppErrorKind::Load),
            value(AppErrorKind::Uncaught),
            value(AppErrorKind::Stopped),
            value(AppErrorKind::HotUpdate),
            value(AppErrorKind::Asset),
        );
        assert!(java.contains(&line), "NshAppError.java has no `{line}`");
    }
}

#[cfg(test)]
mod app_json_tests {
    use super::*;

    #[test]
    fn a_packaged_app_claims_its_schemes() {
        let bundle = with_app_json(
            Bundle::source(String::new()),
            r#"{"id":"dev.example.links","schemes":["example.links"]}"#,
        );
        assert_eq!(bundle.app_id.as_deref(), Some("dev.example.links"));
        assert_eq!(bundle.links.schemes(), ["example.links"]);
        assert!(bundle.links.web().is_empty());
    }

    #[test]
    fn a_packaged_app_with_file_types_takes_files() {
        let bundle = with_app_json(
            Bundle::source(String::new()),
            r#"{"id":"dev.example.files","schemes":["example"],"fileTypes":[{"name":"Image","extensions":["png"],"mimeTypes":["image/png"]}]}"#,
        );
        assert_eq!(bundle.links.schemes(), ["example", "file"]);
        let none = with_app_json(Bundle::source(String::new()), r#"{"id":"dev.example"}"#);
        assert!(none.links.schemes().is_empty());
    }

    #[test]
    fn a_packaged_app_claims_its_web_links() {
        let bundle = with_app_json(
            Bundle::source(String::new()),
            r#"{"id":"dev.example.links","links":[{"host":"example.com","paths":["/orders/*"]},{"host":"not a host"}]}"#,
        );
        assert_eq!(bundle.links.web().len(), 1);
        assert_eq!(bundle.links.web()[0].host(), "example.com");
        assert_eq!(bundle.links.web()[0].paths(), ["/orders/*"]);
        assert!(bundle.links.schemes().is_empty());
        assert_eq!(bundle.links.check("https://example.com/orders/7"), Ok(()));
        assert!(bundle.links.check("https://example.com/blog").is_err());
    }

    #[test]
    fn an_app_without_schemes_claims_none() {
        let bundle = with_app_json(Bundle::source(String::new()), r#"{"id":"dev.example"}"#);
        assert_eq!(bundle.app_id.as_deref(), Some("dev.example"));
        assert!(bundle.links.is_empty());
    }

    #[test]
    fn event_map_interns_selection_dragging_key() {
        assert_eq!(intern_event_key("text"), Some("text"));
        assert_eq!(intern_event_key("dragging"), Some("dragging"));
        assert_eq!(intern_event_key("anchorNode"), Some("anchorNode"));
        assert_eq!(intern_event_key("unknownKey"), None);
    }
}
