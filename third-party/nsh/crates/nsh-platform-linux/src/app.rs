//! `AppView` (one surface as a GTK widget, for embedding) and the
//! standalone app ([`run_app`]: one `AppView` filling a window).

use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, RwLock},
};

use gtk4::{self as gtk, glib, prelude::*};
use nsh_core::{
    geometry::px,
    platform::{Appearance, Locale},
};
use nsh_engine::{App, Bundle, ColorScheme, EngineConfig, Environment, Idiom, Limits, Os, Root};

use crate::{
    image::{AssetBase, AssetReader},
    surface::Surface,
};

static UI_SETS: RwLock<Option<Vec<nsh_core::element::Registry>>> = RwLock::new(None);

/// Sets the UI sets every engine serves (default: `nsh/base`'s core part, enough for a Rust app; hosts that run JS pass all of `nsh/base`, `nsh_base::registry()`); an app
/// with Rust components of its own calls this before [`run_app`].
pub fn set_ui_sets(sets: Vec<nsh_core::element::Registry>) {
    *UI_SETS.write().unwrap_or_else(|e| e.into_inner()) = Some(sets);
}

/// The app's Rust root ([`set_root`]).
#[cfg(feature = "dev")]
static ROOT: RwLock<Option<fn() -> Root>> = RwLock::new(None);

/// Sets the root of an app of Rust only (`nsh.json` `"root"`), which this
/// development host runs when its dev server publishes the app as the
/// host's root (`nsh test --target linux` of such an app) instead of a
/// bundle.
#[cfg(feature = "dev")]
pub fn set_root(root: fn() -> Root) {
    *ROOT.write().unwrap_or_else(|e| e.into_inner()) = Some(root);
}

/// The app's Rust root, if the host has one ([`set_root`]).
#[cfg(feature = "dev")]
pub(crate) fn root() -> Option<Root> {
    let root = *ROOT.read().unwrap_or_else(|e| e.into_inner());
    root.map(|root| root())
}

/// The app's native components ([`set_components`]). Process-wide, as the
/// UI sets of [`set_ui_sets`] are: only the hosts and runners nsh generates
/// for an app's crate set it, so in an embedding app it stays `None` and
/// each registry holds only what was registered on its own view.
static COMPONENTS: RwLock<Option<fn(&crate::native::Components)>> = RwLock::new(None);

/// Sets what registers the app's own native components (`nsh.json`
/// `"rust"`, `#[native_components(linux)]`): every [`AppView`] calls it on
/// its [`AppOptions::components`] when it is made, so the app's elements
/// find them as an embedding app's. It runs before the code holding the
/// view can register: a name registered on the view afterwards
/// ([`AppView::register_component`]) replaces the crate's. The development
/// host and release runner nsh generates for such an app call this before
/// [`run_app`].
pub fn set_components(register: fn(&crate::native::Components)) {
    *COMPONENTS.write().unwrap_or_else(|e| e.into_inner()) = Some(register);
}

/// Registers the app's native components ([`set_components`]) on
/// `components`.
fn register_app_components(components: &crate::native::Components) {
    let register = *COMPONENTS.read().unwrap_or_else(|e| e.into_inner());
    if let Some(register) = register {
        register(components);
    }
}

/// The UI sets engines serve: [`set_ui_sets`]'s, else `nsh/base`'s core
/// part only. A Rust app makes `nsh/base`'s components by type, so
/// registering every part would link every component into its binary;
/// hosts that run JS register the sets their code imports.
pub(crate) fn ui_sets() -> Vec<nsh_core::element::Registry> {
    UI_SETS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| {
            vec![nsh_base::registry_of([
                nsh_base::parts::core as nsh_base::parts::Part
            ])]
        })
}

/// What this host offers the signed packages it runs: the host profile
/// ([`nsh_engine::host_profile()`]) of the UI sets its engines serve
/// ([`set_ui_sets`]). A launcher choosing a package
/// (`nsh_engine::updates::launch`) or verifying one
/// (`nsh_engine::load_package`) passes it, so a package needing a Rust
/// nshm or a runtime part this build lacks is refused before it runs.
#[cfg(feature = "js")]
pub fn host_profile() -> nsh_engine::package::HostProfile {
    nsh_engine::host_profile(&ui_sets())
}

/// What [`run_app`] runs.
#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "one source per view; keep the public constructor API without allocation"
)]
pub enum AppSource {
    /// A Rust app: its root component.
    Rust(Root),
    /// A JS bundle shipped with (or passed to) the app.
    Bundle(Bundle),
    /// A dev server (`ws://host:port/ws`); bundles are pushed on every
    /// rebuild.
    #[cfg(feature = "dev")]
    DevServer(String),
}

impl AppSource {
    /// Whether this source connects to a `nsh run` dev server rather than a
    /// standalone bundle or Rust root.
    fn is_dev_server(&self) -> bool {
        #[cfg(feature = "dev")]
        {
            matches!(self, Self::DevServer(_))
        }
        #[cfg(not(feature = "dev"))]
        {
            false
        }
    }
}

