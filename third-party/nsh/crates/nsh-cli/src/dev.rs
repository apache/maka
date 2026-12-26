use std::{
    cell::Cell,
    collections::HashSet,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use anyhow::Context as _;
use notify::{RecursiveMode, Watcher};
use nsh_dev::{
    ClientEvent, DevServer,
    protocol::{HostPlatform, WS_PATH},
};

use crate::{build, logger, ui};

/// File events arriving within this window are coalesced into one rebuild,
/// or into a restart when one of them changes the app's Rust code.
const DEBOUNCE: Duration = Duration::from_millis(30);

/// A running dev server plus the source watcher feeding it.
pub(crate) struct DevSession {
    entry: PathBuf,
    src_dir: PathBuf,
    /// The app's directory (`nsh.json`, `locales/`, assets), which may
    /// sit above `src_dir` when `nsh.json` names `"entry"`.
    app_dir: PathBuf,
    /// Directories `nsh.json`'s `"watch"` skips: events inside them are
    /// not the app's.
    watch_ignored: Vec<PathBuf>,
    release: bool,
    /// The platform ID shared with the host for this run.
    app_id: Option<String>,
    server: DevServer,
    /// Whether other machines may connect.
    devices: Arc<Devices>,
    /// The modules of the last development build whose update went out
    /// (also when its bytecode then failed to compile): updates are
    /// computed against it.
    hot: std::cell::RefCell<Option<nsh_bundler::HotBundle>>,
    /// Persistent incremental hot bundler reused across edits.
    hot_bundler: std::cell::RefCell<Option<nsh_bundler::HotBundler>>,
    /// Cached `(code, source_map)` of the last `hot.script()` so unchanged
    /// rebuilds skip re-joining all modules and source maps.
    last_script: std::cell::RefCell<Option<(String, Option<String>)>>,
    /// Files read by the last good build (imports may be outside the app).
    watch_files: std::cell::RefCell<HashSet<PathBuf>>,
    /// Good builds so far: the first one is "built", the next "rebuilt".
    builds: Cell<u32>,
    /// Whether the last build failed; when true, fall back to directory-level
    /// source matching so creating a missing imported file recovers.
    build_failed: Cell<bool>,
    /// The running build's step ([`Self::rebuild_with`]).
    building: std::cell::RefCell<Option<ui::Step>>,
    /// A Rust app (`nsh.json` `"root"`): nothing to bundle, the hosts run
    /// its root; the session serves its assets, its web page and its logs.
    rust_root: bool,
    /// The token `nsh test --attach` drives the session's hosts with, kept
    /// where that command finds it while the session runs.
    _attach: Option<crate::dev_port::AttachFile>,
    /// The extension packages run on top of the app (`nsh run
    /// --extension`), by entry, and the API the app offers them.
    extensions: Vec<PathBuf>,
    extension_api: Option<nsh_package::ApiVersion>,
    /// The extensions the hosts run: one that changes reloads the app, as
    /// a module cannot be unloaded and its `activate` ran.
    published_extensions: std::cell::RefCell<Vec<nsh_dev::protocol::DevExtension>>,
}

/// `nsh run --auto-reload` / `nsh dev --auto-reload`: hosts apply each
/// build as it comes instead of offering "Update ready · Reload".
static AUTO_RELOAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Makes development sessions started from now on reload their hosts
/// on every build ([`DevServer::set_auto_reload`]).
pub(crate) fn set_auto_reload(on: bool) {
    AUTO_RELOAD.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Where a dev server listens.
#[derive(Clone, Copy)]
pub(crate) struct Listen {
    /// Its port, zero for one the OS allocates.
    pub(crate) port: u16,
    pub(crate) host: Ipv4Addr,
}

impl Listen {
    pub(crate) fn new(port: u16, network: bool) -> Self {
        let host = if network {
            Ipv4Addr::UNSPECIFIED
        } else {
            Ipv4Addr::LOCALHOST
        };
        Self { port, host }
    }
}

impl DevSession {
    /// Starts the server and publishes the first build (or its error).
    /// Hosts run the app with `limits` as an embedding app that sets them
    /// would (`--limits`), or with none, as an app on its own.
    pub(crate) fn start(
        entry: &Path,
        listen: Listen,
        release: bool,
        limits: Option<nsh_core::js::HostLimits>,
        app_id: Option<&str>,
    ) -> anyhow::Result<DevSession> {
        let entry = dunce::canonicalize(entry)
            .with_context(|| format!("entry not found: {}", entry.display()))?;
        let src_dir = entry
            .parent()
            .context("entry has no directory")?
            .to_path_buf();
        let devices = Arc::<Devices>::default();
        // The app's directory: its `nsh.json`'s, which may be above the
        // entry (`"entry"`); its assets are named from it.
        let app_dir = nsh_bundler::app_dir::app_dir_of(&entry);
        // What its `"watch"` leaves out of the watcher.
        let config = crate::package::read_config_or_default_on_parse_error(&entry)?;
        let watch_ignored = ignored_dirs(&config.watch.ignore, &app_dir);
        let server = start_server(listen, &app_dir, devices.clone())?;
        server.serve_files(crate::build::crate_assets().map(|a| (a.path, a.source)));
        server.install_commands(install_commands(&app_dir));
        server.set_limits(limits.map(|l| l.to_string()));
        server.set_auto_reload(AUTO_RELOAD.load(std::sync::atomic::Ordering::Relaxed));
        // `nsh test --attach` drives the hosts that take its steps, from this
        // machine, with the token only this user reads.
        let attach = match crate::dev_port::AttachFile::new(server.local_addr().port()) {
            Ok(attach) => {
                server.set_attach_token(Some(attach.token().to_owned()));
                Some(attach)
            }
            Err(err) => {
                ui::warn(format!(
                    "nsh test --attach cannot drive this session: {err:#}"
                ));
                None
            }
        };
        // Browsers too, when there is a web runtime to serve (`nsh run
        // --target web` builds it in a checkout).
        let rust_root = crate::rust_app::is_root(&entry);
        let extensions = crate::extension::dev_entries();
        let extension_api = if extensions.is_empty() {
            None
        } else {
            let config = crate::package::read_config(&entry)?;
            match crate::updater::extension_api(&config)? {
                Some(api) => Some(api),
                None => anyhow::bail!(
                    "--extension: the app declares no extension API (nsh.json \"extensions\": {{ \"api\" }})"
                ),
            }
        };
        if let Ok(Some(runtime)) = crate::runtime::web(crate::runtime::WebKind::Dev, false) {
            let (page, files) =
                crate::web::with_page_host(crate::web::dev_host(&runtime, rust_root)?, &entry)?;
            server.serve_web(page, files);
        }
        let session = DevSession {
            entry,
            src_dir,
            app_dir,
            watch_ignored,
            release,
            app_id: app_id.map(str::to_owned),
            server,
            devices,
            hot: Default::default(),
            hot_bundler: Default::default(),
            last_script: Default::default(),
            watch_files: Default::default(),
            builds: Cell::new(0),
            build_failed: Cell::new(false),
            building: Default::default(),
            rust_root,
            _attach: attach,
            extensions,
            extension_api,
            published_extensions: Default::default(),
        };
        session.rebuild();
        // A Rust app's hosts that connect (the terminal's) run the root
        // they were built with: the server tells them so.
        if session.rust_root {
            session.server.publish_root();
        }
        Ok(session)
    }

    /// Shows the step `label` until a host connects (its `• … connected`
    /// line) or the session ends.
    pub(crate) fn until_connected(&self, label: String) {
        *self.devices.starting() = Some(ui::Step::start(label));
    }

    /// The port the dev server listens on.
    pub(crate) fn port(&self) -> u16 {
        self.server.local_addr().port()
    }

    /// The session's dev server.
    pub(crate) fn server(&self) -> &DevServer {
        &self.server
    }

    /// WebSocket URL for hosts on this machine.
    pub(crate) fn local_url(&self) -> String {
        format!("ws://{}{WS_PATH}", self.local_endpoint())
    }

    /// WebSocket URL for a host reaching the server through `127.0.0.1`
    /// (such as an Android device over `adb reverse`).
    pub(crate) fn loopback_url(&self) -> String {
        format!("ws://{}:{}{WS_PATH}", Ipv4Addr::LOCALHOST, self.port())
    }

    /// The web host's page for browsers on this machine.
    pub(crate) fn web_url(&self) -> String {
        format!("http://{}/", self.local_endpoint())
    }

    fn local_endpoint(&self) -> SocketAddr {
        let addr = self.server.local_addr();
        if addr.ip().is_unspecified() {
            SocketAddr::from((Ipv4Addr::LOCALHOST, addr.port()))
        } else {
            addr
        }
    }

    /// This machine's addresses other machines reach the server on.
    fn network_ips(&self) -> Vec<Ipv4Addr> {
        match self.server.local_addr().ip() {
            std::net::IpAddr::V4(ip) if ip.is_unspecified() => lan_ips(),
            std::net::IpAddr::V4(ip) if !ip.is_loopback() => vec![ip],
            _ => Vec::new(),
        }
    }

    /// Prints where hosts can connect.
    pub(crate) fn print_urls(&self) {
        let port = self.server.local_addr().port();
        ui::note(format!("dev server {}", self.local_url()));
        let web = self.server.serves_web();
        if web {
            ui::detail(format!("browsers: {}", self.web_url()));
        }
        for ip in self.network_ips() {
            ui::detail(format!(
                "devices on this network: ws://{ip}:{port}{WS_PATH}"
            ));
            if web {
                ui::detail(format!("browsers on this network: http://{ip}:{port}/"));
            }
        }
    }

    /// Prints the page browsers open (`nsh run --target web`): the one
    /// address to open here, and dimmed, the same on this network (phones).
    pub(crate) fn print_web_url(&self) {
        let port = self.server.local_addr().port();
        ui::note(format!("open in a browser: {}", ui::link(&self.web_url())));
        if let Some(ip) = self.network_ips().first() {
            ui::detail(ui::dim(format!("on this network: http://{ip}:{port}/")));
        }
    }

    /// Rebuilds on source changes until `stop` returns true.
    pub(crate) fn watch(&self, stop: impl FnMut() -> anyhow::Result<bool>) -> anyhow::Result<()> {
        let result = self.watch_until(stop);
        self.devices.starting().take();
        // The session is over: its hosts going away (stopped by the
        // command, or with the server) is no news.
        self.devices.closing.store(true, Ordering::Relaxed);
        result
    }

    fn watch_until(&self, mut stop: impl FnMut() -> anyhow::Result<bool>) -> anyhow::Result<()> {
        let (tx, rx) = mpsc::channel();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event {
                    let _ = tx.send(event);
                }
            })?;
        watcher.watch(&self.src_dir, RecursiveMode::Recursive)?;
        ui::debug(format!("watching {}", ui::path(&self.src_dir)));
        // The app's Rust code: a change builds the app's hosts again.
        let rust = crate::rust_app::current();
        for dir in rust.iter().flat_map(|app| app.watched()) {
            if !dir.starts_with(&self.src_dir) {
                watcher.watch(dir, RecursiveMode::Recursive)?;
            }
        }
        let mut imported_dirs = HashSet::new();
        if self.app_dir != self.src_dir && imported_dirs.insert(self.app_dir.clone()) {
            watcher.watch(&self.app_dir, RecursiveMode::NonRecursive)?;
            ui::debug(format!("watching {}", ui::path(&self.app_dir)));
        }
        self.watch_imports(&mut watcher, &mut imported_dirs)?;
        loop {
            if ui::stop_requested() || stop()? {
                return Ok(());
            }
            // The developer reloaded a host that offered the new build.
            if self.devices.reload.swap(false, Ordering::Relaxed) {
                return Err(crate::rust_app::Restart.into());
            }
            let Ok(event) = rx.recv_timeout(Duration::from_millis(200)) else {
                continue;
            };
            // inotify reports reads too (FSEvents does not): the build's
            // own would start the next one, forever.
            if matches!(event.kind, notify::EventKind::Access(_)) {
                continue;
            }
            if let Some(app) = &rust
                && event
                    .paths
                    .iter()
                    .any(|p| app.is_rust(p) && !app.in_watch_ignore(p))
            {
                if self.rust_changed(app) == RustChange::Restart {
                    return Err(crate::rust_app::Restart.into());
                }
                continue;
            }
            if !self.should_rebuild(&event) {
                continue;
            }
            // A Rust change saved with this one (a checkout, a formatter)
            // starts the session again, which builds the TSX too: built
            // now, it would check its imports against the old UI sets.
            let deadline = Instant::now() + DEBOUNCE;
            let mut changed_paths = event.paths.clone();
            let is_rust = |p: &Path| {
                rust.as_ref()
                    .is_some_and(|app| app.is_rust(p) && !app.in_watch_ignore(p))
            };
            if collect_until_deadline(&rx, deadline, is_rust, &mut changed_paths)
                && let Some(app) = &rust
            {
                if self.rust_changed(app) == RustChange::Restart {
                    return Err(crate::rust_app::Restart.into());
                }
                continue;
            }
            self.rebuild_with(Some(&changed_paths));
            self.watch_imports(&mut watcher, &mut imported_dirs)?;
        }
    }

    /// The app's Rust code changed. Without a host that asks before
    /// reloading, the session starts again now. Otherwise its hosts are
    /// built anew while the running ones stay up, and the hosts offer the
    /// developer to reload ([`DevServer::restart_ready`]); a build that
    /// fails is reported to them, and the app keeps running.
    fn rust_changed(&self, app: &crate::rust_app::RustApp) -> RustChange {
        rust_change(
            self.server.prompting_clients(),
            || {
                ui::note("the app's Rust code changed: building it while the app runs");
                self.server.building();
                app.prebuild()
            },
            || {
                ui::done("built the app's Rust code: reload in the app to run it");
                self.server.restart_ready();
            },
            |error| {
                ui::report(&error);
                self.server.publish_error(format!("{error:#}"));
            },
        )
    }

    /// Watch the directories of shared imports, so atomic saves and new
    /// modules work as they do inside the app. Its own tree is watched above.
    fn watch_imports(
        &self,
        watcher: &mut impl Watcher,
        watched: &mut HashSet<PathBuf>,
    ) -> anyhow::Result<()> {
        for dir in self
            .watch_files
            .borrow()
            .iter()
            .filter_map(|path| path.parent())
        {
            if !dir.starts_with(&self.src_dir) && watched.insert(dir.to_path_buf()) {
                watcher.watch(dir, RecursiveMode::NonRecursive)?;
                ui::debug(format!("watching shared source {}", ui::path(dir)));
            }
        }
        Ok(())
    }

    /// Serves the assets `built` imports by name, whatever their type: the
    /// app's directory itself serves only its media files. It is the one
    /// the build named them from (an entry below its app names them from
    /// the app's directory), so a literal `asset:/` URL finds what a
    /// package of the app holds.
    fn serve_assets(&self, built: &build::Built) {
        if let Some(root) = &built.asset_root {
            self.server.set_assets_root(Some(root.clone()));
        }
        self.server.serve_files(
            built
                .assets
                .iter()
                .map(|asset| (asset.path.clone(), asset.source.clone())),
        );
    }

    fn rebuild(&self) {
        self.rebuild_with(None);
    }

    fn rebuild_with(&self, changed_paths: Option<&[PathBuf]>) {
        // A Rust app has no JS: its Rust code's changes restart the session.
        if self.rust_root {
            return;
        }
        // Its spinner ends with the build's line ([`Self::published`],
        // [`Self::failed`]), or here.
        self.building.replace(Some(ui::Step::start(format!(
            "building {}",
            ui::path(&self.entry)
        ))));
        self.build(changed_paths);
        self.building.take();
    }

    fn build(&self, changed_paths: Option<&[PathBuf]>) {
        self.server.building();
        let Some((extensions, extension_files)) = self.build_extensions() else {
            return;
        };
        // Another extension build: the app starts again with it.
        let extensions_changed = *self.published_extensions.borrow() != extensions;
        let id = || {
            // The build has already read the manifest; this id is for the
            // app info the server carries, so a race here stays best-effort.
            self.app_id
                .clone()
                .or_else(|| crate::package::app_id(&self.entry).ok())
        };
        if self.release {
            match build::compile_with_id(&self.entry, true, self.app_id.as_deref()) {
                Ok(built) => {
                    self.note_web_view(built.native_use.as_ref().is_none_or(|u| u.web_view));
                    self.watch_files.replace(
                        built
                            .watch_files
                            .iter()
                            .chain(&extension_files)
                            .cloned()
                            .collect(),
                    );
                    self.serve_assets(&built);
                    let capabilities = built.capabilities_json();
                    self.published_extensions.replace(extensions.clone());
                    let summary =
                        self.summary(built.code.len(), built.bytecode.len(), built.elapsed);
                    self.server.publish(
                        built.bytecode,
                        built.code,
                        built.source_map,
                        nsh_dev::AppInfo {
                            capabilities,
                            url_schemes: built.url_schemes,
                            id: id(),
                            window: crate::package::window_json(&self.entry),
                            application: crate::package::application_json(&self.entry),
                            extensions,
                        },
                        None,
                        built.ui_sets,
                    );
                    self.published(summary);
                }
                Err(err) => self.failed(err),
            }
            return;
        }
        let start = Instant::now();
        let hot_result: Result<nsh_bundler::HotBundle, build::BuildError> = (|| {
            let mut slot = self.hot_bundler.borrow_mut();
            let bundler = match slot.as_mut() {
                Some(b) => b,
                None => {
                    let b = nsh_bundler::HotBundler::new(&self.entry, &crate::ui_sets())?;
                    slot.insert(b)
                }
            };
            match changed_paths {
                Some(paths) => Ok(bundler.rebuild_changed(paths)?),
                None => Ok(bundler.rebuild()?),
            }
        })();
        match hot_result {
            Ok(hot) => {
                // Other capabilities: the app starts again under them.
                let hot_patch = self
                    .hot
                    .borrow()
                    .as_ref()
                    .filter(|previous| {
                        previous.capabilities == hot.capabilities && !extensions_changed
                    })
                    .map(|previous| hot.patch(previous));
                let cached = if matches!(hot_patch, Some(nsh_bundler::HotPatch::Unchanged)) {
                    self.last_script.borrow().clone()
                } else {
                    None
                };
                let (code, source_map) = match cached {
                    Some(cached) => cached,
                    None => {
                        let script = hot.script();
                        *self.last_script.borrow_mut() = Some(script.clone());
                        script
                    }
                };
                let built = build::hot_built(&hot, code, source_map, start.elapsed());
                // The compiled `<WebView>` passes the tag `webview` to
                // `element` (`nsh_bundler::NativeUse::web_view`).
                self.note_web_view(built.code.contains("webview"));
                self.watch_files.replace(
                    built
                        .watch_files
                        .iter()
                        .chain(&extension_files)
                        .cloned()
                        .collect(),
                );
                self.serve_assets(&built);
                let patch = match hot_patch {
                    Some(nsh_bundler::HotPatch::Update { code, source_map }) => {
                        Some((code, source_map))
                    }
                    // Nothing to replace; hosts still clear a build error.
                    Some(nsh_bundler::HotPatch::Unchanged) => Some(("true".to_owned(), None)),
                    Some(nsh_bundler::HotPatch::Reload) | None => None,
                };
                let capabilities = built.capabilities_json();
                let code = built.code.len();
                let mut bytecode = 0;
                // Hosts running the last build need only the update: it goes
                // out before the script compiles to bytecode.
                let published = self.server.publish_hot(
                    built.code,
                    built.source_map,
                    nsh_dev::AppInfo {
                        capabilities,
                        url_schemes: built.url_schemes,
                        id: id(),
                        window: crate::package::window_json(&self.entry),
                        application: crate::package::application_json(&self.entry),
                        extensions: extensions.clone(),
                    },
                    patch,
                    built.ui_sets,
                    |script| build::hot_bytecode(script).inspect(|b| bytecode = b.len()),
                );
                // Hosts may run its update even when its bytecode did not
                // compile: the next update is computed from it.
                *self.hot.borrow_mut() = Some(hot);
                self.published_extensions.replace(extensions);
                match published {
                    Ok(()) => {
                        let summary = self.summary(code, bytecode, start.elapsed());
                        self.published(summary);
                    }
                    Err(err) => self.failed(err),
                }
            }
            Err(err) => self.failed(err),
        }
    }

    /// Builds the session's extensions for the API the app offers and
    /// serves their files: what the hosts run, and the files their builds
    /// read. `None` when one failed (reported to the hosts).
    fn build_extensions(&self) -> Option<(Vec<nsh_dev::protocol::DevExtension>, Vec<PathBuf>)> {
        let mut extensions = Vec::new();
        let mut files = Vec::new();
        for entry in &self.extensions {
            let api = self
                .extension_api
                .expect("an app with extensions offers an API");
            match crate::extension::compile_dev(entry, api) {
                Ok(built) => {
                    self.server.serve_files(built.assets);
                    files.extend(built.watch_files);
                    extensions.push(built.extension);
                }
                Err(err) => {
                    self.build_failed.set(true);
                    let plain = err.plain.clone();
                    ui::report(&err.into_error(entry));
                    self.server.publish_error(plain);
                    return None;
                }
            }
        }
        extensions.sort_by(|a, b| a.id.cmp(&b.id));
        Some((extensions, files))
    }

    /// Tells a Rust app's Linux development host whether the app may make
    /// a web view: by its bundle (`bundle`), or as `nsh.json` keeps
    /// `webview` ([`crate::rust_app::set_dev_bundle_web_view`]).
    fn note_web_view(&self, bundle: bool) {
        let kept = || {
            // The build has already read the manifest; this only keeps the
            // host's earlier webview decision in step with it when it can.
            crate::package::read_config(&self.entry)
                .is_ok_and(|c| c.features.iter().any(|f| f == "webview"))
        };
        crate::rust_app::set_dev_bundle_web_view(bundle || kept());
    }

    /// What the line of a good build says after its path: its sizes (`code`
    /// bytes of JS, `bytecode` bytes of bytecode, 0 when it kept the last
    /// build's) and `elapsed` the first time, then `elapsed` alone.
    fn summary(&self, code: usize, bytecode: usize, elapsed: Duration) -> String {
        if self.builds.get() == 0 {
            build::summary(code, bytecode, 0, "", elapsed)
        } else {
            ui::dim(format!("({})", ui::duration(elapsed)))
        }
    }

    /// `✓ Built App.tsx (...)`, then `✓ Rebuilt App.tsx (18ms), 2 devices`.
    fn published(&self, summary: String) {
        self.building.take();
        self.build_failed.set(false);
        let entry = ui::path(&self.entry);
        let builds = self.builds.get();
        self.builds.set(builds + 1);
        if builds == 0 {
            return ui::done(format!("built {entry} {summary}"));
        }
        let devices = match self.server.clients() {
            0 => String::new(),
            1 => ", 1 device".to_owned(),
            n => format!(", {n} devices"),
        };
        ui::done(format!("rebuilt {entry} {summary}{}", ui::dim(devices)));
    }

    fn failed(&self, err: build::BuildError) {
        self.building.take();
        self.build_failed.set(true);
        let plain = err.plain.clone();
        ui::report(&err.into_error(&self.entry));
        self.server.publish_error(plain);
    }

    fn should_rebuild(&self, event: &notify::Event) -> bool {
        should_rebuild(
            event,
            &self.src_dir,
            &self.app_dir,
            &self.watch_ignored,
            &self.watch_files.borrow(),
            self.build_failed.get(),
        )
    }
}

