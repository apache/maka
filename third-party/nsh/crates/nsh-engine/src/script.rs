//! The JS side of an engine running a JS app: its VM ([`nsh_js::Host`])
//! and the source maps its stack traces are mapped with. A Rust app has
//! none; without feature `js` the engine cannot make one (the type is
//! uninhabited, so the loop needs no `cfg`).

/// Host-owned permissions, data root and event wakeup for native system modules.
#[cfg(any(feature = "js-core", all(feature = "browser", target_arch = "wasm32")))]
pub(crate) struct SystemConfig {
    pub(crate) access: nsh_core::access::Access,
    pub(crate) websocket: Option<std::sync::Arc<dyn nsh_core::websocket::WebSocketTransport>>,
    pub(crate) refuse_connections: Option<nsh_core::element::RefuseConnections>,
    pub(crate) filesystem: Option<std::sync::Arc<dyn nsh_core::filesystem::FileSystem>>,
    /// Read by QuickJS's host only: nothing updates on the web (`nsh/updater`).
    #[cfg_attr(not(feature = "js-core"), allow(dead_code))]
    pub(crate) updater: Option<std::sync::Arc<dyn nsh_core::runtime::UpdaterHost>>,
    /// The run's extensions, which the updater reports too: marked failed
    /// as their activation throws. Read by QuickJS's host only.
    #[cfg_attr(not(feature = "js-core"), allow(dead_code))]
    pub(crate) extensions: crate::ExtensionStates,
    /// Dynamic asset directories registered by runtime-installed extensions.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    pub(crate) extension_assets: crate::ExtensionAssetDirs,
    /// Engine-internal handler for runtime extension events (`install`,
    /// `uninstall`, activation, and restore).
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    pub(crate) extension_runtime: Option<std::rc::Rc<dyn Fn(nsh_js::runtime_extensions::Event)>>,
    /// Notification fired when runtime extension assets change on rollback
    /// and `image_context` / `system_asset_base` should refresh.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    pub(crate) extension_assets_changed: Option<std::rc::Rc<dyn Fn()>>,
    /// The core's address, which every VM reads (`UrlScheme.url()`).
    pub(crate) app_url: nsh_core::url_scheme::AppUrlCell,
    /// The core's media session snapshot (`MediaSession`).
    pub(crate) media_session: nsh_core::media_session::MediaSessionCell,
    pub(crate) data_dir: Option<std::path::PathBuf>,
    /// Where the app's bundled (`asset:/…`) files are on disk: a packaged
    /// desktop app's own, beside the running runner. Read by QuickJS's
    /// host only: `process.run` of an `asset:/…` program resolves it
    /// through this, and nothing runs a program on the web.
    #[cfg_attr(not(feature = "js-core"), allow(dead_code))]
    pub(crate) asset_base: Option<nsh_core::image::AssetBase>,
    pub(crate) paths: nsh_core::access::TrustedPaths,
    pub(crate) wake: std::sync::Arc<dyn Fn() + Send + Sync>,
    /// The embedding app's side of `nsh/host`.
    pub(crate) host: std::rc::Rc<dyn nsh_core::host_channel::HostBridge>,
    /// `<Each>` leaves the rows the core may cull unrendered until they
    /// come near (`EngineConfig::content_culling`).
    #[cfg_attr(not(feature = "js-core"), allow(dead_code))]
    pub(crate) lazy_rows: bool,
    #[cfg(feature = "js-core")]
    pub(crate) embedded: bool,
}

#[cfg(not(any(feature = "js-core", all(feature = "browser", target_arch = "wasm32"))))]
pub(crate) struct SystemConfig;

#[cfg(feature = "js-core")]
pub(crate) use imp::Script;
#[cfg(all(
    not(feature = "js-core"),
    not(all(feature = "browser", target_arch = "wasm32"))
))]
pub(crate) use stub::Script;

#[cfg(all(feature = "browser", target_arch = "wasm32", not(feature = "js-core")))]
pub(crate) use crate::browser::Script;