/// Options of an [`AppView`] and [`run_app`].
#[derive(Debug, Clone)]
pub struct AppOptions {
    /// Log per-commit timings.
    pub trace: bool,
    /// Logs the performance monitor's readings once a second (`nsh::fps`:
    /// frame rate, frame and commit costs, CPU, memory).
    pub fps: bool,
    /// Where bundled assets are (for [`AppSource::Bundle`]); dev servers
    /// serve them themselves.
    pub asset_base: Option<AssetBase>,
    /// The application id (`com.example.app`); web views keep their
    /// website data (cookies, storage) under it, in
    /// `$XDG_DATA_HOME/<app id>/webkit`.
    pub app_id: String,
    /// The window title.
    pub title: String,
    /// The initial window size in points.
    pub size: (i32, i32),
    /// The native components apps can use (`nsh/native`); shared by the
    /// views made with these options. See [`AppView::register_component`].
    pub components: crate::native::Components,
    /// The app's appearance until it sets one (`nsh.json` `"appearance"`,
    /// which the bundle sets again when it starts): known before the
    /// first frame, the window opens in it rather than flashing the
    /// system's.
    pub appearance: Appearance,
    /// The VM limits of the apps it runs: [`Limits::default`] (an app
    /// embedded in a host app) unless set; the development host and the
    /// release runner run apps on their own, with none
    /// ([`Limits::standalone`]). See [`AppView::set_limits`].
    pub limits: Limits,
    /// The app's own data directory, used as it is
    /// ([`nsh_engine::EngineConfig::data_dir`]): the release runner's
    /// `nsh.json` `"dataDir"`, the development host's `--data-dir`. `None`:
    /// the one under its id in the system's directory for apps' data.
    pub data_dir: Option<PathBuf>,
    /// Where the apps it runs keep their caches (the images they
    /// downloaded) and how much each keeps: by default the system's cache
    /// directory, each app's in `<dir>/<app id>`. See [`AppView::set_cache`].
    pub cache: nsh_engine::CacheOptions,
    /// The apps' storage (`nsh/storage`), overriding the `storage.json` in
    /// their data directory.
    pub storage: Option<Arc<dyn nsh_engine::StorageBackend>>,
    /// The app this view runs owns the process's notifications (`nsh`'s
    /// `Notifications`). On Linux the desktop portal knows the app by
    /// [`app_id`](Self::app_id) either way, so notifications show without it
    /// too; [`run_app`] sets it, as on macOS and Windows.
    pub notifications: bool,
    /// The app [`run_app`] runs reads and changes its login item
    /// (`Application.loginItem()`: an XDG autostart entry,
    /// `~/.config/autostart/<app id>.desktop`, starting this executable).
    /// False by default, and read by [`run_app`]'s view only: a view
    /// embedded in another app has no login item. The release runner sets
    /// it, except under `nsh run`.
    pub login_item: bool,
    /// The embedding app's channel with the apps the view runs
    /// (`nsh/host`): their launch parameters, events to them and handlers of
    /// their calls and posts ([`AppView::host`]). One for every app the view
    /// loads; a new one by default.
    pub host: nsh_engine::HostChannel,
    /// The URL schemes that open the app (nsh.json `schemes`), for
    /// [`run_app`]: it registers them with the desktop, runs one instance
    /// and hands each URL to the app (`UrlScheme.on("open", ...)`). An app
    /// embedding a view hands URLs in with [`AppView::open_url`].
    pub schemes: Vec<String>,
    /// The app runs once (nsh.json `singleInstance`), for [`run_app`]: a
    /// second launch hands its arguments and working directory to the
    /// first (GApplication's `command-line`, over D-Bus, keyed on
    /// [`app_id`](Self::app_id)) and exits before it opens a window; the
    /// first reports `reopen` and hands the launch to the app
    /// (`Application.on("secondInstance", ...)`); the host itself stays
    /// hidden.
    pub single_instance: bool,
    /// The file types the app opens (nsh.json `fileTypes`), for
    /// [`run_app`]: its desktop entry lists their MIME types, it runs once,
    /// and hands each file to the app (`Application.on("openFiles", ...)`),
    /// reported as a `file://` URL as for [`schemes`](Self::schemes).
    pub file_types: Vec<nsh_core::file_type::FileType>,
    /// [`run_app`] runs the app in the background where a user may type
    /// on the display (the development host's `--background`, which `nsh
    /// test --target linux` passes): its windows show without taking the
    /// focus from the app the user works in, the window it activates only
    /// acts as the active one, and the test agent's keys go to the widgets
    /// rather than through the X server. On an X server with no keyboard
    /// but its own virtual ones (Xvfb) it runs as in the foreground.
    pub background: bool,
}

impl Default for AppOptions {
    fn default() -> Self {
        AppOptions {
            trace: false,
            fps: false,
            asset_base: None,
            app_id: "com.longbridge.nsh.host".to_owned(),
            title: "nsh".to_owned(),
            size: (390, 844),
            components: Default::default(),
            appearance: Appearance::System,
            limits: Limits::default(),
            data_dir: None,
            cache: Default::default(),
            storage: None,
            notifications: false,
            login_item: false,
            host: nsh_engine::HostChannel::default(),
            schemes: Vec::new(),
            single_instance: false,
            file_types: Vec::new(),
            background: false,
        }
    }
}

/// One nsh surface as a GTK widget: an engine running one app.
///
/// ```no_run
/// use std::{cell::RefCell, rc::Rc};
///
/// use gtk::prelude::*;
/// use nsh_platform_linux::{AppOptions, AppView, AssetBase, Bundle, gtk4 as gtk};
///
/// let app = gtk::Application::builder()
///     .application_id("com.example.host")
///     .build();
/// app.connect_activate(|app| {
///     let window = gtk::ApplicationWindow::builder().application(app).build();
///     let view = AppView::new(AppOptions {
///         asset_base: Some(AssetBase::Directory("app/assets".into())),
///         ..AppOptions::default()
///     });
///     let code = std::fs::read_to_string("app/bundle.js").expect("bundle");
///     view.load(Bundle::source(code).into());
///     window.set_child(Some(&view.widget()));
///     // The window keeps the view; closing it stops the app.
///     let keep = RefCell::new(Some(Rc::clone(&view)));
///     window.connect_destroy(move |_| {
///         if let Some(view) = keep.take() {
///             view.stop();
///         }
///     });
///     window.present();
/// });
/// app.run();
/// ```
pub struct AppView {
    surface: Rc<Surface>,
    /// Hosts the surface and, in development, the status line and error
    /// overlay above it.
    #[cfg_attr(not(feature = "dev"), allow(dead_code))]
    overlay: gtk::Overlay,
    /// The widget put in a window: the menu bar's slot above the overlay
    /// ([`crate::chrome`]).
    outer: gtk::Box,
    options: RefCell<AppOptions>,
    #[cfg(feature = "dev")]
    pub(crate) dev: RefCell<Option<crate::dev::DevSession>>,
}

impl AppView {
    /// A view with no app yet.
    pub fn new(options: AppOptions) -> Rc<AppView> {
        Self::new_inner(options, false, false)
    }

    /// Creates an isolated child view for an embedded `<PluginSurface>`: does
    /// not mutate global process notification identity or install independent
    /// system environment watchers that would overwrite parent-synced state.
    pub(crate) fn new_plugin_child(options: AppOptions) -> Rc<AppView> {
        Self::new_inner(options, false, true)
    }