impl Drop for DevSession {
    fn drop(&mut self) {
        // The server stops next.
        self.devices.closing.store(true, Ordering::Relaxed);
    }
}

/// The hosts connected to the dev server: what they do is shown as `•`
/// lines, their log lines with their names.
#[derive(Default)]
struct Devices {
    connected: Mutex<Vec<String>>,
    /// The session ends.
    closing: AtomicBool,
    /// A host asked to start the session again with the app's Rust code
    /// built anew ([`ClientEvent::Reload`]).
    reload: AtomicBool,
    /// The step that waits for the first host ([`DevSession::until_connected`]).
    starting: Mutex<Option<ui::Step>>,
}

impl Devices {
    fn connected(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        self.connected.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn starting(&self) -> std::sync::MutexGuard<'_, Option<ui::Step>> {
        self.starting.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn on_event(&self, event: ClientEvent) {
        match event {
            ClientEvent::Connected { device, build } => {
                self.starting().take();
                let build = build.map_or(String::new(), |b| format!(", build {b}"));
                ui::event(format!("{device} connected{build}"));
                self.connected().push(device);
            }
            ClientEvent::CannotRun {
                device,
                missing,
                install,
            } => {
                let label = short_name(&self.connected(), &device);
                let install =
                    install.map_or(String::new(), |c| format!(": {c} installs this app's host"));
                ui::warn(format!(
                    "{label}: its host has no {} (it was built for another app){install}",
                    missing.join(", ")
                ));
            }
            ClientEvent::Disconnected { device } => {
                {
                    let mut connected = self.connected();
                    if let Some(i) = connected.iter().position(|d| *d == device) {
                        connected.remove(i);
                    }
                }
                if !self.closing.load(Ordering::Relaxed) {
                    ui::event(ui::dim(format!("{device} disconnected")));
                }
            }
            ClientEvent::Log(log) => {
                let (label, several) = {
                    let connected = self.connected();
                    (short_name(&connected, &log.device), connected.len() > 1)
                };
                let device = logger::Device {
                    name: &log.device,
                    label: &label,
                    several,
                };
                logger::device(&device, log.level, &log.target, &log.message);
            }
            ClientEvent::Reload { device } => {
                let label = short_name(&self.connected(), &device);
                ui::event(format!("{label} reloads the app"));
                self.reload.store(true, Ordering::Relaxed);
            }
            // Only a test session's traced app sends its batches.
            ClientEvent::Trace { .. } => {}
        }
    }
}

/// `device` without its model ("iOS Simulator (iPhone 16 Plus)": "iOS
/// Simulator"), unless another connected device has that name too.
fn short_name(connected: &[String], device: &str) -> String {
    let short = |name: &str| name.split_once(" (").map_or(name, |(s, _)| s).to_owned();
    let name = short(device);
    let shared = connected
        .iter()
        .any(|other| other != device && short(other) == name);
    if shared { device.to_owned() } else { name }
}

/// The commands that install the app in `dir`'s host, for the platforms
/// `nsh run` has a target for.
fn install_commands(dir: &Path) -> Vec<(HostPlatform, String)> {
    let app = match ui::path(dir) {
        dot if dot == "." => String::new(),
        path if path.contains(' ') => format!(" '{path}'"),
        path => format!(" {path}"),
    };
    use crate::run::Target;
    // The target this machine's `nsh run` defaults to goes without a flag.
    let run = |target: Target, name: &str| {
        if target == Target::native() {
            format!("nsh run{app}")
        } else {
            format!("nsh run{app} --target {name}")
        }
    };
    vec![
        (HostPlatform::MacCatalyst, run(Target::Catalyst, "catalyst")),
        (HostPlatform::MacOs, run(Target::Macos, "macos")),
        (HostPlatform::Linux, run(Target::Linux, "linux")),
        (HostPlatform::Windows, run(Target::Windows, "windows")),
        (HostPlatform::Gpui, run(Target::Gpui, "gpui")),
        (HostPlatform::Tui, run(Target::Tui, "tui")),
        (HostPlatform::IosSimulator, run(Target::Ios, "ios")),
        (HostPlatform::Android, run(Target::Android, "android")),
        (HostPlatform::Web, run(Target::Web, "web")),
    ]
}

fn start_server(
    listen: Listen,
    assets_root: &Path,
    devices: Arc<Devices>,
) -> anyhow::Result<DevServer> {
    let Listen { port, host } = listen;
    if ui::stop_requested() {
        anyhow::bail!("development session is stopping");
    }
    let addr = SocketAddr::from((host, port));
    DevServer::start(
        addr,
        nsh_js::BYTECODE_VERSION,
        Some(assets_root.to_path_buf()),
        move |event| devices.on_event(event),
    )
    .map_err(|error| {
        let message = if error.kind() == std::io::ErrorKind::AddrInUse {
            format!(
                "start dev server: port {port} is taken; stop what uses it or choose another --port"
            )
        } else {
            format!("start dev server on port {port}")
        };
        anyhow::Error::new(error).context(message)
    })
}

/// Waits out the debounce of a source change: whether one of the events
/// arriving until `deadline` changes the app's Rust code (`is_rust`; the
/// first that does ends the wait). Reads change nothing, as in the watch
/// loop.
/// What a change to the app's Rust code does to a development session.
#[derive(Debug, PartialEq, Eq)]
enum RustChange {
    /// It starts again now.
    Restart,
    /// It keeps running until a host reloads ([`ClientEvent::Reload`]).
    Wait,
}

/// A change to the app's Rust code with `prompting` hosts that ask before
/// reloading: none starts the session again; else `prebuild` builds what
/// the next one runs, then `ready` offers it or `failed` reports its error.
fn rust_change(
    prompting: usize,
    prebuild: impl FnOnce() -> anyhow::Result<()>,
    ready: impl FnOnce(),
    failed: impl FnOnce(anyhow::Error),
) -> RustChange {
    if prompting == 0 {
        return RustChange::Restart;
    }
    match prebuild() {
        Ok(()) => ready(),
        Err(error) => failed(error),
    }
    RustChange::Wait
}

fn collect_until_deadline(
    rx: &mpsc::Receiver<notify::Event>,
    deadline: Instant,
    is_rust: impl Fn(&Path) -> bool,
    changed_paths: &mut Vec<PathBuf>,
) -> bool {
    while let Ok(event) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if !matches!(event.kind, notify::EventKind::Access(_)) {
            if event.paths.iter().any(|p| is_rust(p)) {
                return true;
            }
            changed_paths.extend(event.paths);
        }
    }
    false
}