#[cfg(feature = "js-core")]
mod imp {
    use std::{
        cell::{Cell, RefCell},
        collections::HashMap,
        rc::Rc,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    use nsh_core::{EventKind, EventPayload, NodeId, Op, TextEngine, time::Instant};
    use nsh_js::{Host, HostOptions, JsError, NetworkQueue, RequestId};

    use crate::{
        AppError, AppErrorKind, Bundle, BundleCode, Chunk, Environment, FetchEvent, HotUpdate,
        Limits, MountSink, PackageInfo, symbolicate::Symbolicator,
    };

    /// An active extension trial tracked by the running VM (from launch or a
    /// committed runtime `Extensions.install`).
    struct ExtensionTrialEntry {
        trial: Arc<dyn crate::Trial>,
        #[cfg(not(target_arch = "wasm32"))]
        runtime_trial: Option<Arc<crate::updates::ExtensionTrial>>,
    }

    /// An in-flight runtime `Extensions.install` awaiting `activate(api)`.
    /// Kept separate from `extension_trials` so a failed upgrade rolls back
    /// only the candidate trial and assets without disturbing the active
    /// working generation.
    #[cfg(not(target_arch = "wasm32"))]
    struct PendingRuntimeInstall {
        info: nsh_core::runtime::ExtensionInfo,
        trial: Arc<crate::updates::ExtensionTrial>,
        previous_info: Option<nsh_core::runtime::ExtensionInfo>,
        previous_assets: Option<std::path::PathBuf>,
    }

    type ExtensionTrialMap = Rc<RefCell<HashMap<String, ExtensionTrialEntry>>>;
    #[cfg(not(target_arch = "wasm32"))]
    type PendingInstallMap = Rc<RefCell<HashMap<String, PendingRuntimeInstall>>>;
    #[cfg(not(target_arch = "wasm32"))]
    type RestorableInfoMap = Rc<RefCell<HashMap<String, nsh_core::runtime::ExtensionInfo>>>;

    /// A JS app's VM.
    pub(crate) struct Script {
        host: Host,
        /// An explicit app exit is delivered through the normal platform command path.
        exit_requested: Rc<Cell<bool>>,
        symbolicator: Rc<RefCell<Symbolicator>>,
        /// Set when the engine stops: what JS was running is interrupted
        /// on purpose, which is not the app's error.
        stop: Arc<AtomicBool>,
        /// The package the bundle came from, named in its errors.
        package: Option<Arc<PackageInfo>>,
        /// Told of fatal errors ([`Bundle::trial`]).
        trial: Option<Arc<dyn crate::Trial>>,
        /// The trials of the currently active extensions on trial, by id.
        extension_trials: ExtensionTrialMap,
        loaded_ok: bool,
        on_ready: RefCell<Option<Arc<dyn Fn() + Send + Sync>>>,
        /// In-flight runtime install candidates not yet committed by `activate`.
        #[cfg(not(target_arch = "wasm32"))]
        pending_installs: PendingInstallMap,
        /// Previous working `ExtensionInfo` remembered across a failed upgrade
        /// until JS signals `restored(id)`.
        #[cfg(not(target_arch = "wasm32"))]
        restorable_infos: RestorableInfoMap,
        /// Shared with `UpdaterOverNetwork` so `installedExtensions()` stays
        /// in sync with runtime hot-installs, promotions, and removals.
        #[cfg(not(target_arch = "wasm32"))]
        extension_states: crate::ExtensionStates,
        /// Shared with `DynamicAssets` so hot-installed extension assets resolve
        /// immediately and roll back on failure or uninstall.
        #[cfg(not(target_arch = "wasm32"))]
        extension_assets: crate::ExtensionAssetDirs,
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn upsert_extension_state(
        states: &crate::ExtensionStates,
        info: nsh_core::runtime::ExtensionInfo,
    ) {
        let mut guard = states.lock().unwrap_or_else(|e| e.into_inner());
        match guard.iter_mut().find(|existing| existing.id == info.id) {
            Some(existing) => *existing = info,
            None => {
                guard.push(info);
                guard.sort_by(|a, b| a.id.cmp(&b.id));
            }
        }
    }

    /// Gives the VM the run's extensions (`nsh/extensions`) and what to do
    /// when one fails to activate: mark it failed, tell its trial, report.
    #[allow(clippy::too_many_arguments, reason = "wires the VM's extension hooks")]
    fn start_extensions(
        host: &Host,
        bundle: &Bundle,
        states: &crate::ExtensionStates,
        #[cfg(not(target_arch = "wasm32"))] extension_assets: &crate::ExtensionAssetDirs,
        #[cfg(not(target_arch = "wasm32"))] runtime_handler: Option<
            Rc<dyn Fn(nsh_js::runtime_extensions::Event)>,
        >,
        #[cfg(not(target_arch = "wasm32"))] assets_changed: Option<Rc<dyn Fn()>>,
        #[cfg(not(target_arch = "wasm32"))] pending_installs: &PendingInstallMap,
        #[cfg(not(target_arch = "wasm32"))] restorable_infos: &RestorableInfoMap,
        symbolicator: &Rc<RefCell<Symbolicator>>,
        trials: &ExtensionTrialMap,
        sink: &Rc<dyn MountSink>,
        stop: &Arc<AtomicBool>,
    ) {
        for extension in &bundle.extensions {
            if let Some(map) = &extension.source_map {
                symbolicator
                    .borrow_mut()
                    .add(&nsh_core::js::extension_chunk(&extension.id), map.clone());
            }
        }
        let list = states.lock().unwrap_or_else(|e| e.into_inner()).clone();
        host.set_extensions(list);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(handler) = runtime_handler {
            host.set_extension_runtime_handler(handler);
        }
        let (states, map, trials, sink, stop, package) = (
            states.clone(),
            symbolicator.clone(),
            trials.clone(),
            sink.clone(),
            stop.clone(),
            bundle.package.clone(),
        );
        #[cfg(not(target_arch = "wasm32"))]
        let (assets, pending, restorable) = (
            extension_assets.clone(),
            pending_installs.clone(),
            restorable_infos.clone(),
        );
        host.set_extension_failure_handler(Rc::new(move |id, text| {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(candidate) = pending.borrow_mut().remove(id) {
                // Roll back only the candidate install's assets and trial;
                // leave any active working trial untouched.
                crate::set_extension_asset_dir(&assets, id, candidate.previous_assets);
                nsh_core::image::loader::loader().clear();
                if let Some(notify) = &assets_changed {
                    notify();
                }
                let current_working = states
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .find(|info| info.id == id)
                    .cloned();
                if let Some(working) = current_working.or(candidate.previous_info) {
                    restorable
                        .borrow_mut()
                        .insert(id.to_owned(), working.clone());
                    let mut failed_info = working;
                    failed_info.state = nsh_core::runtime::ExtensionState::Failed;
                    upsert_extension_state(&states, failed_info);
                } else {
                    states
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .retain(|info| info.id != id);
                }
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let message = map.borrow_mut().rewrite(text);
                log::error!(target: "js", "extension {id} failed to activate: {message}");
                let error = AppError::new(AppErrorKind::Uncaught, &message)
                    .with_package(package.clone())
                    .with_extension(Some(id.to_owned()));
                crate::Trial::failed(candidate.trial.as_ref(), &error);
                sink.report(&error);
                return;
            }
            if let Some(info) = states
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter_mut()
                .find(|info| info.id == id)
            {
                info.state = nsh_core::runtime::ExtensionState::Failed;
            }
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let message = map.borrow_mut().rewrite(text);
            log::error!(target: "js", "extension {id} failed to activate: {message}");
            let error = AppError::new(AppErrorKind::Uncaught, &message)
                .with_package(package.clone())
                .with_extension(Some(id.to_owned()));
            if let Some(trial) = trials.borrow().get(id).map(|e| e.trial.clone()) {
                trial.failed(&error);
            }
            sink.report(&error);
        }));
    }

    impl Script {
        /// Starts a VM for `bundle` and evaluates it (errors go to `sink`);
        /// also the time evaluation took. `None`: the VM did not start.
        /// The JS calls Rust posts queue in `posts` (the core's too).
        #[allow(
            clippy::too_many_arguments,
            reason = "the VM's setup, from the engine's"
        )]
        pub(crate) fn start<M: TextEngine + 'static>(
            bundle: &Bundle,
            limits: Limits,
            ui_sets: &[nsh_core::element::Registry],
            posts: nsh_core::element::Posts,
            environment: &Environment,
            displays: &[nsh_core::desktop::Display],
            tokens: Arc<nsh_core::element::Tokens>,
            theme: nsh_core::element::ThemeTokens,
            text_engine: Rc<M>,
            stop: Arc<AtomicBool>,
            sink: Rc<dyn MountSink>,
            system: super::SystemConfig,
        ) -> Option<(Script, u128)> {
            // A signed package whose requirements this host does not meet
            // (a Rust nshm it does not link, or links at an incompatible or
            // older version, a runtime part it was built without) runs none
            // of its code: it would fail to link, or show nothing where
            // those components go.
            if let Some(requirements) = &bundle.requirements
                && let Err(unmet) = crate::host_profile(ui_sets).check(requirements)
            {
                let name = bundle.package.as_ref().map_or_else(String::new, |p| {
                    format!("package {} build {}: ", p.id, p.build)
                });
                let message = format!("{name}{unmet}");
                log::error!("{message}");
                let error = AppError::new(AppErrorKind::Load, &message)
                    .with_package(bundle.package.clone());
                // The launcher checks the same requirements with the profile
                // of these UI sets, so a package on trial lands here only
                // when an embedder runs other sets than it launched with.
                if let Some(trial) = &bundle.trial {
                    trial.failed(&error);
                }
                sink.report(&error);
                return None;
            }
            let compiled_plugin_bytecode = match &bundle.code {
                BundleCode::PluginSource {
                    source,
                    content_hash,
                } => {
                    let set_descriptions: Vec<nsh_core::element::description::SetDescription> =
                        ui_sets
                            .iter()
                            .flat_map(nsh_core::element::Registry::sets)
                            .map(Into::into)
                            .collect();
                    match crate::plugin_surface::compile_or_cached_with_stop(
                        source,
                        content_hash.as_deref(),
                        limits,
                        &set_descriptions,
                        Some(stop.clone()),
                    ) {
                        Ok(bytecode) => Some(bytecode),
                        Err(message) => {
                            if !stop.load(Ordering::Relaxed) {
                                log::error!(target: "js", "plugin surface compile failed: {message}");
                                let error = AppError::new(AppErrorKind::Load, &message)
                                    .with_package(bundle.package.clone());
                                if let Some(trial) = &bundle.trial {
                                    trial.failed(&error);
                                }
                                sink.report(&error);
                            }
                            return None;
                        }
                    }
                }
                _ => None,
            };
            let options = HostOptions {
                limits,
                harden: bundle.policy.harden,
                ui_sets: ui_sets.to_vec(),
                posts,
                base_url: bundle.base_url.as_deref().map(str::to_owned),
                space_bridge: bundle.space_bridge.as_ref().map(|h| h.0.clone()),
            };
            let mut host = match Host::with_options(options) {
                Ok(host) => host,
                Err(err) => {
                    log::error!("failed to start JS: {err}");
                    let error = AppError::new(AppErrorKind::Load, &err.message)
                        .with_package(bundle.package.clone());
                    if let Some(trial) = &bundle.trial {
                        trial.failed(&error);
                    }
                    sink.report(&error);
                    return None;
                }
            };
            host.set_system_access(system.access, system.data_dir);
            host.set_system_asset_base(system.asset_base);
            host.set_system_paths(system.paths);
            host.set_websocket_transport(system.websocket);
            host.set_refuse_connections(system.refuse_connections);
            host.set_filesystem(system.filesystem);
            host.set_updater(system.updater);
            host.set_app_url(system.app_url);
            host.set_media_session(system.media_session);
            host.set_system_wake(system.wake);
            host.set_host_bridge(system.host);
            host.set_lazy_rows(system.lazy_rows);
            host.set_embedded(system.embedded);
            host.set_stop_flag(stop.clone());
            host.set_coverage_sink(bundle.coverage.clone());
            let exit_requested = Rc::new(Cell::new(false));
            let request = exit_requested.clone();
            host.set_exit_handler(Rc::new(move |_code| request.set(true)));
            let symbolicator = Rc::new(RefCell::new(Symbolicator::from_bundle(bundle)));
            let extension_trials: ExtensionTrialMap = Rc::new(RefCell::new(
                bundle
                    .extensions
                    .iter()
                    .filter_map(|e| {
                        Some((
                            e.id.clone(),
                            ExtensionTrialEntry {
                                trial: e.trial.clone()?,
                                #[cfg(not(target_arch = "wasm32"))]
                                runtime_trial: None,
                            },
                        ))
                    })
                    .collect(),
            ));
            #[cfg(not(target_arch = "wasm32"))]
            let pending_installs: PendingInstallMap = Rc::new(RefCell::new(HashMap::new()));
            #[cfg(not(target_arch = "wasm32"))]
            let restorable_infos: RestorableInfoMap = Rc::new(RefCell::new(HashMap::new()));
            let (map, errors, stopping) = (symbolicator.clone(), sink.clone(), stop.clone());
            let package = bundle.package.clone();
            let trials = extension_trials.clone();
            #[cfg(not(target_arch = "wasm32"))]
            let error_states = system.extensions.clone();
            host.set_error_handler(Box::new(move |err| {
                if stopping.load(Ordering::Relaxed) {
                    return;
                }
                // Attributed before the stack is mapped to the sources,
                // which drops the module names.
                let extension = crate::error::extension_in_stack(&err.message);
                let message = map.borrow_mut().rewrite(&err.message);
                log::error!(target: "js", "uncaught exception: {message}");
                let error = AppError::new(AppErrorKind::Uncaught, &message)
                    .with_package(package.clone())
                    .with_extension(extension);
                // An extension on trial that throws out of its own code has
                // not proved it runs; the app's trial is not told.
                if let Some(id) = error.extension.as_deref()
                    && let Some(trial) = trials.borrow().get(id).map(|e| e.trial.clone())
                {
                    trial.failed(&error);
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(info) = error_states
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter_mut()
                        .find(|info| info.id == id)
                        && info.state == nsh_core::runtime::ExtensionState::Trial
                    {
                        info.state = nsh_core::runtime::ExtensionState::Failed;
                    }
                }
                errors.report(&error);
            }));
            #[cfg(debug_assertions)]
            let map = symbolicator.clone();
            #[cfg(debug_assertions)]
            host.set_source_mapper(Rc::new(move |site| map.borrow_mut().rewrite(site)));
            // Unhandled rejections are logged only, as browsers do: the
            // app's error handler and the overlay get exceptions.
            let (map, stopping) = (symbolicator.clone(), stop.clone());
            host.set_rejection_handler(Box::new(move |err| {
                if stopping.load(Ordering::Relaxed) {
                    return;
                }
                let message = map.borrow_mut().rewrite(&err.message);
                log::error!(target: "js", "unhandled rejection: {message}");
            }));
            // Canvas `measureText` measures on this thread.
            let line_engine = text_engine.clone();
            host.set_text_measurer(Box::new(move |font, text| {
                nsh_core::canvas::measure_line(&*text_engine, font, text)
            }));
            host.set_line_extent_measurer(Box::new(move |font, text| {
                nsh_core::canvas::line_extent(&*line_engine, font, text)
            }));
            host.set_environment(environment);
            host.set_displays(displays);
            host.set_tokens(tokens);
            host.set_theme_tokens(theme);
            // A verified package's header is the release the device checked
            // and enforces: `appInfo()` reports it, not the app info the
            // bundle was built with (a host may sign an earlier bundle again
            // under a new build number to roll back).
            if let Some(package) = &bundle.package {
                let mut info = nsh_core::platform::AppInfo::default();
                info.id = Some(package.id.clone());
                info.name = Some(package.name.clone());
                info.version = Some(package.version.clone());
                info.build = Some(package.build);
                host.set_package_app_info(info);
            }
            start_extensions(
                &host,
                bundle,
                &system.extensions,
                #[cfg(not(target_arch = "wasm32"))]
                &system.extension_assets,
                #[cfg(not(target_arch = "wasm32"))]
                system.extension_runtime,
                #[cfg(not(target_arch = "wasm32"))]
                system.extension_assets_changed,
                #[cfg(not(target_arch = "wasm32"))]
                &pending_installs,
                #[cfg(not(target_arch = "wasm32"))]
                &restorable_infos,
                &symbolicator,
                &extension_trials,
                &sink,
                &stop,
            );
            let mut script = Script {
                host,
                exit_requested,
                symbolicator,
                stop,
                package: bundle.package.clone(),
                trial: bundle.trial.clone(),
                extension_trials,
                loaded_ok: false,
                on_ready: RefCell::new(bundle.on_ready.as_ref().map(|cb| cb.0.clone())),
                #[cfg(not(target_arch = "wasm32"))]
                pending_installs,
                #[cfg(not(target_arch = "wasm32"))]
                restorable_infos,
                #[cfg(not(target_arch = "wasm32"))]
                extension_states: system.extensions,
                #[cfg(not(target_arch = "wasm32"))]
                extension_assets: system.extension_assets,
            };
            // The chunks that come with the bundle: the entry may import
            // them statically, `import()` without waiting.
            for chunk in bundle.chunks.iter() {
                script.chunk(Ok(chunk.clone()));
            }
            // The extensions' code: `nsh/extensions` imports it.
            for extension in &bundle.extensions {
                let id = nsh_core::js::extension_chunk(&extension.id);
                match &extension.code {
                    BundleCode::Source(code) => {
                        script.host.add_chunk_source(&id, code.clone(), None)
                    }
                    // SAFETY: the launcher verified the extension's package
                    // (`LaunchedExtension::code`), as a package's bundle.
                    BundleCode::Bytecode(bytes) => unsafe {
                        script.host.add_chunk_bytecode(&id, bytes.clone(), None)
                    },
                    BundleCode::PluginSource { .. } => {
                        log::error!(target: "js", "extension {id}: unexpected PluginSource");
                    }
                }
            }
            let start = Instant::now();
            let loaded: Result<(), JsError> =
                match (&bundle.code, compiled_plugin_bytecode.as_deref()) {
                    (BundleCode::Bytecode(bytes), _) => script.host.eval_bytecode(bytes),
                    (BundleCode::Source(code), _) => script.host.eval_source(code),
                    (BundleCode::PluginSource { .. }, Some(bytes)) => {
                        script.host.eval_bytecode(bytes)
                    }
                    (BundleCode::PluginSource { .. }, None) => unreachable!("compiled above"),
                };
            if let Err(err) = loaded {
                script.report(&*sink, AppErrorKind::Load, "bundle failed", &err.message);
            } else if script.host.fatal().is_none() {
                script.loaded_ok = true;
            }
            let eval_us = start.elapsed().as_micros();
            Some((script, eval_us))
        }