    /// Creates a view; when `defer_install` is true, initializes the
    /// synchronous environment fields now and lets the caller invoke
    /// [`crate::system::finish_watch_environment`] after starting the engine so
    /// GTK style-sheet installation runs in parallel with the engine's first
    /// commit.
    fn new_inner(options: AppOptions, defer_install: bool, plugin_child: bool) -> Rc<AppView> {
        let surface = Surface::new(initial_environment());
        surface.appearance.set(options.appearance);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&crate::surface::widget(&surface)));
        overlay.set_vexpand(true);
        *surface.fps_overlay.borrow_mut() = overlay.downgrade();
        let slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        outer.append(&slot);
        outer.append(&overlay);
        surface.outer.set(Some(outer.upcast_ref::<gtk::Widget>()));
        crate::chrome::attach(&surface, &overlay, &slot);
        register_app_components(&options.components);
        surface.native.set_components(options.components.clone());
        surface.native.set_app_id(&options.app_id);
        if !plugin_child {
            crate::notifications::set_app(&options.app_id, &options.title);
        }
        let view = Rc::new(AppView {
            surface,
            overlay,
            outer,
            options: RefCell::new(options),
            #[cfg(feature = "dev")]
            dev: RefCell::new(None),
        });
        if !plugin_child {
            if defer_install {
                crate::system::init_environment(&view.surface);
            } else {
                crate::system::watch_environment(&view.surface);
            }
        }
        if view.options.borrow().fps || nsh_engine::perf::enabled_by_env() {
            view.surface.enable_fps();
        }
        view
    }

    /// Hands the app a URL the system opened it with (`UrlScheme.on("open",
    /// ...)` hears it; the app's listener may come later). Before an app
    /// loads, the next one loaded starts at it (`UrlScheme.url()`).
    pub fn open_url(&self, url: &str) {
        self.surface.open_url(url);
    }

    /// The widget to put in a window.
    pub fn widget(&self) -> gtk::Widget {
        self.outer.clone().upcast()
    }

    /// The channel with the apps this view runs (`nsh/host`;
    /// [`AppOptions::host`]): set their launch parameters
    /// ([`nsh_engine::HostChannel::set_params`], read when an app starts),
    /// send them events ([`nsh_engine::HostChannel::send`]) and handle their
    /// calls and posts ([`nsh_engine::HostChannel::handle`]; handlers run on
    /// the engine thread). Any thread may use it.
    pub fn host(&self) -> nsh_engine::HostChannel {
        self.options.borrow().host.clone()
    }

    /// The VM limits ([`AppOptions::limits`]) of the apps loaded from now
    /// on: the JS heap, the stack, the time budgets of loading and of every
    /// other call into JS, and the quotas (nodes, ops). The running app
    /// keeps the limits it was loaded with.
    pub fn set_limits(&self, limits: Limits) {
        self.options.borrow_mut().limits = limits;
    }

    /// Where the apps loaded from now on keep their caches (the images they
    /// downloaded) and how much each keeps. The running app keeps the
    /// caches it was loaded with.
    pub fn set_cache(&self, cache: nsh_engine::CacheOptions) {
        self.options.borrow_mut().cache = cache;
    }

    /// Runs `app`, replacing what ran.
    pub fn load(&self, app: App) {
        let access = match &app {
            App::Js(bundle) => bundle.policy.access(),
            // Native code reaches what the platform allows.
            App::Rust(_) => nsh_engine::Policy::default().access(),
        };
        self.surface.native.set_access(Arc::new(access));
        let options = self.options.borrow();
        let mut config = EngineConfig {
            app,
            viewport: nsh_core::Size::new(px(0.0), px(0.0)),
            trace: options.trace,
            content_culling: true,
            // Without `net`, `fetch` rejects and remote images fail.
            #[cfg(feature = "net")]
            network: Some(nsh_engine::net::network()),
            #[cfg(not(feature = "net"))]
            network: None,
            websocket: None,
            refuse_connections: None,
            filesystem: None,
            assets: Some(Arc::new(AssetReader(options.asset_base.clone()))),
            chunk_loader: None,
            environment: self.surface.environment.get(),
            // NSH draws no header: a page's `header` sits at its top.
            header_heights: nsh_core::NO_NATIVE_HEADER,
            limits: options.limits,
            ui_sets: ui_sets(),
            runtime: None,
            support_dir: nsh_engine::support_dir(),
            data_dir: options.data_dir.clone(),
            cache: options.cache.clone(),
            storage: options.storage.clone(),
            clock: Default::default(),
            context: nsh_engine::desktop_context(self.surface.standalone.get()),
            pinned: Default::default(),
            clipboard: None,
            host: options.host.clone(),
            picker: None,
            audio: None,
            // Windows of the app's own are this backend's (`crate::window`).
            windows: None,
            login_item: self.login_item(&options),
        };
        crate::image::set_asset_base(&self.surface, options.asset_base.clone());
        if !self.surface.standalone.get() {
            config.context = config.context.with(nsh_engine::EmbeddedHost);
        }
        self.surface
            .native
            .set_asset_base(options.asset_base.clone());
        self.surface.start(config);
    }

    /// Loads the host's engine configuration unchanged except for the native
    /// viewport and environment. Its asset reader also serves image views.
    pub fn load_with_config(&self, config: EngineConfig) {
        let _ = self.try_load_with_config(config);
    }

    pub(crate) fn try_load_with_config(&self, mut config: EngineConfig) -> Result<(), String> {
        if !self.surface.standalone.get() {
            config.context = config.context.with(nsh_engine::EmbeddedHost);
        }
        let access = match &config.app {
            App::Js(bundle) => bundle.policy.access(),
            App::Rust(_) => nsh_engine::Policy::default().access(),
        };
        self.surface.native.set_access(Arc::new(access));
        self.options.borrow_mut().host = config.host.clone();
        self.surface.asset_base.borrow_mut().take();
        self.surface.native.set_asset_base(None);
        *self.surface.image_assets.borrow_mut() = config.assets.clone().map(|assets| {
            Arc::new(move |uri: &str| assets.read(uri)) as nsh_core::image::loader::ReadAsset
        });
        let started = self.surface.try_start(config);
        self.resume_input();
        started
    }

    /// Refuses physical input and drains already admitted native edits before
    /// acknowledging the host's reload transaction.
    pub fn pause_input(&self, done: impl FnOnce(Result<(), String>) + Send + 'static) {
        if self.surface.input_paused.replace(true) {
            done(Err("input is already paused".into()));
            return;
        }
        crate::input::reset(&self.surface);
        crate::text_input::flush_changes(&self.surface);
        self.surface.input_barrier(done);
    }

    /// Restores input after a cancelled or completed reload.
    pub fn resume_input(&self) {
        self.surface.input_paused.set(false);
        self.outer.set_sensitive(true);
        if let Some(focus) = self
            .surface
            .paused_focus
            .borrow_mut()
            .take()
            .and_then(|f| f.upgrade())
        {
            match focus.downcast_ref::<gtk::Text>() {
                Some(text) => {
                    let _ = text.grab_focus_without_selecting();
                }
                None => {
                    let _ = focus.grab_focus();
                }
            }
        }
    }

    /// The login item of the app this view runs: the standalone app's alone
    /// ([`run_app`]'s view, not one embedded in another app, also while the
    /// standalone app runs on this thread), when its runner says.
    fn login_item(
        &self,
        options: &AppOptions,
    ) -> Option<Arc<dyn nsh_core::desktop::LoginItemBackend>> {
        (options.login_item && self.surface.standalone.get()).then(|| {
            Arc::new(crate::login_item::LoginItem::new(
                &options.app_id,
                &options.title,
            )) as Arc<dyn nsh_core::desktop::LoginItemBackend>
        })
    }

    /// Where `asset:/` URIs resolve from now on.
    pub fn set_asset_base(&self, base: Option<AssetBase>) {
        self.options.borrow_mut().asset_base = base;
    }

    /// Registers native component `name` (`nativeComponent(name, ...)` in
    /// JS): `factory` makes one for every element. Applies to elements
    /// created from now on.
    pub fn register_component(&self, name: &str, factory: crate::native::ComponentFactory) {
        self.surface.native.components().register(name, factory);
    }

    /// The embedding app's appearance, which stands in for the system's:
    /// [`Appearance::Light`] or [`Appearance::Dark`] (the host's own light
    /// or dark mode), or [`Appearance::System`] to follow the system's
    /// again, at once and for every app loaded later. An appearance the app
    /// sets itself (`nsh.json` `"appearance"`, `setColorScheme`) still wins,
    /// as it does over the system's.
    pub fn set_appearance(&self, appearance: Appearance) {
        self.surface.host_dark.set(match appearance {
            Appearance::Light => Some(false),
            Appearance::Dark => Some(true),
            Appearance::System => None,
        });
        crate::system::host_environment_changed(&self.surface);
    }

    /// Development: loads the app from a `nsh dev` server (`ws://host:port/ws`)
    /// and loads it again on every rebuild (in place when it can: hot
    /// updates), with the dev server's assets, and build and runtime errors
    /// shown over the app (Ctrl+R loads the latest build again). Its
    /// logs reach the developer's terminal once the embedding app installed
    /// [`crate::dev::init_logging`]. Connecting again replaces the session;
    /// dropping the view ends it.
    #[cfg(feature = "dev")]
    pub fn connect_dev_server(self: &Rc<Self>, url: impl Into<String>) {
        crate::dev::start(self, url.into());
    }

    /// The embedding app's locale, which stands in for the user's: what
    /// `Intl` formats for by default and what `locale()` (`nsh/device`) and
    /// Rust components' `locale()` read, at once and for every app loaded
    /// later. `None` follows the system's again.
    pub fn set_locale(&self, locale: Option<Locale>) {
        let mut host = self.surface.host_environment.get();
        host.locale = locale;
        self.surface.host_environment.set(host);
        crate::system::host_environment_changed(&self.surface);
    }

    /// The embedding app's text size relative to the default (1.0), which
    /// stands in for the user's: every text that allows font scaling (texts,
    /// inputs, the components' labels and alerts) is laid out again
    /// at it, and `fontScale()` reads it, at once and for every app loaded
    /// later. Lengths stay as they are (spacing, sizes, radii, `rem`):
    /// boxes sized by their text grow with it. `None` follows the system's
    /// again.
    pub fn set_font_scale(&self, scale: Option<f32>) {
        let mut host = self.surface.host_environment.get();
        host.font_scale = scale;
        self.surface.host_environment.set(host);
        crate::system::host_environment_changed(&self.surface);
    }

    /// The embedding app's text weight offset (-200..=200; 0 is the default):
    /// every text and input is laid out again with each span's weight shifted
    /// and clamped to 100..=900, at once and for every app loaded later.
    /// `None` resets to the default (0).
    pub fn set_font_weight_offset(&self, offset: Option<i16>) {
        let mut host = self.surface.host_environment.get();
        host.font_weight_offset = offset;
        self.surface.host_environment.set(host);
        crate::system::host_environment_changed(&self.surface);
    }

    /// Draws the app `scale` times as large as the platform's points (1.0,
    /// the default: as large), as an app's interface zoom does: text,
    /// spacing, sizes, radii, borders, shadows, images and icons grow
    /// together, on whole device pixels. The app keeps laying out in its
    /// own points, in a window `scale` times smaller: `windowSize()` and
    /// breakpoints follow, as a browser's do under its zoom, and with
    /// [`AppView::set_font_scale`] text grows by both. Held to 0.5–3; a
    /// value that is not finite and positive is 1.0. Views keep their
    /// state, focus and scroll positions; it applies at once and to every
    /// app loaded later. System UI (menus, alerts, pickers) keeps the
    /// system's size.
    pub fn set_ui_scale(&self, scale: f32) {
        let mut host = self.surface.host_environment.get();
        host.ui_scale = Some(scale);
        self.surface.host_environment.set(host);
        crate::system::host_environment_changed(&self.surface);
    }

    /// The embedding app's theme overrides: a theme file of shadcn/ui's
    /// (`{ "cssVars": { "theme": { … }, "light": { … }, "dark": { … } } }`,
    /// values as CSS writes them, as `nsh.json`'s `"theme"`), whose tokens
    /// win over the app's of the same names, light and dark, while the
    /// app's others stay (a brand's `primary` and `radius`). Classes naming
    /// them (`bg-primary`) are resolved again at once, and every app loaded
    /// later starts with them. `None` gives the app its own theme back.
    /// Fails, changing nothing, on a file that does not parse.
    pub fn set_theme_overrides(&self, json: Option<&str>) -> Result<(), nsh_base::ThemeError> {
        let tokens = json.map(nsh_base::theme_overrides).transpose()?;
        *self.surface.host_tokens.borrow_mut() = tokens.clone();
        crate::native::sync_plugin_tokens(&self.surface, tokens.clone());
        self.surface.control(|c| c.set_tokens(tokens));
        Ok(())
    }

    /// Answers the native main window's close request with the app's NSH
    /// close policy. An embedding host connects its window's `close-request`
    /// signal to this method while this view is mounted in it.
    pub fn main_close_request(&self) -> glib::Propagation {
        crate::window::main_close_request(&self.surface)
    }

    /// Stops the app.
    pub fn stop(&self) {
        self.surface.stop();
    }

    pub(crate) fn surface(&self) -> &Rc<Surface> {
        &self.surface
    }

    /// The overlay the surface is the child of (development overlays go
    /// above it).
    #[cfg(feature = "dev")]
    pub(crate) fn overlay(&self) -> &gtk::Overlay {
        &self.overlay
    }
}