#[cfg(test)]
fn rust_changed_until(
    rx: &mpsc::Receiver<notify::Event>,
    deadline: Instant,
    is_rust: impl Fn(&Path) -> bool,
) -> bool {
    let mut ignored = Vec::new();
    collect_until_deadline(rx, deadline, is_rust, &mut ignored)
}

/// Match canonical watcher paths even when an ignored directory does not
/// exist yet or an event reports a file that was deleted or renamed.
fn normalize_watch_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = dunce::canonicalize(path) {
        return canonical;
    }
    let mut missing = Vec::new();
    let mut cur = path;
    while let Some(name) = cur.file_name() {
        missing.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            break;
        };
        if !parent.as_os_str().is_empty()
            && let Ok(mut canonical) = dunce::canonicalize(parent)
        {
            for part in missing.iter().rev() {
                canonical.push(part);
            }
            return canonical;
        }
        cur = parent;
    }
    path.to_path_buf()
}

fn is_excluded_path(path: &Path, src_dir: &Path, app_dir: &Path, ignored: &[PathBuf]) -> bool {
    // Inside the app, the generated `.nsh` and installed `node_modules` are
    // not its sources. The directories the app itself lives in are not
    // judged: an app kept below one of that name still rebuilds. Only what
    // follows the prefix `path` shares with the app directory is judged, so
    // `../shared` next to the app counts as source, while `node_modules/pkg`
    // of a project above the app stays excluded.
    let shared = path
        .components()
        .zip(app_dir.components())
        .take_while(|(a, b)| a == b)
        .count();
    path.components()
        .skip(shared)
        .any(|c| c.as_os_str() == ".nsh" || c.as_os_str() == "node_modules")
        || in_nested_checkout(src_dir, path)
        || ignored.iter().any(|dir| path.starts_with(dir))
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            extensions
                .iter()
                .any(|candidate| ext.eq_ignore_ascii_case(candidate))
        })
}