        /// Reports an error of the app, its stack mapped to the sources.
        pub(crate) fn report(
            &self,
            sink: &dyn MountSink,
            kind: AppErrorKind,
            what: &str,
            message: &str,
        ) {
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            let extension = crate::error::extension_in_stack(message);
            let message = self.symbolicator.borrow_mut().rewrite(message);
            log::error!(target: "js", "{what}: {message}");
            let error = AppError::new(kind, &message)
                .with_package(self.package.clone())
                .with_extension(extension);
            if error.is_fatal() {
                // An extension's error fails its trial only: the app's
                // code did not fail.
                let trial = match &error.extension {
                    Some(id) => self
                        .extension_trials
                        .borrow()
                        .get(id)
                        .map(|e| e.trial.clone()),
                    None => self.trial.clone(),
                };
                if let Some(trial) = trial {
                    trial.failed(&error);
                }
            }
            sink.report(&error);
        }

        /// Gives the VM a chunk it imports, or tells it the chunk could not
        /// be loaded.
        pub(crate) fn chunk(&self, chunk: Result<Chunk, (String, String)>) {
            match chunk {
                Ok(chunk) => {
                    if let Some(map) = chunk.source_map {
                        self.symbolicator.borrow_mut().add(&chunk.id, map);
                    }
                    match chunk.code {
                        BundleCode::Source(code) => self.host.add_chunk_source(
                            &chunk.id,
                            code,
                            chunk.asset_base.as_deref().map(str::to_owned),
                        ),
                        // SAFETY: `Chunk::bytecode` requires trusted bytecode.
                        BundleCode::Bytecode(bytes) => unsafe {
                            self.host.add_chunk_bytecode(
                                &chunk.id,
                                bytes,
                                chunk.asset_base.as_deref().map(str::to_owned),
                            )
                        },
                        BundleCode::PluginSource { .. } => {
                            self.host
                                .chunk_failed(&chunk.id, "PluginSource is not valid for chunks");
                        }
                    }
                }
                Err((id, message)) => self.host.chunk_failed(&id, &message),
            }
        }