fn initial_environment() -> Environment {
    Environment {
        window: nsh_core::Size::new(nsh_core::geometry::px(0.0), nsh_core::geometry::px(0.0)),
        color_scheme: ColorScheme::Light,
        os: Os::Linux,
        idiom: Idiom::Desktop,
        canvas_render: true,
        file_requests: true,
        notifications: true,
        audio: true,
        // WebKitGTK, in builds with it.
        web_views: cfg!(feature = "webview"),
        webview_requests: cfg!(feature = "webview"),
        web_evaluate: cfg!(feature = "webview"),
        // wgpu, in builds with it, until it finds no GPU.
        shaders: nsh_engine::shader::LINKED,
        ..Environment::default()
    }
}

/// The window [`run_app`] shows and its view, once shown.
type Shown = (gtk::ApplicationWindow, Rc<AppView>);

thread_local! {
    /// The standalone app's application ([`run_app`]): what [`quit`] ends.
    static STANDALONE: RefCell<Option<glib::WeakRef<gtk::Application>>> =
        const { RefCell::new(None) };
    /// The app asked to start again when its run ends.
    static RESTART: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Quits the standalone app as [`quit`] does, and starts it again once
/// this process has exited ([`nsh_core::restart`]). A view embedded in
/// another app leaves the app's lifecycle to that app: nothing happens
/// there.
pub(crate) fn restart() {
    if quit() {
        RESTART.set(true);
    }
}

/// The standalone app's application ([`run_app`]), if one runs.
pub(crate) fn standalone() -> Option<gtk::Application> {
    STANDALONE.with(|s| s.borrow().as_ref().and_then(|app| app.upgrade()))
}

/// Quits the standalone app ([`run_app`]), as its `quit` role and Ctrl+Q:
/// its windows close as the user closing them would, then its run ends,
/// also while something else holds the application (a tray icon). A view
/// embedded in another app leaves the app's lifecycle to that app: false
/// there, with nothing done.
pub(crate) fn quit() -> bool {
    let Some(app) = standalone() else {
        return false;
    };
    // Not while a surface applies its batch: closing its window stops it.
    glib::idle_add_local_once(move || quit_application(&app));
    true
}

/// The user asked to quit the standalone app (Ctrl+Q, its Quit item): it
/// quits as [`quit`] does, unless the app listens to quit requests and
/// decides ([`crate::chrome::ask_quit`]). False for a view embedded in
/// another app, with nothing done.
pub(crate) fn request_quit(surface: &Surface) -> bool {
    let standalone = STANDALONE.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|app| app.upgrade().is_some())
    });
    if !standalone {
        return false;
    }
    crate::chrome::ask_quit(surface) || quit()
}