fn is_source_extension(path: &Path) -> bool {
    has_extension(
        path,
        &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts", "json"],
    )
}

fn is_asset_extension(path: &Path) -> bool {
    // Images, audio, video, and fonts imported by `nsh-bundler`.
    has_extension(
        path,
        &[
            "png", "jpg", "jpeg", "gif", "webp", "heic", "svg", "wav", "m4a", "aac", "mp3", "mp4",
            "mov", "m4v", "webm", "ttf", "otf", "woff", "woff2",
        ],
    )
}

fn is_locale_path(path: &Path, app_dir: &Path) -> bool {
    path.starts_with(app_dir.join("locales"))
        && matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("yml" | "yaml" | "json" | "toml")
        )
}

fn is_app_config(path: &Path, src_dir: &Path, app_dir: &Path) -> bool {
    path == app_dir.join("nsh.json")
        || path == src_dir.join("nsh.json")
        || path == app_dir.join("nsh.lock")
}

/// Decides whether `event` should trigger a JS/TSX rebuild.
///
/// After a successful build (`!build_failed && !watch_files.is_empty()`), only
/// exact recorded bundler inputs, app configuration files, and `locales/` files
/// rebuild so unimported scripts or test fixtures in the same directory do not
/// reload the app. After a build error, matching keeps the previously recorded
/// bundler inputs and widens to any non-ignored source or asset extension so
/// fixing a watched file or creating a missing import recovers automatically.
fn should_rebuild(
    event: &notify::Event,
    src_dir: &Path,
    app_dir: &Path,
    ignored: &[PathBuf],
    watch_files: &HashSet<PathBuf>,
    build_failed: bool,
) -> bool {
    let filter_by_inputs = !build_failed && !watch_files.is_empty();
    event.paths.iter().any(|raw| {
        let path = normalize_watch_path(raw);
        if is_excluded_path(raw, src_dir, app_dir, ignored)
            || is_excluded_path(&path, src_dir, app_dir, ignored)
        {
            return false;
        }
        if is_app_config(&path, src_dir, app_dir)
            || is_app_config(raw, src_dir, app_dir)
            || is_locale_path(&path, app_dir)
            || is_locale_path(raw, app_dir)
        {
            return true;
        }
        if filter_by_inputs {
            watch_files.contains(&path) || watch_files.contains(raw)
        } else {
            watch_files.contains(&path)
                || watch_files.contains(raw)
                || is_source_extension(&path)
                || is_asset_extension(&path)
        }
    })
}