        pub(crate) fn take_chunk_requests(&self, out: &mut Vec<String>) {
            self.host.take_chunk_requests(out);
        }

        /// Completes an off-thread runtime `Extensions.install` verification:
        /// registers its source map, code, assets and trial, then settles the
        /// pending JS request (triggering immediate activation).
        #[cfg(not(target_arch = "wasm32"))]
        pub(crate) fn install_extension_done(
            &self,
            request_id: u64,
            result: Result<crate::updates::RuntimeExtensionInstall, (String, Option<&'static str>)>,
        ) -> bool {
            let mut assets_changed = false;
            match result {
                Ok(install) => {
                    let id = install.info.id.clone();
                    let (chunk_name, is_fresh) = self.host.next_extension_chunk(&id);
                    if let Some(map) = &install.source_map {
                        self.symbolicator.borrow_mut().add(&chunk_name, map.clone());
                    }
                    match (is_fresh, install.bytecode) {
                        // SAFETY: verified against the app's trusted extension
                        // roots and compiled for this `BYTECODE_VERSION`.
                        (true, Some(bytecode)) => unsafe {
                            self.host.add_chunk_bytecode(&chunk_name, bytecode, None);
                        },
                        _ => self
                            .host
                            .add_chunk_source(&chunk_name, install.source, None),
                    }
                    let previous_assets = crate::set_extension_asset_dir(
                        &self.extension_assets,
                        &id,
                        install.assets.clone(),
                    );
                    assets_changed = install.assets.is_some() || previous_assets.is_some();
                    if let Some(old_pending) = self.pending_installs.borrow_mut().insert(
                        id,
                        PendingRuntimeInstall {
                            info: install.info.clone(),
                            trial: install.trial,
                            previous_info: install.previous_info,
                            previous_assets,
                        },
                    ) {
                        old_pending.trial.cancel();
                    }
                    self.host
                        .complete_extension_install(request_id, Ok((install.info, chunk_name)));
                }
                Err(err) => {
                    self.host.complete_extension_install(request_id, Err(err));
                }
            }
            assets_changed
        }

        /// Commits a hot-installed extension's metadata to `ExtensionStates`
        /// after `activate(api)` succeeded, cancels any superseded prior trial
        /// (including launch trials), and returns the new trial so the driver
        /// can schedule its `TRIAL_PERIOD`.
        #[cfg(not(target_arch = "wasm32"))]
        pub(crate) fn on_extension_activated(
            &self,
            id: &str,
        ) -> Option<Arc<crate::updates::ExtensionTrial>> {
            let pending = self.pending_installs.borrow_mut().remove(id)?;
            self.restorable_infos.borrow_mut().remove(id);
            {
                let mut trials = self.extension_trials.borrow_mut();
                if let Some(old) = trials.remove(id) {
                    if let Some(rt) = old.runtime_trial {
                        rt.cancel();
                    } else {
                        old.trial.failed(&AppError::new(
                            AppErrorKind::Load,
                            "superseded by runtime upgrade",
                        ));
                    }
                }
                trials.insert(
                    id.to_owned(),
                    ExtensionTrialEntry {
                        trial: pending.trial.clone() as Arc<dyn crate::Trial>,
                        runtime_trial: Some(pending.trial.clone()),
                    },
                );
            }
            upsert_extension_state(&self.extension_states, pending.info);
            Some(pending.trial)
        }

        /// Restores the previous working generation's state in
        /// `ExtensionStates` after a failed upgrade preserved or restored it.
        #[cfg(not(target_arch = "wasm32"))]
        pub(crate) fn on_extension_restored(&self, id: &str) {
            if let Some(working) = self.restorable_infos.borrow_mut().remove(id) {
                upsert_extension_state(&self.extension_states, working);
            }
        }

        /// Cancels any active or pending trial for `id` before disk removal.
        #[cfg(not(target_arch = "wasm32"))]
        pub(crate) fn cancel_extension_trials(&self, id: &str) {
            if let Some(pending) = self.pending_installs.borrow_mut().remove(id) {
                pending.trial.cancel();
            }
            if let Some(entry) = self.extension_trials.borrow_mut().remove(id) {
                if let Some(rt) = entry.runtime_trial {
                    rt.cancel();
                } else {
                    entry.trial.failed(&AppError::new(
                        AppErrorKind::Load,
                        "uninstalled at run time",
                    ));
                }
            }
            self.restorable_infos.borrow_mut().remove(id);
        }

        /// Finalizes an uninstall after disk removal succeeded: clears
        /// `ExtensionStates` and dynamic asset mapping.
        #[cfg(not(target_arch = "wasm32"))]
        pub(crate) fn finalize_extension_uninstall(&self, id: &str) -> bool {
            self.extension_states
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|info| info.id != id);
            crate::set_extension_asset_dir(&self.extension_assets, id, None).is_some()
        }