/// Closes `app`'s windows (closing the main one stops its engine), then
/// ends its run.
fn quit_application(app: &gtk::Application) {
    // Closed without asking the app (`closeOnPress`).
    crate::window::set_quitting();
    for window in app.windows() {
        window.close();
    }
    app.quit();
}

/// Runs `source` in a window until it is closed.
pub fn run_app(source: AppSource, mut options: AppOptions) -> glib::ExitCode {
    let dev_host = source.is_dev_server();
    options.notifications = true;
    prefer_gl_on_nvidia();
    fill_data_dirs();
    skip_idle_portal();
    // X11's WM_CLASS comes from the program name: the app's id, as the
    // `StartupWMClass` of the `.desktop` file `nsh package` writes (Wayland's
    // app id is the application id).
    glib::set_prgname(Some(&options.app_id));
    // An app that opens URLs runs once: a second launch hands its URL to
    // the first (GApplication's `open`) and ends.
    let links = !options.schemes.is_empty() || !options.file_types.is_empty();
    // A single-instance app runs once too: a second launch hands its whole
    // command line to the first (`command-line`) and ends.
    let single = options.single_instance;
    let app = gtk::Application::builder()
        .application_id(&options.app_id)
        .flags(if single {
            gtk::gio::ApplicationFlags::HANDLES_COMMAND_LINE
        } else if links {
            gtk::gio::ApplicationFlags::HANDLES_OPEN
        } else {
            gtk::gio::ApplicationFlags::NON_UNIQUE
        })
        // Told by the session manager before the session ends (`query-end`).
        .register_session(true)
        .build();
    STANDALONE.with(|s| *s.borrow_mut() = Some(app.downgrade()));
    // Signing out or shutting down closes no window: the app leaves when
    // the session manager asks, and stops when it ends the run; systemd
    // sends SIGTERM to what remains of the session, which quits the app
    // (`crate::session`).
    // An app that asked to hear the session's end holds it and decides
    // (`crate::quit_request`); the others leave.
    app.connect_query_end(|_| {
        let mut held = false;
        for surface in crate::system::surfaces() {
            held |= crate::quit_request::ask(&surface, true);
        }
        if !held {
            crate::session::leave();
        }
    });
    app.connect_startup(|app| {
        let app = app.downgrade();
        crate::session::on_terminate(move || {
            crate::session::leave();
            if let Some(app) = app.upgrade() {
                quit_application(&app);
            }
        });
    });
    app.connect_shutdown(|_| {
        release_prepared_renderer();
        crate::session::end();
    });
    crate::links::remove_leftover(&options.app_id);
    if links {
        let mut mime_types: Vec<String> = Vec::new();
        for mime in options.file_types.iter().flat_map(|t| &t.mime_types) {
            if !mime_types.contains(mime) {
                mime_types.push(mime.clone());
            }
        }
        crate::links::register(
            &options.app_id,
            &options.title,
            &options.schemes,
            &mime_types,
        );
    }
    let args: Vec<String> = if single {
        // As `links::launch_args`: `args` panics on an argument that is not UTF-8.
        std::env::args_os()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    } else if links {
        crate::links::launch_args(&options.schemes, &options.file_types)
    } else {
        Vec::new()
    };
    let shown: Rc<RefCell<Option<Shown>>> = Rc::default();
    let shown_open = shown.clone();
    // The URLs the app was launched with: the view gets them before its app
    // loads, so they are its address when its code first runs.
    let launch_links: Rc<RefCell<Vec<String>>> = Rc::default();
    let launch_open = launch_links.clone();
    app.connect_open(move |app, files, _| {
        if shown_open.borrow().is_none() {
            launch_open
                .borrow_mut()
                .extend(files.iter().map(|file| file.uri().to_string()));
            app.activate();
            return;
        }
        if let Some((_, view)) = &*shown_open.borrow() {
            crate::window::drop_activation_token();
            for file in files {
                view.open_url(&file.uri());
            }
            // The host stays hidden: the app's `reopen` listeners choose.
            crate::window::reopen(&view.surface);
        }
    });
    let shown_line = shown.clone();
    let launch_line = launch_links.clone();
    let schemes = options.schemes.clone();
    let file_types = options.file_types.clone();
    app.connect_command_line(move |app, line| {
        let mut args: Vec<String> = line
            .arguments()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        // The program's path.
        if !args.is_empty() {
            args.remove(0);
        }
        let cwd = line.cwd();
        let urls: Vec<String> = args
            .iter()
            .filter_map(|arg| {
                if crate::links::is_link(arg, &schemes) {
                    return Some(arg.clone());
                }
                crate::links::file_url(arg, cwd.as_deref(), &file_types)
            })
            .collect();
        // This process's own launch: it opens the window.
        if shown_line.borrow().is_none() {
            launch_line.borrow_mut().extend(urls);
            app.activate();
            return gtk::glib::ExitCode::SUCCESS;
        }
        if let Some((_, view)) = &*shown_line.borrow() {
            crate::window::drop_activation_token();
            let cwd = cwd
                .map(|cwd| cwd.to_string_lossy().into_owned())
                .unwrap_or_default();
            view.surface.event(
                nsh_core::ROOT_ID,
                nsh_core::EventKind::SecondInstance,
                nsh_core::single_instance::SecondInstance::new(args, cwd).to_payload(),
            );
            for url in urls {
                view.open_url(&url);
            }
            crate::window::reopen(&view.surface);
        }
        gtk::glib::ExitCode::SUCCESS
    });
    let source = RefCell::new(Some(source));
    app.connect_activate(move |app| {
        let Some(source) = source.borrow_mut().take() else {
            if let Some((_, view)) = &*shown.borrow() {
                crate::window::drop_activation_token();
                crate::window::reopen(&view.surface);
            }
            return;
        };
        if options.background
            && let Some(display) = gtk::gdk::Display::default()
        {
            crate::window::run_in_background(&display);
        }
        // nsh.json `window`: known before the window is made, so its first
        // frame has it.
        // A JS bundle's or a Rust app's root's.
        let app_of: Result<App, String> = match source {
            AppSource::Rust(root) => Ok(App::Rust(root)),
            AppSource::Bundle(bundle) => Ok(App::Js(bundle)),
            #[cfg(feature = "dev")]
            AppSource::DevServer(url) => Err(url),
        };
        let launch = app_of
            .as_ref()
            .ok()
            .and_then(App::main_window)
            .cloned()
            .unwrap_or_default();
        // `restoreBounds`: where its last run left it (the engine keeps it
        // as it changes), fitted on the displays there are.
        let kept = match &app_of {
            Ok(app) if launch.restore_bounds => {
                let mut config = EngineConfig::new(app.clone());
                config.support_dir = nsh_engine::support_dir();
                config.data_dir = options.data_dir.clone();
                config.storage = options.storage.clone();
                config.main_window_placement(&crate::window::displays())
            }
            _ => None,
        };
        let size = kept
            .map(|p| p.bounds.size)
            .or(launch.default_size)
            .map_or(options.size, |s| {
                (s.width.0.round() as i32, s.height.0.round() as i32)
            });
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title(&options.title)
            .default_width(size.0.max(1))
            .default_height(size.1.max(1))
            .build();
        window.add_css_class("nsh-window");
        window.connect_realize(|window| {
            if window.renderer().is_some() {
                release_prepared_renderer();
            }
        });
        let view = AppView::new_inner(options.clone(), true, false);
        // Before the launch attributes apply: the main window is the app's.
        view.surface.standalone.set(true);
        {
            let mut env = view.surface.environment.get();
            env.media_session = true;
            view.surface.environment.set(env);
        }
        window.set_child(Some(&view.widget()));
        crate::window::launch_main(
            &view.surface,
            window.upcast_ref(),
            &launch,
            kept.map(|p| p.mode),
        );
        // The user closes it as the app's `closeOnPress` says.
        let weak = Rc::downgrade(&view);
        window.connect_close_request(move |_| match weak.upgrade() {
            Some(view) => view.main_close_request(),
            None => glib::Propagation::Proceed,
        });
        for url in launch_links.take() {
            view.open_url(&url);
        }
        // A development host's window waits for its app, which brings the
        // window's options ([`crate::dev`]).
        let held = app_of.is_err();
        // The host never shows: the app opens the windows it declares.
        let present = !held && launch.visible_at_launch();
        if !held && !present {
            crate::window::launch_hidden(&view.surface);
        }
        match app_of {
            Ok(app) => view.load(app),
            #[cfg(feature = "dev")]
            Err(url) => crate::dev::start(&view, url),
            // Only a dev server is no app.
            #[cfg(not(feature = "dev"))]
            Err(_) => {}
        }
        // The engine builds the first frame on its thread now: finish
        // installing GTK style sheets, environment watchers, and the GPU
        // renderer in parallel with the engine's first commit.
        crate::system::finish_watch_environment(&view.surface);
        if !held {
            prepare_renderer();
        }
        install_shortcuts(app, &window, &view.surface);
        *shown.borrow_mut() = Some((window.clone(), view.clone()));
        let surface = view.surface.clone();
        // The window keeps the view (and its engine) alive.
        unsafe_keep(&window, view);
        if present {
            crate::window::activate_main(&surface);
        }
    });
    // GTK must not parse the host's own arguments: only the URL the app
    // was opened with goes to it (`open`).
    let code = app.run_with_args(&args);
    // The new process waits for this one to exit.
    // An update waiting for the app to quit replaces it now, before a
    // restart starts it again.
    nsh_core::restart::run_at_exit();
    if RESTART.take() {
        if dev_host {
            // `nsh run` ends with its host and stops the dev server: a host
            // started again would be cut off from both, so it only quits.
            log::warn!("a development host quits on restart; restarting runs in a packaged app");
        } else if let Err(err) = nsh_core::restart::spawn_after_exit() {
            log::error!("cannot restart the app: {err}");
        }
    }
    code
}