/// The absolute directories `ignore` names (`nsh.json`'s `"watch.ignore"`):
/// resolve relative entries against `dir` so `../shared` matches the
/// canonical paths of imported modules and local Rust dependencies.
pub(crate) fn ignored_dirs(ignore: &[String], dir: &Path) -> Vec<PathBuf> {
    ignore
        .iter()
        .map(|entry| {
            let path = Path::new(entry);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                normalize_watch_path(&dir.join(path))
            }
        })
        .collect()
}

/// Whether `path` is in another Git checkout kept below `root` (a
/// `git worktree` or a clone in `.worktrees/`): a directory between them
/// holds its own `.git`. Its edits are not the app's.
pub(crate) fn in_nested_checkout(root: &Path, path: &Path) -> bool {
    let Ok(rest) = path.strip_prefix(root) else {
        return false;
    };
    let mut dir = root.to_path_buf();
    let mut parts = rest.components().peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            break;
        }
        dir.push(part);
        if dir.join(".git").exists() {
            return true;
        }
    }
    false
}

/// Private IPv4 addresses of physical network interfaces (`en*`; on Linux
/// also `eth*` and Wi-Fi's `wl*`), where devices on the same Wi-Fi or
/// Ethernet can reach this machine. VPN and proxy tunnels are skipped.
#[cfg(unix)]
pub(crate) fn lan_ips() -> Vec<Ipv4Addr> {
    let mut ips = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills a linked list that we walk read-only and free
    // with freeifaddrs.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return ips;
        }
        let mut cur = list;
        while let Some(ifa) = cur.as_ref() {
            cur = ifa.ifa_next;
            if ifa.ifa_addr.is_null() || i32::from((*ifa.ifa_addr).sa_family) != libc::AF_INET {
                continue;
            }
            let name = std::ffi::CStr::from_ptr(ifa.ifa_name).to_string_lossy();
            if !["en", "eth", "wl"].iter().any(|p| name.starts_with(p)) {
                continue;
            }
            let addr = &*(ifa.ifa_addr as *const libc::sockaddr_in);
            let ip = Ipv4Addr::from(u32::from_be(addr.sin_addr.s_addr));
            if ip.is_private() && !ips.contains(&ip) {
                ips.push(ip);
            }
        }
        libc::freeifaddrs(list);
    }
    ips
}