        #[cfg(not(target_arch = "wasm32"))]
        pub(crate) fn uninstall_extension_done(
            &self,
            request_id: u64,
            id: &str,
            result: Result<(), (String, Option<&'static str>)>,
        ) {
            self.host
                .complete_extension_uninstall(request_id, id, result);
        }

        #[cfg(not(target_arch = "wasm32"))]
        pub(crate) fn mark_extension_state(
            &self,
            id: &str,
            state: nsh_core::runtime::ExtensionState,
        ) {
            if let Some(info) = self
                .extension_states
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter_mut()
                .find(|info| info.id == id)
            {
                info.state = state;
            }
            self.host.set_extension_state(id, state);
        }

        #[cfg(not(target_arch = "wasm32"))]
        pub(crate) fn set_system_asset_base(&self, base: Option<nsh_core::image::AssetBase>) {
            self.host.set_system_asset_base(base);
        }

        /// Applies a development update in place.
        pub(crate) fn hot_update(&self, update: HotUpdate, sink: &dyn MountSink) {
            if let Some(map) = update.source_map {
                self.symbolicator.borrow_mut().add(&update.name, map);
            }
            let start = Instant::now();
            match self.host.eval_script(&update.name, &update.code) {
                Ok(true) => log::info!("hot update applied in {}µs", start.elapsed().as_micros()),
                Ok(false) => sink.hot_update_failed(),
                // The app keeps the modules that ran; the next update can
                // fix the rest.
                Err(err) => self.report(
                    sink,
                    AppErrorKind::HotUpdate,
                    "hot update failed",
                    &err.message,
                ),
            }
        }

        pub(crate) fn dispatch_event(&self, id: NodeId, event: EventKind, payload: &EventPayload) {
            self.host.dispatch_event(id, event, payload);
        }

        pub(crate) fn deliver(&self, event: nsh_core::element::JsEvent) {
            self.host.deliver(event);
        }

        pub(crate) fn bind_list(&self, list: NodeId, binds: &[(u32, u32)]) {
            self.host.bind_list(list, binds);
        }

        pub(crate) fn list_item_key(
            &self,
            list: NodeId,
            index: u32,
        ) -> nsh_core::selection::ListItemKey {
            self.host.list_item_key(list, index)
        }

        pub(crate) fn set_lazy_rows(&self, lazy: bool) {
            self.host.set_lazy_rows(lazy);
        }

        pub(crate) fn host_event(&self, name: &str, data: nsh_core::JsonValue) {
            self.host.host_event(name, data);
        }

        pub(crate) fn deliver_space_message(&self, data: &nsh_core::JsonValue) {
            self.host.deliver_space_message(data);
        }

        pub(crate) fn deliver_space_binary(&self, bytes: &[u8]) {
            self.host.deliver_space_binary(bytes);
        }

        pub(crate) fn notify_ready(&self) {
            if self.loaded_ok
                && self.host.fatal().is_none()
                && let Some(cb) = self.on_ready.borrow_mut().take()
            {
                cb();
            }
        }

        pub(crate) fn host_reply(&self, id: u64, result: Result<nsh_core::JsonValue, String>) {
            self.host.host_reply(id, result);
        }

        pub(crate) fn animations_finished(&self, finished: &[nsh_core::animation::Finished]) {
            self.host.animations_finished(finished);
        }

        pub(crate) fn take_ops(&self, out: &mut Vec<Op>, runs: &mut Vec<std::ops::Range<usize>>) {
            crate::append_taken(out, runs, self.host.take_ops());
            if self.exit_requested.replace(false) {
                out.push(Op::Command {
                    id: nsh_core::ROOT_ID,
                    command: nsh_core::Command::ExitApp,
                });
            }
        }

        pub(crate) fn run_posted(&self) {
            self.host.run_posted();
        }

        pub(crate) fn has_posted(&self) -> bool {
            self.host.has_posted()
        }

        pub(crate) fn has_pending_ops(&self) -> bool {
            self.host.has_pending_ops()
        }

        pub(crate) fn next_timer(&self) -> Option<Instant> {
            self.host.next_timer()
        }

        pub(crate) fn run_timers(&self, now: Instant) {
            self.host.run_timers(now);
        }

        pub(crate) fn run_system(&self) {
            self.host.run_system();
        }

        pub(crate) fn wants_frame(&self) -> bool {
            self.host.wants_frame()
        }

        pub(crate) fn run_frame(&self, at: Instant) {
            self.host.run_frame_at(at);
        }

        pub(crate) fn set_environment(&self, environment: &Environment) {
            self.host.set_environment(environment);
        }

        pub(crate) fn set_displays(&self, displays: &[nsh_core::desktop::Display]) {
            self.host.set_displays(displays);
        }

        pub(crate) fn set_fps_enabled(&self, enabled: bool) {
            self.host.set_fps_enabled(enabled);
        }

        pub(crate) fn set_perf_stats(&self, stats: Option<&nsh_core::platform::PerfStats>) {
            self.host.set_perf_stats(stats);
        }

        pub(crate) fn set_input_modality(&self, modality: nsh_core::platform::InputModality) {
            self.host.set_input_modality(modality);
        }

        pub(crate) fn set_appearance(&self, appearance: nsh_core::platform::Appearance) {
            self.host.set_appearance(appearance);
        }

        pub(crate) fn set_tokens(&self, tokens: Arc<nsh_core::element::Tokens>) {
            self.host.set_tokens(tokens);
        }

        pub(crate) fn set_theme_tokens(&self, theme: nsh_core::element::ThemeTokens) {
            self.host.set_theme_tokens(theme);
        }

        pub(crate) fn take_fonts(&self, out: &mut Vec<String>) {
            self.host.take_fonts(out);
        }

        pub(crate) fn take_network(&self, out: &mut NetworkQueue) {
            self.host.take_network(out);
        }

        pub(crate) fn fetch_event(&self, id: RequestId, event: FetchEvent) {
            self.host.fetch_event(id, event);
        }

        pub(crate) fn fetch_refused(&self, id: RequestId, message: &str, url: &str) {
            self.host.fetch_refused(id, message, url);
        }

        pub(crate) fn supports_gc(&self) -> bool {
            true
        }

        pub(crate) fn collect_garbage(&self) {
            self.host.collect_garbage();
        }

        pub(crate) fn take_auto_gcs(&self) -> (u32, std::time::Duration) {
            self.host.take_auto_gcs()
        }

        pub(crate) fn heap_usage(&self) -> (u64, u64) {
            self.host.heap_usage()
        }

        pub(crate) fn heap_bytes(&self) -> u64 {
            self.host.heap_bytes()
        }

        pub(crate) fn fatal(&self) -> Option<String> {
            self.host.fatal()
        }

        pub(crate) fn stop(&self, reason: String) {
            self.host.stop(reason);
        }
    }
}