thread_local! {
    /// The renderer [`prepare_renderer`] realized, kept so the display's GPU
    /// device it opened stays open for the windows.
    static PREPARED: RefCell<Option<gtk::gsk::Renderer>> = const { RefCell::new(None) };
}

/// Realizes, for the display, the renderer GTK will draw the windows with,
/// while the main thread waits for the engine's first frame: opening the
/// GPU device (Vulkan's instance and device, or EGL's display) is the
/// costliest part of realizing a window, ~15 ms of a cold start, and GDK
/// keeps it per display, so the first window then realizes in ~2 ms. The
/// renderer follows GTK's choice: `GSK_RENDERER`'s, else Vulkan (GTK's
/// default since 4.16, unless `GDK_DISABLE` turns it off), else GL; any
/// other (`cairo`) needs nothing. A guess GTK does not take costs only the
/// time it took.
fn prepare_renderer() {
    unsafe extern "C" {
        fn gsk_vulkan_renderer_get_type() -> glib::ffi::GType;
        fn gsk_gl_renderer_get_type() -> glib::ffi::GType;
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let vulkan_off = gtk::minor_version() < 16
        || std::env::var("GDK_DISABLE")
            .is_ok_and(|v| v.split([',', ' ', ':']).any(|f| f == "vulkan"));
    let candidates: &[bool] = match std::env::var("GSK_RENDERER").as_deref() {
        Ok("gl" | "ngl" | "opengl") => &[false],
        Ok("vulkan") => &[true],
        Err(_) | Ok("") if !vulkan_off => &[true, false],
        Err(_) | Ok("") => &[false],
        _ => &[],
    };
    for &vulkan in candidates {
        // SAFETY: GSK's type functions, which register the types on their
        // first call.
        let ty: glib::Type = unsafe {
            glib::translate::from_glib(if vulkan {
                gsk_vulkan_renderer_get_type()
            } else {
                gsk_gl_renderer_get_type()
            })
        };
        let Ok(renderer) = glib::Object::with_type(ty).downcast::<gtk::gsk::Renderer>() else {
            continue;
        };
        if renderer.realize_for_display(&display).is_ok() {
            PREPARED.with(|p| *p.borrow_mut() = Some(renderer));
            return;
        }
    }
}

/// Lets go of [`prepare_renderer`]'s surfaceless renderer once the first real
/// window has realized its own renderer (which holds a reference to the
/// display's shared GPU device), or on shutdown if no window realized.
pub(crate) fn release_prepared_renderer() {
    use gtk::prelude::*;
    if let Some(renderer) = PREPARED.take() {
        renderer.unrealize();
    }
}

/// Draws with GSK's GL renderer instead of its Vulkan one (GTK's default
/// since 4.16) under NVIDIA's driver, unless `GSK_RENDERER` chooses: there
/// GSK's Vulkan frames cost the main thread several times as much (the
/// gallery's Animations demo: ~9.5 ms of paint per frame and 73% CPU at
/// 75 fps, against ~1 ms and 14% at 120 fps with GL; `docs/dev/linux.md`).
fn prefer_gl_on_nvidia() {
    if std::env::var_os("GSK_RENDERER").is_some()
        || !std::path::Path::new("/proc/driver/nvidia/version").exists()
    {
        return;
    }
    // SAFETY: called before GTK starts, while this thread is the process'
    // only one reading the environment (the engine and the dev client start
    // with the window).
    unsafe { std::env::set_var("GSK_RENDERER", "ngl") };
}

/// Keeps GTK off the desktop portal for the run when none runs at start.
/// GTK asks the portal synchronously while it starts (its settings, the
/// version of the interfaces it registers the app id with and watches the
/// session through), and when the portal is only activatable each ask
/// waits for the bus to start it: ~70 ms of `gtk_init` where its start
/// fails, and the portal's start time right after login, against ~4 ms
/// with one running. Turning off single interfaces is not enough: the app
/// id registration asks whatever portal GTK uses first.
///
/// Without it GTK uses its own file chooser, opens URIs through GIO and
/// keeps its default font and cursor settings for the run. The color
/// scheme still follows the portal: `crate::system` reads it, starting the
/// portal, and follows its changes off the start's critical path; so do
/// global shortcuts (`crate::global_shortcut`). `gtk_disable_portals` is
/// GTK 4.18's: before it GTK waits as it did.
fn skip_idle_portal() {
    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    // A sandboxed app always reaches the portal through the sandbox's bus;
    // `GDK_DEBUG` decides for GTK when it names the portals.
    if std::path::Path::new("/.flatpak-info").exists()
        || std::env::var("GDK_DEBUG").is_ok_and(|d| d.contains("portals"))
    {
        return;
    }
    let Ok(bus) = gtk::gio::bus_get_sync(gtk::gio::BusType::Session, gtk::gio::Cancellable::NONE)
    else {
        return;
    };
    // `NameHasOwner` answers from the bus itself, without starting anything.
    let owned = bus
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            Some(&(PORTAL,).to_variant()),
            Some(glib::VariantTy::new("(b)").unwrap()),
            gtk::gio::DBusCallFlags::NONE,
            1000,
            gtk::gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|reply| reply.get::<(bool,)>())
        .is_none_or(|(owned,)| owned);
    if owned {
        return;
    }
    #[link(name = "dl")]
    unsafe extern "C" {
        fn dlsym(
            handle: *mut std::ffi::c_void,
            symbol: *const std::ffi::c_char,
        ) -> *mut std::ffi::c_void;
    }
    // SAFETY: a null handle is glibc's `RTLD_DEFAULT` (the process' loaded
    // libraries, GTK's among them).
    let disable = unsafe { dlsym(std::ptr::null_mut(), c"gtk_disable_portals".as_ptr()) };
    if disable.is_null() {
        return;
    }
    // SAFETY: `void gtk_disable_portals (void)`, called before GTK starts.
    unsafe {
        let disable: unsafe extern "C" fn() = std::mem::transmute(disable);
        disable();
    }
}