/// Private IPv4 addresses of the Ethernet and Wi-Fi adapters that are up
/// (by Windows' interface types: VPN, Hyper-V and WSL adapters are of
/// other types).
#[cfg(windows)]
pub(crate) fn lan_ips() -> Vec<Ipv4Addr> {
    use windows_sys::Win32::{
        Foundation::ERROR_BUFFER_OVERFLOW,
        NetworkManagement::{
            IpHelper::{
                GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
                GetAdaptersAddresses, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211,
                IP_ADAPTER_ADDRESSES_LH,
            },
            Ndis::IfOperStatusUp,
        },
        Networking::WinSock::{AF_INET, SOCKADDR_IN},
    };

    let mut ips = Vec::new();
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    // u64s keep the structures written into the buffer aligned.
    let mut buffer: Vec<u64> = vec![0; 2048];
    loop {
        let mut size = (buffer.len() * 8) as u32;
        // SAFETY: the buffer holds `size` writable bytes.
        let result = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_INET),
                flags,
                std::ptr::null(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if result == ERROR_BUFFER_OVERFLOW {
            buffer = vec![0; (size as usize).div_ceil(8)];
            continue;
        }
        if result != 0 {
            return ips;
        }
        break;
    }
    let mut adapter = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    // SAFETY: the call filled the buffer with a linked list of adapters and
    // their addresses, all inside it, walked read-only while it lives.
    unsafe {
        while let Some(a) = adapter.as_ref() {
            adapter = a.Next;
            if a.OperStatus != IfOperStatusUp
                || !matches!(a.IfType, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)
            {
                continue;
            }
            let mut unicast = a.FirstUnicastAddress;
            while let Some(u) = unicast.as_ref() {
                unicast = u.Next;
                let addr = u.Address.lpSockaddr;
                if addr.is_null() || (*addr).sa_family != AF_INET {
                    continue;
                }
                let addr = &*(addr as *const SOCKADDR_IN);
                let ip = Ipv4Addr::from(u32::from_be(addr.sin_addr.S_un.S_addr));
                if ip.is_private() && !ips.contains(&ip) {
                    ips.push(ip);
                }
            }
        }
    }
    ips
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::Listen;

    fn on_network(port: u16) -> Listen {
        Listen::new(port, true)
    }

    #[test]
    fn only_a_network_listen_is_open_to_other_machines() {
        let dir = std::env::temp_dir();
        let local = Listen::new(0, false);
        let server = super::start_server(local, &dir, Default::default()).unwrap();
        assert!(server.local_addr().ip().is_loopback());
        let server = super::start_server(on_network(0), &dir, Default::default()).unwrap();
        assert!(server.local_addr().ip().is_unspecified());
    }

    #[test]
    fn explicit_host_is_the_bound_address() {
        let listen = Listen {
            port: 0,
            host: Ipv4Addr::LOCALHOST,
        };
        let server =
            super::start_server(listen, &std::env::temp_dir(), Default::default()).unwrap();
        assert_eq!(server.local_addr().ip(), listen.host);
    }

    #[test]
    fn loopback_url_targets_127_0_0_1_even_when_bound_to_all_interfaces() {
        let dir = std::env::temp_dir().join(format!("nsh-loopback-url-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        std::fs::write(&entry, "export default function App() { return null; }\n").unwrap();
        let session = super::DevSession::start(&entry, on_network(0), false, None, None).unwrap();
        let expected = format!("ws://127.0.0.1:{}{}", session.port(), super::WS_PATH);
        assert_eq!(session.loopback_url(), expected);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn invalid_json_syntax_starts_a_session_but_unreadable_config_does_not() {
        let dir = std::env::temp_dir().join(format!("nsh-dev-bad-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        std::fs::write(
            &entry,
            "import { mount, Text } from 'nsh'; mount(() => <Text />);\n",
        )
        .unwrap();
        std::fs::write(dir.join("nsh.json"), "{ broken").unwrap();
        let session = super::DevSession::start(&entry, on_network(0), false, None, None).unwrap();
        assert!(session.build_failed.get());
        drop(session);

        std::fs::write(dir.join("nsh.json"), b"{ \"name\": \"Caf\xe9\" }").unwrap();
        let error = super::DevSession::start(&entry, on_network(0), false, None, None)
            .err()
            .expect("an unreadable config fails");
        assert!(format!("{error:#}").contains("nsh.json"), "{error:#}");
        std::fs::remove_file(dir.join("nsh.json")).unwrap();
        std::fs::create_dir(dir.join("nsh.json")).unwrap();
        let error = super::DevSession::start(&entry, on_network(0), false, None, None)
            .err()
            .expect("an unreadable config fails");
        assert!(format!("{error:#}").contains("nsh.json"), "{error:#}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn occupied_port_fails_without_moving_or_stopping_the_listener() {
        let taken = std::net::TcpListener::bind(("0.0.0.0", 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let error =
            super::start_server(on_network(port), &std::env::temp_dir(), Default::default())
                .err()
                .expect("must not move to another port");
        assert!(error.to_string().contains(&format!("port {port}")));
        assert_eq!(
            error
                .root_cause()
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .kind(),
            std::io::ErrorKind::AddrInUse
        );
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
    }

    #[test]
    fn zero_allocates_a_port_and_an_explicit_port_is_kept() {
        let dir = std::env::temp_dir();
        let server = super::start_server(on_network(0), &dir, Default::default()).unwrap();
        let port = server.local_addr().port();
        assert_ne!(port, 0);
        drop(server);
        let server = super::start_server(on_network(port), &dir, Default::default()).unwrap();
        assert_eq!(server.local_addr().port(), port);
    }

    #[test]
    fn devices_go_by_short_names_unless_two_share_one() {
        let connected = [
            "iOS Simulator (iPhone 16 Plus)".to_owned(),
            "Mac Catalyst".to_owned(),
        ];
        assert_eq!(
            super::short_name(&connected, &connected[0]),
            "iOS Simulator"
        );
        assert_eq!(
            super::short_name(&connected, "Mac Catalyst"),
            "Mac Catalyst"
        );
        let two = [
            "iOS Simulator (iPhone 16 Plus)".to_owned(),
            "iOS Simulator (iPad Air)".to_owned(),
        ];
        assert_eq!(super::short_name(&two, &two[1]), "iOS Simulator (iPad Air)");
    }

    #[test]
    fn a_rust_change_right_after_a_tsx_change_is_not_lost() {
        use std::{path::Path, time::Instant};

        use notify::{
            Event, EventKind,
            event::{AccessKind, DataChange, ModifyKind},
        };

        let saved = |path: &str| {
            Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
                .add_path(path.into())
        };
        let is_rust = |path: &Path| path.extension().is_some_and(|e| e == "rs");
        let (tx, rx) = std::sync::mpsc::channel();
        // `App.tsx`, then `src/lib.rs` within the debounce (a checkout, a
        // formatter): the session starts again.
        tx.send(saved("/app/App.tsx")).unwrap();
        tx.send(saved("/app/src/lib.rs")).unwrap();
        let deadline = Instant::now() + super::DEBOUNCE;
        assert!(super::rust_changed_until(&rx, deadline, is_rust));
        // A read of the Rust code (inotify reports a build's own) is no
        // change: only the TSX is built again.
        tx.send(saved("/app/App.tsx")).unwrap();
        tx.send(Event::new(EventKind::Access(AccessKind::Read)).add_path("/app/src/lib.rs".into()))
            .unwrap();
        let deadline = Instant::now() + super::DEBOUNCE;
        assert!(!super::rust_changed_until(&rx, deadline, is_rust));
    }

    #[test]
    fn edits_in_a_checkout_kept_in_the_app_do_not_rebuild_it() {
        use notify::{
            Event, EventKind,
            event::{DataChange, ModifyKind},
        };

        let dir = dunce::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("nsh-nested-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let nested = dir.join(".worktrees/feature");
        std::fs::create_dir_all(nested.join("src")).unwrap();
        std::fs::write(nested.join(".git"), "gitdir: elsewhere\n").unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let saved = |path: std::path::PathBuf| {
            Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content))).add_path(path)
        };
        let no_ignored: Vec<std::path::PathBuf> = Vec::new();
        let no_watch_files = std::collections::HashSet::new();
        assert!(super::should_rebuild(
            &saved(dir.join("App.tsx")),
            &dir,
            &dir,
            &no_ignored,
            &no_watch_files,
            false,
        ));
        assert!(super::should_rebuild(
            &saved(dir.join("src/view.tsx")),
            &dir,
            &dir,
            &no_ignored,
            &no_watch_files,
            false,
        ));
        assert!(!super::should_rebuild(
            &saved(nested.join("App.tsx")),
            &dir,
            &dir,
            &no_ignored,
            &no_watch_files,
            false,
        ));
        assert!(!super::should_rebuild(
            &saved(nested.join("src/view.tsx")),
            &dir,
            &dir,
            &no_ignored,
            &no_watch_files,
            false,
        ));
        // The app's own `.git` is not a checkout below it.
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        assert!(super::should_rebuild(
            &saved(dir.join("App.tsx")),
            &dir,
            &dir,
            &no_ignored,
            &no_watch_files,
            false,
        ));
        // What `watch.ignore` names is skipped, however it is spelled.
        let ignored = super::ignored_dirs(
            &[
                "vendor".into(),
                "third/jpeg".into(),
                nested.to_string_lossy().into(),
            ],
            &dir,
        );
        assert_eq!(
            ignored,
            vec![
                dir.join("vendor"),
                dir.join("third/jpeg"),
                dir.join(".worktrees/feature")
            ]
        );
        assert!(!super::should_rebuild(
            &saved(dir.join("vendor/lib.ts")),
            &dir,
            &dir,
            &ignored,
            &no_watch_files,
            false,
        ));
        assert!(!super::should_rebuild(
            &saved(dir.join("third/jpeg/turbo.ts")),
            &dir,
            &dir,
            &ignored,
            &no_watch_files,
            false,
        ));
        assert!(super::should_rebuild(
            &saved(dir.join("third/png.ts")),
            &dir,
            &dir,
            &ignored,
            &no_watch_files,
            false,
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Removes its directory when dropped, so a failing assertion leaves
    /// nothing behind.
    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn watch_ignore_resolves_siblings_of_the_app() {
        let root = TempDir(
            std::env::temp_dir().join(format!("nsh-ignore-sibling-{}", std::process::id())),
        );
        std::fs::create_dir_all(root.0.join("app")).unwrap();
        std::fs::create_dir_all(root.0.join("shared")).unwrap();
        let root_dir = dunce::canonicalize(&root.0).unwrap();
        let app = root_dir.join("app");
        let ignored = super::ignored_dirs(&["../shared".into(), "../generated/types".into()], &app);

        assert_eq!(
            ignored,
            [root_dir.join("shared"), root_dir.join("generated/types")]
        );
    }

    /// Only `.nsh` and `node_modules` inside the app are left out, not those
    /// in the path of the directory the app is kept in, with the entry in
    /// the app directory or in a subdirectory of it (`"entry"`).
    #[test]
    fn an_app_below_a_nsh_or_node_modules_directory_still_rebuilds() {
        use notify::{
            Event, EventKind,
            event::{DataChange, ModifyKind},
        };

        let saved = |path: std::path::PathBuf| {
            Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content))).add_path(path)
        };
        let no_ignored: Vec<std::path::PathBuf> = Vec::new();
        let no_watch_files = std::collections::HashSet::new();
        for kept_in in [".nsh", "node_modules"] {
            for entry_dir in ["", "app"] {
                let kept = TempDir(std::env::temp_dir().join(format!(
                    "nsh-kept-below-{}-{}-{}",
                    std::process::id(),
                    kept_in.trim_start_matches('.'),
                    if entry_dir.is_empty() {
                        "root"
                    } else {
                        entry_dir
                    }
                )));
                let app = kept.0.join(kept_in).join("proj");
                std::fs::create_dir_all(app.join(entry_dir)).unwrap();
                std::fs::create_dir_all(kept.0.join(kept_in).join("shared")).unwrap();
                let app = dunce::canonicalize(&app).unwrap();
                let src = app.join(entry_dir);
                let shared = app.parent().unwrap().join("shared");
                let rebuilds = |path: std::path::PathBuf| {
                    super::should_rebuild(
                        &saved(path),
                        &src,
                        &app,
                        &no_ignored,
                        &no_watch_files,
                        false,
                    )
                };
                let case = format!("{kept_in} entry_dir={entry_dir:?}");
                assert!(rebuilds(src.join("App.tsx")), "{case}");
                assert!(rebuilds(app.join("lib/x.ts")), "{case}");
                assert!(rebuilds(app.join("nsh.json")), "{case}");
                assert!(rebuilds(shared.join("util.ts")), "{case}");
                assert!(!rebuilds(app.join(".nsh/types/index.ts")), "{case}");
                assert!(!rebuilds(app.join("node_modules/pkg/index.js")), "{case}");
            }
        }
    }

    #[test]
    fn watcher_filters_unimported_files_and_recovers_after_failed_builds() {
        use std::collections::HashSet;

        use notify::{
            Event, EventKind,
            event::{CreateKind, DataChange, ModifyKind, RemoveKind},
        };

        let raw_root =
            std::env::temp_dir().join(format!("nsh-watch-filter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raw_root);
        let raw_app = raw_root.join("app");
        let raw_sub = raw_app.join("nested");
        let raw_shared = raw_root.join("shared");
        std::fs::create_dir_all(&raw_sub).unwrap();
        std::fs::create_dir_all(&raw_shared).unwrap();
        std::fs::create_dir_all(raw_app.join("locales")).unwrap();
        std::fs::create_dir_all(raw_app.join("tests/fixture")).unwrap();
        std::fs::write(raw_app.join("App.tsx"), "export {};\n").unwrap();
        std::fs::write(raw_sub.join("dep.ts"), "export const dep = 1;\n").unwrap();
        std::fs::write(raw_shared.join("used.ts"), "export const used = 1;\n").unwrap();
        std::fs::write(raw_shared.join("unused.ts"), "export const unused = 1;\n").unwrap();
        std::fs::write(raw_app.join("logo.png"), b"png").unwrap();

        let app_dir = dunce::canonicalize(&raw_app).unwrap();
        let src_dir = app_dir.clone();
        let watch_files: HashSet<std::path::PathBuf> = [
            dunce::canonicalize(raw_app.join("App.tsx")).unwrap(),
            dunce::canonicalize(raw_sub.join("dep.ts")).unwrap(),
            dunce::canonicalize(raw_shared.join("used.ts")).unwrap(),
            dunce::canonicalize(raw_app.join("logo.png")).unwrap(),
        ]
        .into_iter()
        .collect();

        let modified = |path: std::path::PathBuf| {
            Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content))).add_path(path)
        };
        let created = |path: std::path::PathBuf| {
            Event::new(EventKind::Create(CreateKind::File)).add_path(path)
        };
        let removed = |path: std::path::PathBuf| {
            Event::new(EventKind::Remove(RemoveKind::File)).add_path(path)
        };
        let no_ignored: Vec<std::path::PathBuf> = Vec::new();

        // Unimported scripts, fixtures, and sibling files do not trigger.
        for path in [
            raw_app.join("tests/unused.ts"),
            raw_app.join("scripts/build.ts"),
            raw_app.join("generated/probe.js"),
            raw_app.join("target/info.json"),
            raw_app.join("tests/fixture/nsh.json"),
            raw_shared.join("unused.ts"),
            raw_app.clone(),
        ] {
            assert!(
                !super::should_rebuild(
                    &modified(path.clone()),
                    &src_dir,
                    &app_dir,
                    &no_ignored,
                    &watch_files,
                    false
                ),
                "unexpected rebuild for {}",
                path.display()
            );
        }

        // Imported sources, assets, configs, and new locale files trigger.
        for event in [
            modified(raw_app.join("App.tsx")),
            modified(raw_shared.join("used.ts")),
            modified(raw_app.join("logo.png")),
            created(raw_app.join("nsh.json")),
            created(raw_app.join("locales/fr.yml")),
        ] {
            assert!(
                super::should_rebuild(&event, &src_dir, &app_dir, &no_ignored, &watch_files, false),
                "expected rebuild for {event:?}"
            );
        }
        assert!(!super::should_rebuild(
            &created(raw_app.join("locales/README.md")),
            &src_dir,
            &app_dir,
            &no_ignored,
            &watch_files,
            false,
        ));

        // Deleting an imported file (or its parent directory) still matches
        // its canonical entry in `watch_files` even via non-canonical paths.
        std::fs::remove_dir_all(&raw_sub).unwrap();
        assert!(super::should_rebuild(
            &removed(raw_sub.join("dep.ts")),
            &src_dir,
            &app_dir,
            &no_ignored,
            &watch_files,
            false,
        ));
        assert!(!super::should_rebuild(
            &removed(raw_app.join("tests/unused.ts")),
            &src_dir,
            &app_dir,
            &no_ignored,
            &watch_files,
            false,
        ));

        // After a build failure, newly created source files trigger recovery
        // while ignored paths and non-source files stay skipped.
        assert!(super::should_rebuild(
            &created(raw_app.join("missing-import.ts")),
            &src_dir,
            &app_dir,
            &no_ignored,
            &watch_files,
            true,
        ));
        assert!(!super::should_rebuild(
            &created(raw_app.join("README.md")),
            &src_dir,
            &app_dir,
            &no_ignored,
            &watch_files,
            true,
        ));
        assert!(!super::should_rebuild(
            &created(raw_app.join(".nsh/types/nsh/index.d.ts")),
            &src_dir,
            &app_dir,
            &no_ignored,
            &watch_files,
            true,
        ));

        let _ = std::fs::remove_dir_all(&raw_root);
    }

    #[test]
    fn watcher_recovers_on_watched_files_and_assets_after_failed_builds() {
        use std::collections::HashSet;

        use notify::{
            Event, EventKind,
            event::{CreateKind, DataChange, ModifyKind},
        };

        let raw_root = TempDir(
            std::env::temp_dir().join(format!("nsh-watch-asset-recovery-{}", std::process::id())),
        );
        let raw_app = raw_root.0.join("app");
        std::fs::create_dir_all(raw_app.join("assets")).unwrap();
        std::fs::write(raw_app.join("App.tsx"), "export {};\n").unwrap();
        std::fs::write(raw_app.join("assets/data.bin"), b"raw").unwrap();

        let app_dir = dunce::canonicalize(&raw_app).unwrap();
        let src_dir = app_dir.clone();
        let watch_files: HashSet<std::path::PathBuf> = [
            dunce::canonicalize(raw_app.join("App.tsx")).unwrap(),
            dunce::canonicalize(raw_app.join("assets/data.bin")).unwrap(),
        ]
        .into_iter()
        .collect();
        let no_ignored: Vec<std::path::PathBuf> = Vec::new();

        let modified = |path: std::path::PathBuf| {
            Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content))).add_path(path)
        };
        let created = |path: std::path::PathBuf| {
            Event::new(EventKind::Create(CreateKind::File)).add_path(path)
        };

        // After a failed build, modifying a previously watched non-source file
        // (such as a `?url` binary import) still triggers recovery.
        assert!(super::should_rebuild(
            &modified(raw_app.join("assets/data.bin")),
            &src_dir,
            &app_dir,
            &no_ignored,
            &watch_files,
            true,
        ));

        // After a failed build, creating missing asset files (images, audio,
        // video, fonts, case-insensitively) triggers recovery too.
        for asset in [
            "assets/missing.svg",
            "assets/hero.PNG",
            "assets/tap.wav",
            "assets/clip.mp4",
            "assets/inter.woff2",
        ] {
            assert!(
                super::should_rebuild(
                    &created(raw_app.join(asset)),
                    &src_dir,
                    &app_dir,
                    &no_ignored,
                    &watch_files,
                    true,
                ),
                "expected rebuild after failure for {asset}"
            );
            // While the build is healthy, unimported assets stay filtered out.
            assert!(
                !super::should_rebuild(
                    &created(raw_app.join(asset)),
                    &src_dir,
                    &app_dir,
                    &no_ignored,
                    &watch_files,
                    false,
                ),
                "unexpected rebuild while healthy for {asset}"
            );
        }

        // Unrelated docs and excluded directories remain skipped after failure.
        for skipped in [
            "README.md",
            ".nsh/assets/icon.svg",
            "node_modules/pkg/a.png",
        ] {
            assert!(
                !super::should_rebuild(
                    &created(raw_app.join(skipped)),
                    &src_dir,
                    &app_dir,
                    &no_ignored,
                    &watch_files,
                    true,
                ),
                "unexpected rebuild after failure for {skipped}"
            );
        }
    }

    #[test]
    fn dev_session_filters_by_watch_files_and_recovers_across_rebuilds() {
        use notify::{
            Event, EventKind,
            event::{CreateKind, DataChange, ModifyKind, RemoveKind},
        };

        for release in [false, true] {
            let dir = std::env::temp_dir().join(format!(
                "nsh-dev-watch-lifecycle-{release}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("tests")).unwrap();
            std::fs::create_dir_all(dir.join("locales")).unwrap();
            std::fs::write(
                dir.join("nsh.json"),
                r#"{
                    "name": "Watch lifecycle",
                    "theme": "theme.json",
                    "resolve": { "alias": { "./label": "./active-label.ts" } }
                }"#,
            )
            .unwrap();
            std::fs::write(
                dir.join("theme.json"),
                r#"{"cssVars":{"theme":{},"light":{},"dark":{}}}"#,
            )
            .unwrap();
            std::fs::write(dir.join("locales/en.json"), r#"{"hello":"Hello"}"#).unwrap();
            std::fs::write(dir.join("label.ts"), "export const label = 'shadowed';\n").unwrap();
            std::fs::write(
                dir.join("active-label.ts"),
                "export const label = 'active';\n",
            )
            .unwrap();
            std::fs::write(dir.join("tests/unused.ts"), "export const unused = true;\n").unwrap();
            let entry = dir.join("App.tsx");
            let initial_app = "import { mount, Text } from 'nsh';\n\
                import { label } from './label';\n\
                mount(() => <Text>{label}</Text>);\n";
            std::fs::write(&entry, initial_app).unwrap();

            let session =
                super::DevSession::start(&entry, super::Listen::new(0, false), release, None, None)
                    .unwrap();
            assert!(!session.build_failed.get());

            let modified = |path: std::path::PathBuf| {
                Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content))).add_path(path)
            };
            let removed = |path: std::path::PathBuf| {
                Event::new(EventKind::Remove(RemoveKind::File)).add_path(path)
            };
            let created = |path: std::path::PathBuf| {
                Event::new(EventKind::Create(CreateKind::File)).add_path(path)
            };

            assert!(!session.should_rebuild(&modified(dir.join("tests/unused.ts"))));
            assert!(!session.should_rebuild(&modified(dir.join("label.ts"))));
            assert!(session.should_rebuild(&modified(dir.join("active-label.ts"))));
            assert!(session.should_rebuild(&modified(dir.join("nsh.json"))));
            assert!(session.should_rebuild(&modified(dir.join("theme.json"))));
            assert!(session.should_rebuild(&modified(dir.join("locales/en.json"))));
            assert!(session.should_rebuild(&created(dir.join("locales/ja.yml"))));

            std::fs::remove_file(dir.join("active-label.ts")).unwrap();
            assert!(session.should_rebuild(&removed(dir.join("active-label.ts"))));

            // Point App.tsx at a missing module so the rebuild fails, then verify
            // creating the missing file triggers recovery and restores strict filtering.
            std::fs::write(&entry, initial_app.replace("./label", "./new-label")).unwrap();
            session.rebuild();
            assert!(session.build_failed.get());

            std::fs::write(
                dir.join("new-label.ts"),
                "export const label = 'recovered';\n",
            )
            .unwrap();
            assert!(session.should_rebuild(&created(dir.join("new-label.ts"))));

            session.rebuild();
            assert!(!session.build_failed.get());
            assert!(session.should_rebuild(&modified(dir.join("new-label.ts"))));
            assert!(!session.should_rebuild(&modified(dir.join("tests/unused.ts"))));
            assert!(!session.should_rebuild(&modified(dir.join("active-label.ts"))));

            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_rust_change_waits_for_a_reload_when_a_host_asks() {
        use super::{Devices, RustChange, rust_change};
        // No host asks: the session starts again at once, building nothing.
        assert_eq!(
            rust_change(0, || panic!("no prebuild"), || panic!(), |_| panic!()),
            RustChange::Restart
        );
        // A host asks: the build runs while the app does, and the session
        // goes on until the host reloads.
        let mut offered = false;
        assert_eq!(
            rust_change(1, || Ok(()), || offered = true, |_| panic!()),
            RustChange::Wait
        );
        assert!(offered);
        // A build that fails is reported, and the session goes on too.
        let mut reported = None;
        assert_eq!(
            rust_change(
                1,
                || Err(anyhow::anyhow!("error[E0308]")),
                || panic!(),
                |e| reported = Some(e.to_string())
            ),
            RustChange::Wait
        );
        assert_eq!(reported.as_deref(), Some("error[E0308]"));
        // The host's reload is what ends it.
        let devices = Devices::default();
        assert!(!devices.reload.load(std::sync::atomic::Ordering::Relaxed));
        devices.on_event(nsh_dev::ClientEvent::Reload {
            device: "macOS".into(),
        });
        assert!(devices.reload.load(std::sync::atomic::Ordering::Relaxed));
    }
}