#[cfg(not(feature = "js-core"))]
mod stub {
    #[cfg(not(all(feature = "browser", target_arch = "wasm32")))]
    use std::{
        rc::Rc,
        sync::{Arc, atomic::AtomicBool},
    };

    #[cfg(not(all(feature = "browser", target_arch = "wasm32")))]
    use nsh_core::{EventKind, EventPayload, NodeId, Op, TextEngine, time::Instant};

    #[cfg(not(all(feature = "browser", target_arch = "wasm32")))]
    use crate::{AppError, AppErrorKind, Bundle, Chunk, Environment, HotUpdate, Limits, MountSink};

    /// No JS in this build: never made.
    #[cfg(not(all(feature = "browser", target_arch = "wasm32")))]
    pub(crate) enum Script {}

    /// What JS asked of its requests (nothing without JS).
    #[derive(Default)]
    pub(crate) struct NetworkQueue {
        pub(crate) ops: Vec<(u32, crate::FetchOp)>,
    }

    #[cfg(not(all(feature = "browser", target_arch = "wasm32")))]
    impl Script {
        #[allow(clippy::too_many_arguments, reason = "as the real one's")]
        pub(crate) fn start<M: TextEngine + 'static>(
            _: &Bundle,
            _: Limits,
            _: &[nsh_core::element::Registry],
            _: nsh_core::element::Posts,
            _: &Environment,
            _: &[nsh_core::desktop::Display],
            _: Arc<nsh_core::element::Tokens>,
            _: nsh_core::element::ThemeTokens,
            _: Rc<M>,
            _: Arc<AtomicBool>,
            sink: Rc<dyn MountSink>,
            _: super::SystemConfig,
        ) -> Option<(Script, u128)> {
            let message = "this build of nsh runs Rust apps only (feature `js` is off)";
            log::error!("{message}");
            sink.report(&AppError::new(AppErrorKind::Load, message));
            None
        }