/// Gives the app the `XDG_DATA_DIRS` a desktop session would when whatever
/// launched it passed none (a panel, a systemd user service, `env -i`):
/// GIO finds the handler of a URL or file (`GtkUriLauncher`, `open_url`)
/// in the `applications` directories under these, and a browser installed
/// with Flatpak or Snap has its `.desktop` file only in their export
/// directories, which the session's own environment scripts add.
fn fill_data_dirs() {
    let current = std::env::var_os("XDG_DATA_DIRS");
    let Some(dirs) = data_dirs_to_fill(current.as_deref(), &glib::user_data_dir(), |dir| {
        dir.is_dir()
    }) else {
        return;
    };
    // SAFETY: called before GTK starts, while this thread is the process'
    // only one reading the environment (the engine and the dev client start
    // with the window), as `prefer_gl_on_nvidia`.
    unsafe { std::env::set_var("XDG_DATA_DIRS", dirs) };
}

/// The `XDG_DATA_DIRS` to set when `current` is missing or empty (`None`
/// when it has a value, which stays): the XDG Base Directory
/// specification's default, `/usr/local/share:/usr/share`, between the
/// export directories Flatpak's and snapd's environment scripts put before
/// and after it, those that exist (`exists`): Flatpak's per user (under
/// `data_home`, `XDG_DATA_HOME`) and system wide first, snapd's last.
fn data_dirs_to_fill(
    current: Option<&std::ffi::OsStr>,
    data_home: &std::path::Path,
    exists: impl Fn(&std::path::Path) -> bool,
) -> Option<std::ffi::OsString> {
    if current.is_some_and(|value| !value.is_empty()) {
        return None;
    }
    let user_flatpak = data_home.join("flatpak/exports/share");
    let before = [
        user_flatpak.as_path(),
        "/var/lib/flatpak/exports/share".as_ref(),
    ];
    let defaults = ["/usr/local/share", "/usr/share"].map(std::path::Path::new);
    let after = [std::path::Path::new("/var/lib/snapd/desktop")];
    let dirs = before
        .into_iter()
        .filter(|dir| exists(dir))
        .chain(defaults)
        .chain(after.into_iter().filter(|dir| exists(dir)));
    std::env::join_paths(dirs).ok()
}

/// GNOME's window shortcuts: Ctrl+W closes the window, Ctrl+Q quits, F11
/// toggles full screen. Accelerators also match the keys of the layout's
/// Latin group, so they work under Cyrillic or Greek layouts too.
fn install_shortcuts(
    app: &gtk::Application,
    window: &gtk::ApplicationWindow,
    surface: &Rc<Surface>,
) {
    let quit = gtk::gio::SimpleAction::new("quit", None);
    let weak = app.downgrade();
    let asked = Rc::downgrade(surface);
    quit.connect_activate(move |_, _| {
        // The app may listen to quit requests and decide.
        if asked.upgrade().is_some_and(|s| crate::chrome::ask_quit(&s)) {
            return;
        }
        if let Some(app) = weak.upgrade() {
            quit_application(&app);
        }
    });
    app.add_action(&quit);
    app.set_accels_for_action("app.quit", &["<Control>q"]);
    // GtkWindow's own action. Not an application accelerator: those run
    // before everything, and an app may bind Ctrl+W itself (`nsh/keymap`,
    // e.g. to close a tab); this one comes last.
    crate::window::close_shortcut(window.upcast_ref());
    crate::window::fullscreen_action(window.upcast_ref());
}

/// Ties `view` to `window`'s lifetime.
fn unsafe_keep(window: &gtk::ApplicationWindow, view: Rc<AppView>) {
    let cell = RefCell::new(Some(view));
    window.connect_destroy(move |_| {
        if let Some(view) = cell.borrow_mut().take() {
            view.stop();
        }
    });
}

#[cfg(all(test, feature = "js"))]
mod tests {
    use std::sync::{Mutex, mpsc};

    use super::*;

    struct Assets;
    impl nsh_engine::Assets for Assets {
        fn read(&self, uri: &str) -> Result<Vec<u8>, String> {
            Ok(uri.as_bytes().to_vec())
        }
    }

    #[test]
    fn configured_load_keeps_host_assets_and_reload_input_lifecycle() {
        crate::gtk_test::run(|| {
            let context = glib::MainContext::default();
            let _owner = context.acquire().unwrap();
            let view = AppView::new(AppOptions {
                asset_base: Some(AssetBase::Directory("/unused".into())),
                ..Default::default()
            });
            view.surface.without_shader_renderer();
            let mut policy = nsh_engine::Policy::default();
            policy
                .declared
                .get_or_insert_default()
                .host
                .push("loaded".into());
            let mut config = EngineConfig::new(
                Bundle::source("import { host } from 'nsh'; host.post('loaded');".into())
                    .with_policy(policy),
            );
            config.assets = Some(Arc::new(Assets));
            let (loaded, loads) = mpsc::channel();
            config.host.handle("loaded", move |_| {
                loaded.send(()).unwrap();
            });
            view.load_with_config(config.clone());
            assert!(crate::gtk_test::wait_until(|| loads.try_recv().is_ok()));
            let assets = nsh_core::image::loader::Context {
                asset_base: view.surface.asset_base.borrow().clone(),
                read_asset: view.surface.image_assets.borrow().clone(),
                ..Default::default()
            };
            let location = assets.resolve("asset:/icon.svg").unwrap();
            let bytes = nsh_core::image::loader::read_now(&location, &assets).unwrap();
            assert_eq!(bytes.bytes(), b"asset:/icon.svg");
            let pending_paste = view.surface.admit_paste();
            let ready = Arc::new(Mutex::new(None));
            let result = ready.clone();
            view.pause_input(move |done| *result.lock().unwrap() = Some(done));
            assert!(view.surface.input_paused.get());
            assert!(view.widget().is_sensitive());
            assert!(ready.lock().unwrap().is_none());
            view.surface.finish_paste(pending_paste);
            assert!(crate::gtk_test::wait_until(|| ready
                .lock()
                .unwrap()
                .is_some()));
            assert_eq!(ready.lock().unwrap().take().unwrap(), Ok(()));
            assert!(!view.widget().is_sensitive());
            view.resume_input();
            assert!(view.widget().is_sensitive());
            view.pause_input(|_| {});
            view.load_with_config(config);
            assert!(crate::gtk_test::wait_until(|| loads.try_recv().is_ok()));
            assert!(view.widget().is_sensitive());
            view.stop();
        });
    }