        pub(crate) fn report(&self, _: &dyn MountSink, _: AppErrorKind, _: &str, _: &str) {
            match *self {}
        }

        pub(crate) fn hot_update(&self, _: HotUpdate, _: &dyn MountSink) {
            match *self {}
        }

        pub(crate) fn chunk(&self, _: Result<Chunk, (String, String)>) {
            match *self {}
        }

        pub(crate) fn take_chunk_requests(&self, _: &mut Vec<String>) {
            match *self {}
        }

        pub(crate) fn dispatch_event(&self, _: NodeId, _: EventKind, _: &EventPayload) {
            match *self {}
        }

        pub(crate) fn deliver(&self, _: nsh_core::element::JsEvent) {
            match *self {}
        }

        pub(crate) fn bind_list(&self, _: NodeId, _: &[(u32, u32)]) {
            match *self {}
        }

        pub(crate) fn list_item_key(&self, _: NodeId, _: u32) -> nsh_core::selection::ListItemKey {
            match *self {}
        }

        pub(crate) fn set_lazy_rows(&self, _: bool) {
            match *self {}
        }

        pub(crate) fn host_event(&self, _: &str, _: nsh_core::JsonValue) {
            match *self {}
        }

        pub(crate) fn deliver_space_message(&self, _: &nsh_core::JsonValue) {
            match *self {}
        }

        pub(crate) fn deliver_space_binary(&self, _: &[u8]) {
            match *self {}
        }

        pub(crate) fn notify_ready(&self) {
            match *self {}
        }

        pub(crate) fn host_reply(&self, _: u64, _: Result<nsh_core::JsonValue, String>) {
            match *self {}
        }

        pub(crate) fn animations_finished(&self, _: &[nsh_core::animation::Finished]) {
            match *self {}
        }

        pub(crate) fn take_ops(&self, _: &mut Vec<Op>, _: &mut Vec<std::ops::Range<usize>>) {
            match *self {}
        }

        pub(crate) fn run_posted(&self) {
            match *self {}
        }

        pub(crate) fn has_posted(&self) -> bool {
            match *self {}
        }

        pub(crate) fn has_pending_ops(&self) -> bool {
            match *self {}
        }

        pub(crate) fn next_timer(&self) -> Option<Instant> {
            match *self {}
        }

        pub(crate) fn run_timers(&self, _: Instant) {
            match *self {}
        }

        pub(crate) fn run_system(&self) {
            match *self {}
        }

        pub(crate) fn wants_frame(&self) -> bool {
            match *self {}
        }

        pub(crate) fn run_frame(&self, _: Instant) {
            match *self {}
        }

        pub(crate) fn set_environment(&self, _: &Environment) {
            match *self {}
        }

        pub(crate) fn set_displays(&self, _: &[nsh_core::desktop::Display]) {
            match *self {}
        }

        pub(crate) fn set_fps_enabled(&self, _: bool) {
            match *self {}
        }

        pub(crate) fn set_perf_stats(&self, _: Option<&nsh_core::platform::PerfStats>) {
            match *self {}
        }

        pub(crate) fn set_input_modality(&self, _: nsh_core::platform::InputModality) {
            match *self {}
        }

        pub(crate) fn set_appearance(&self, _: nsh_core::platform::Appearance) {
            match *self {}
        }

        pub(crate) fn set_tokens(&self, _: Arc<nsh_core::element::Tokens>) {
            match *self {}
        }

        pub(crate) fn set_theme_tokens(&self, _: nsh_core::element::ThemeTokens) {
            match *self {}
        }

        pub(crate) fn take_fonts(&self, _: &mut Vec<String>) {
            match *self {}
        }

        pub(crate) fn take_network(&self, _: &mut NetworkQueue) {
            match *self {}
        }

        pub(crate) fn fetch_event(&self, _: u32, _: crate::FetchEvent) {
            match *self {}
        }

        pub(crate) fn fetch_refused(&self, _: u32, _: &str, _: &str) {
            match *self {}
        }

        pub(crate) fn supports_gc(&self) -> bool {
            match *self {}
        }

        pub(crate) fn collect_garbage(&self) {
            match *self {}
        }

        pub(crate) fn take_auto_gcs(&self) -> (u32, std::time::Duration) {
            match *self {}
        }

        pub(crate) fn heap_usage(&self) -> (u64, u64) {
            match *self {}
        }

        pub(crate) fn heap_bytes(&self) -> u64 {
            match *self {}
        }

        pub(crate) fn fatal(&self) -> Option<String> {
            match *self {}
        }

        pub(crate) fn stop(&self, _: String) {
            match *self {}
        }
    }
}

#[cfg(feature = "js-core")]
pub(crate) use nsh_js::{NetworkQueue, RequestId};
#[cfg(not(feature = "js-core"))]
pub(crate) use stub::NetworkQueue;
/// Identifies a request between JS and the network stack.
#[cfg(not(feature = "js-core"))]
pub(crate) type RequestId = u32;