    #[test]
    fn pausing_without_an_engine_reports_failure_and_can_resume() {
        crate::gtk_test::run(|| {
            let view = AppView::new(Default::default());
            let (send, recv) = mpsc::channel();
            view.pause_input(move |result| send.send(result).unwrap());
            assert_eq!(
                recv.try_recv().unwrap(),
                Err("the UI engine is not running".into())
            );
            view.resume_input();
            assert!(view.widget().is_sensitive());
        });
    }
}

#[cfg(test)]
mod desktop_entry_tests {
    use std::{ffi::OsStr, path::Path};

    use super::*;

    const HOME_DATA: &str = "/home/user/.local/share";

    /// The embedding app's appearance stands in for the system's, and the
    /// app's own still wins over it.
    #[test]
    fn host_appearance_stands_in_for_the_system_under_the_apps_own() {
        use nsh_core::platform::ColorScheme;
        crate::gtk_test::run(|| {
            let view = AppView::new(AppOptions::default());
            let surface = view.surface.clone();
            let scheme = || {
                let app = surface.appearance.get();
                app.resolve(surface.environment.get().color_scheme)
            };
            // What the engine hears, which resolves the app's own itself.
            let system = || surface.environment.get().color_scheme;
            view.set_appearance(Appearance::Dark);
            assert_eq!(scheme(), ColorScheme::Dark);
            view.set_appearance(Appearance::Light);
            assert_eq!(scheme(), ColorScheme::Light);
            // The app's own appearance wins over the host's.
            crate::system::set_appearance(&surface, Appearance::Dark);
            assert_eq!(scheme(), ColorScheme::Dark);
            assert_eq!(system(), ColorScheme::Light);
            view.set_appearance(Appearance::Dark);
            assert_eq!(system(), ColorScheme::Dark);
            view.set_appearance(Appearance::Light);
            assert_eq!(scheme(), ColorScheme::Dark);
            assert_eq!(system(), ColorScheme::Light);
            // Under "system" the host's again.
            crate::system::set_appearance(&surface, Appearance::System);
            assert_eq!(scheme(), ColorScheme::Light);
            view.set_appearance(Appearance::Dark);
            assert_eq!(scheme(), ColorScheme::Dark);
            assert_eq!(surface.host_dark.get(), Some(true));
            view.set_appearance(Appearance::System);
            assert_eq!(surface.host_dark.get(), None);
        });
    }

    #[test]
    fn data_dirs_keep_a_value_the_launcher_passed() {
        let current = OsStr::new("/opt/share:/usr/share");
        assert_eq!(
            data_dirs_to_fill(Some(current), Path::new(HOME_DATA), |_| true),
            None
        );
    }

    #[test]
    fn missing_data_dirs_get_the_specification_default() {
        let dirs = data_dirs_to_fill(None, Path::new(HOME_DATA), |_| false);
        assert_eq!(
            dirs.as_deref(),
            Some(OsStr::new("/usr/local/share:/usr/share"))
        );
    }

    #[test]
    fn empty_data_dirs_are_filled_as_missing_ones() {
        let dirs = data_dirs_to_fill(Some(OsStr::new("")), Path::new(HOME_DATA), |_| false);
        assert_eq!(
            dirs.as_deref(),
            Some(OsStr::new("/usr/local/share:/usr/share"))
        );
    }

    #[test]
    fn data_dirs_add_the_flatpak_and_snap_exports_that_exist() {
        let dirs = data_dirs_to_fill(None, Path::new(HOME_DATA), |_| true);
        assert_eq!(
            dirs.as_deref(),
            Some(OsStr::new(
                "/home/user/.local/share/flatpak/exports/share:/var/lib/flatpak/exports/share:/usr/local/share:/usr/share:/var/lib/snapd/desktop"
            ))
        );
        let snap_only = data_dirs_to_fill(None, Path::new(HOME_DATA), |dir| {
            dir.starts_with("/var/lib/snapd")
        });
        assert_eq!(
            snap_only.as_deref(),
            Some(OsStr::new(
                "/usr/local/share:/usr/share:/var/lib/snapd/desktop"
            ))
        );
    }

    /// A plain JS root (`mount`, no `<Window>`) loaded into an embedded
    /// view renders in that view and opens no window of its own, as on
    /// macOS (#4143).
    #[cfg(feature = "js")]
    #[test]
    fn an_embedded_view_mounts_a_plain_js_root_inline() {
        const BUNDLE: &str = r##"
import { element, prop } from "nsh:rt";
import { mount } from "nsh";
mount(() => {
    const root = element("view");
    prop(root, "style", { flex: 1, backgroundColor: "#ff0000" });
    return root;
});
"##;
        crate::gtk_test::run(|| {
            let toplevels = || gtk::Window::list_toplevels().len();
            let host = gtk::Window::new();
            let view = AppView::new(AppOptions::default());
            host.set_child(Some(&view.widget()));
            host.present();
            let before = toplevels();
            view.load(Bundle::source(BUNDLE.to_owned()).into());
            let surface = view.surface.clone();
            assert!(
                crate::gtk_test::wait_until(|| surface.root.first_child().is_some()),
                "the root mounts in the embedded view"
            );
            // Let a detached window, were one opened, show up.
            let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
            crate::gtk_test::wait_until(|| std::time::Instant::now() >= until);
            assert!(
                surface.windows.borrow().is_empty(),
                "no window of the app's"
            );
            assert_eq!(toplevels(), before, "no new toplevel window");
            host.destroy();
        });
    }

    #[test]
    fn only_the_standalone_apps_view_has_a_login_item() {
        crate::gtk_test::run(|| {
            let options = AppOptions {
                login_item: true,
                ..Default::default()
            };
            // A view embedded in another app, also while the standalone app
            // runs on this thread.
            let app = gtk::Application::builder()
                .application_id("com.example.logintest")
                .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
                .build();
            STANDALONE.with(|s| *s.borrow_mut() = Some(app.downgrade()));
            let embedded = AppView::new(options.clone());
            assert!(embedded.login_item(&options).is_none());
            // `run_app`'s own view, when its runner turns it on.
            let standalone = AppView::new(options.clone());
            standalone.surface.standalone.set(true);
            assert!(standalone.login_item(&options).is_some());
            assert!(standalone.login_item(&AppOptions::default()).is_none());
            STANDALONE.with(|s| s.borrow_mut().take());
        });
    }

    #[test]
    fn only_dev_server_sources_count_as_dev_hosts() {
        assert!(!AppSource::Bundle(Bundle::source(String::new())).is_dev_server());
        #[cfg(feature = "dev")]
        assert!(AppSource::DevServer("ws://127.0.0.1:0/ws".into()).is_dev_server());
    }
}
