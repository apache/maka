//! `AppView` (one surface as an AppKit view, for embedding) and the
//! standalone app ([`run_app`]: one `AppView` filling a window).

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, RwLock},
};

use nsh_core::{
    desktop::QuitRequestOptions,
    geometry::{Size, px},
    platform::{Appearance, Locale},
};
use nsh_engine::{App, Bundle, ColorScheme, EngineConfig, Environment, Idiom, Limits, Os, Root};
use objc2::{
    MainThreadMarker, MainThreadOnly, class, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, ProtocolObject},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationTerminateReply, NSAutoresizingMaskOptions, NSMenu, NSScreen, NSView, NSWindow,
    NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{
    NSAppleEventManager, NSArray, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect,
    NSSize, NSString, NSURL,
};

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
/// host's root (`nsh test --target macos` of such an app) instead of a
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
/// `"rust"`, `#[native_components(macos)]`): every [`AppView`] calls it on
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
    /// Where bundled assets are (for [`AppSource::Bundle`]); dev servers
    /// serve them themselves.
    pub asset_base: Option<AssetBase>,
    /// The directory `import()` loads a chunk from: the `.js` files `nsh
    /// build --split` writes (each named after its chunk id), or a
    /// directory the app keeps its own delivered modules in. Chunks load
    /// as source (`Bundle::read`); `None` fails an `import()` the bundle
    /// does not already hold.
    pub chunks: Option<PathBuf>,
    /// The application id (`com.example.app`).
    pub app_id: String,
    /// The window title.
    pub title: String,
    /// The app's icon, an image file (a PNG, say): [`run_app`] makes it the
    /// application's icon, which the Dock, the app switcher and its
    /// notifications show. For a process without an app bundle of its own
    /// (the development host: `nsh run` passes `nsh.json` `"icon"`); a
    /// packaged app's bundle has its icon (`CFBundleIconFile`) and leaves
    /// this `None`.
    pub icon: Option<PathBuf>,
    /// The initial window size in points.
    pub size: (i32, i32),
    /// The display [`run_app`]'s window opens on, centered. `None` (the
    /// default), or a display that is not there, centers it where AppKit
    /// centers a new window. `nsh run --display` sets it, and `nsh test
    /// --target macos` (a secondary display, unless `--display` names one),
    /// so a test run's windows keep off the screen in use.
    pub display: Option<WindowDisplay>,
    /// Keeps [`run_app`]'s window at [`size`](Self::size) when it does not
    /// fit on its display: AppKit shrinks a window taller than its screen
    /// when it shows it (`constrainFrameRect:toScreen:`), and the app would
    /// lay out in less room than asked. False by default (AppKit's
    /// behavior); `nsh test --target macos` sets it (the development host's
    /// `--keep-window-size`), so a test's window is the size it opens it at
    /// whichever display it is on.
    pub keep_size: bool,
    /// Runs [`run_app`]'s app in the background: it never becomes the
    /// active app (`NSApplicationActivationPolicyProhibited`), so its
    /// window shows without taking the keyboard from the app in use, and it
    /// has no Dock icon or menu bar. False by default; `nsh test --target
    /// macos` sets it (the development host's `--background`) unless told
    /// `--foreground`: the test agent's input goes to the window directly.
    pub background: bool,
    /// Runs [`run_app`]'s app with nothing of it on the screen: its windows,
    /// and those AppKit opens for it (alerts, menus, file panels), are
    /// composited and drawn as shown ones, below the desktop picture, and
    /// its tray item is not in the menu bar. It implies
    /// [`background`](Self::background). False by default; `nsh test
    /// --target macos --headless` sets it (the development host's
    /// `--headless`).
    pub headless: bool,
    /// How [`run_app`]'s app takes part in the system's UI: a Dock icon and
    /// the menu bar ([`Regular`](ActivationPolicy::Regular), the default)
    /// or neither ([`Accessory`](ActivationPolicy::Accessory), a menu bar
    /// app: `nsh.json` `macos.activationPolicy`). Set before the app's code
    /// runs, so the Dock never shows an accessory app.
    /// [`background`](Self::background) takes precedence.
    pub activation_policy: ActivationPolicy,
    /// Hides the standalone window on close while retaining its engine. In
    /// window model v2 the host never shows; a Dock reopen reaches the app's
    /// `reopen` listeners, which open or focus the window they want (an
    /// accessory app, which has no Dock icon, does it from its tray, say).
    /// Quit still stops the app. Only used by [`run_app`]; defaults to false.
    pub keep_alive_on_close: bool,
    /// The smallest size [`run_app`]'s window takes, in points. `None` (the
    /// default) leaves it to AppKit.
    pub min_size: Option<(i32, i32)>,
    /// The name [`run_app`]'s window keeps its frame under in the user's
    /// defaults: it opens where the window with this name last was (AppKit
    /// keeps it on a connected display) and keeps it up to date. `None` (the
    /// default) centers it every time.
    pub frame_autosave_name: Option<String>,
    /// The native components apps can use (`nsh/native`); shared by the
    /// views made with these options. See [`AppView::register_component`].
    pub components: crate::native::Components,
    /// The app's appearance until it sets one (`nsh.json` `"appearance"`,
    /// which the bundle sets again when it starts): known before the
    /// first frame, the window opens in it rather than flashing the
    /// system's.
    pub appearance: Appearance,
    /// Shows the performance monitor over the app (frame rate, frame and
    /// commit costs, CPU, GPU, memory): see [`AppView::set_fps_monitor`].
    pub fps: bool,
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
    /// The app this view runs owns the process's notifications: banners
    /// show while it is in front, presses come to it and the Dock's badge is
    /// its (`nsh`'s `Notifications`). An embedding app that has a
    /// notification center delegate of its own keeps it. Without it the
    /// permission is `unavailable` and nothing shows. [`run_app`] sets it.
    pub notifications: bool,
    /// The app [`run_app`] runs reads and changes the app bundle's login
    /// item (`Application.loginItem()`: `SMAppService.mainApp`, which System
    /// Settings lists under Login Items). False by default, and read by
    /// [`run_app`]'s view only: a view embedded in another app has no login
    /// item. The release runner sets it, except under `nsh run`.
    pub login_item: bool,
    /// The embedding app's channel with the apps the view runs
    /// (`nsh/host`): their launch parameters, events to them and handlers of
    /// their calls and posts ([`AppView::host`]). One for every app the view
    /// loads; a new one by default.
    pub host: nsh_engine::HostChannel,
    /// A see-through window: [`run_app`] opens its window nonopaque with a
    /// clear background, and the surface draws no background under the app's
    /// root, so what the app leaves unpainted shows what is behind the
    /// window (desktop widgets, panels with rounded or irregular outlines,
    /// a `macos={{ backdrop }}` material blending behind the window). False
    /// by default.
    ///
    /// A custom host's initial default: explicit main-window attributes
    /// and later `WindowHandle::set` calls take precedence. Standard hosts
    /// leave this false but can request transparency through their window
    /// configuration. A view's `behindWindow` material never enables it.
    ///
    /// An embedded [`AppView`] draws no background over its host's content
    /// too, but never changes the host's window: the embedding app makes its
    /// window nonopaque and clear itself where it wants that.
    pub transparent: bool,
    /// Gives the app's address (`UrlScheme.setUrl`) to the system as the
    /// current `NSUserActivity`, so Handoff continues it on the user's other
    /// devices (`nsh_platform_apple::handoff`). An address that is no web page needs
    /// `<bundle id>.url` in the app's Info.plist `NSUserActivityTypes`.
    /// False by default; [`run_app`] sets it when the bundle declares that
    /// type (`nsh.json` `"handoff": true`).
    pub handoff: bool,
}

impl Default for AppOptions {
    fn default() -> Self {
        AppOptions {
            trace: false,
            asset_base: None,
            chunks: None,
            app_id: "com.longbridge.nsh.host".to_owned(),
            title: "nsh".to_owned(),
            icon: None,
            size: (1200, 800),
            display: None,
            keep_size: false,
            background: false,
            headless: false,
            activation_policy: ActivationPolicy::Regular,
            keep_alive_on_close: false,
            min_size: None,
            frame_autosave_name: None,
            components: Default::default(),
            appearance: Appearance::System,
            fps: false,
            limits: Limits::default(),
            data_dir: None,
            cache: Default::default(),
            storage: None,
            notifications: false,
            login_item: false,
            host: nsh_engine::HostChannel::default(),
            transparent: false,
            handoff: false,
        }
    }
}

/// How an app takes part in the system's UI ([`AppOptions::activation_policy`]),
/// as GPUI's `ActivationPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum ActivationPolicy {
    /// A Dock icon, the menu bar while the app is active, a place in the
    /// app switcher.
    #[default]
    Regular,
    /// None of them: a menu bar app (`LSUIElement`), whose windows show as a
    /// regular app's.
    Accessory,
}

/// The policy [`run_app`] gives the app: a background app is Prohibited
/// (AppKit does not activate it; an Accessory app is not guaranteed to
/// stay inactive when its window comes up), else the app's own.
fn activation_policy(options: &AppOptions) -> NSApplicationActivationPolicy {
    if options.background {
        return NSApplicationActivationPolicy::Prohibited;
    }
    match options.activation_policy {
        ActivationPolicy::Regular => NSApplicationActivationPolicy::Regular,
        ActivationPolicy::Accessory => NSApplicationActivationPolicy::Accessory,
    }
}

/// The display a window opens on ([`AppOptions::display`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WindowDisplay {
    /// The display at this index of the system's list (`NSScreen.screens`;
    /// 0 is the primary display, the one with the menu bar).
    Index(usize),
    /// The first display of the list besides the primary one, that does not
    /// mirror it (shows the same part of the desktop); the primary one when
    /// there is no other.
    Secondary,
}

/// One nsh surface as an AppKit view: an engine running one app.
///
/// ```no_run
/// use nsh_platform_macos::{
///     AppOptions, AppView, AssetBase, Bundle, objc2::MainThreadMarker, objc2_app_kit::NSWindow,
/// };
///
/// fn show(window: &NSWindow) -> std::rc::Rc<AppView> {
///     let mtm = MainThreadMarker::new().expect("main thread");
///     let view = AppView::new(
///         mtm,
///         AppOptions {
///             asset_base: Some(AssetBase::Directory("app/assets".into())),
///             ..AppOptions::default()
///         },
///     );
///     let code = std::fs::read_to_string("app/bundle.js").expect("bundle");
///     view.load(Bundle::source(code).into());
///     window.setContentView(Some(&view.view()));
///     // Keep the view (its engine) while the window shows it; `stop` it
///     // when the window closes.
///     view
/// }
/// ```
pub struct AppView {
    surface: Rc<Surface>,
    /// Hosts the surface and, in development, the status line and error
    /// overlay above it.
    container: Retained<NSView>,
    options: RefCell<AppOptions>,
    /// The performance monitor's HUD, while it shows.
    fps: RefCell<Option<Rc<crate::fps::Hud>>>,
    /// How the performance monitor shows ([`AppView::set_fps_mode`]): kept
    /// while it is hidden, and switched by a click on its panel.
    fps_mode: Rc<Cell<nsh_core::FpsMode>>,
    #[cfg(feature = "dev")]
    pub(crate) dev: RefCell<Option<crate::dev::DevSession>>,
}

impl AppView {
    /// A view with no app yet; it fills its superview.
    pub fn new(mtm: MainThreadMarker, options: AppOptions) -> Rc<AppView> {
        let surface = Surface::new(mtm, initial_environment());
        surface.appearance.set(options.appearance);
        surface.transparent.set(options.transparent);
        if options.handoff {
            *surface.handoff.borrow_mut() = Some(Default::default());
        }
        let frame = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(options.size.0 as f64, options.size.1 as f64),
        );
        let container = Retained::into_super(crate::system::Container::new(&surface, frame));
        container.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        container.setWantsLayer(true);
        let root = surface.root.ns();
        root.setFrame(frame);
        root.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        container.addSubview(root);
        // Its launch appearance, which the app's first `MountItem::Appearance`
        // (the same) does not apply again.
        crate::system::apply_appearance(&surface);
        register_app_components(&options.components);
        surface.native.set_components(options.components.clone());
        if options.notifications {
            crate::notifications::enable();
        }
        let view = Rc::new(AppView {
            surface,
            container,
            options: RefCell::new(options),
            fps: RefCell::new(None),
            fps_mode: Rc::new(Cell::new(
                nsh_engine::perf::mode_by_env().unwrap_or_default(),
            )),
            #[cfg(feature = "dev")]
            dev: RefCell::new(None),
        });
        crate::system::watch_environment(&view.surface);
        let weak = Rc::downgrade(&view);
        *view.surface.perf_toggle.borrow_mut() = Some(Box::new(move |show| {
            if let Some(view) = weak.upgrade() {
                view.set_fps_monitor(show);
            }
        }));
        let weak = Rc::downgrade(&view);
        *view.surface.perf_mode.borrow_mut() = Some(Box::new(move |mode| {
            if let Some(view) = weak.upgrade() {
                view.set_fps_mode(mode);
            }
        }));
        if view.options.borrow().fps || nsh_engine::perf::enabled_by_env() {
            view.set_fps_monitor(true);
        }
        view
    }

    /// The view to put in a window.
    pub fn view(&self) -> Retained<NSView> {
        self.container.clone()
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
        let options = self.options.borrow();
        let mut config = EngineConfig {
            app,
            viewport: nsh_core::Size::new(px(0.0), px(0.0)),
            trace: options.trace,
            content_culling: true,
            network: Some(crate::net::network()),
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
            // The app's windows of its own are this backend's.
            windows: None,
            // The standalone app's alone (`run_app`), when its runner says.
            login_item: (options.login_item && self.surface.standalone.get()).then(|| {
                Arc::new(crate::login_item::LoginItem)
                    as Arc<dyn nsh_core::desktop::LoginItemBackend>
            }),
        };
        crate::image::set_asset_base(&self.surface, options.asset_base.clone());
        *self.surface.image_assets.borrow_mut() = crate::image::AssetSource::Base;
        *self.surface.chunks.borrow_mut() = options.chunks.clone();
        self.surface
            .native
            .set_asset_base(options.asset_base.clone());
        self.surface.native.set_app(&config.app);
        if !self.surface.standalone.get() {
            config.context = config.context.with(nsh_engine::EmbeddedHost);
        }
        crate::native::warm_web_later(&self.surface);
        self.surface.start(config);
    }

    /// Runs an engine the embedding app configured, replacing what ran. The
    /// surface supplies its viewport and environment; the rest of `config` is
    /// kept. Its asset reader serves both the engine's resources and image
    /// `asset:/` URIs (`None` makes those unavailable), bound to this load
    /// whatever [`Self::set_asset_base`] says.
    pub fn load_with_config(&self, mut config: EngineConfig) {
        if !self.surface.standalone.get() {
            config.context = config.context.with(nsh_engine::EmbeddedHost);
        }
        *self.surface.image_assets.borrow_mut() =
            crate::image::AssetSource::engine(config.assets.clone());
        self.surface.native.set_app(&config.app);
        self.surface.start(config);
        self.resume_input();
    }

    /// Refuses physical input and drains already admitted native edits before
    /// acknowledging the host's reload transaction.
    pub fn pause_input(&self, done: impl FnOnce(Result<(), String>) + Send + 'static) {
        if self.surface.input_paused.replace(true) {
            done(Err("input is already paused".into()));
            return;
        }
        crate::input::cancel_active(&self.surface);
        self.surface.input_barrier(done);
    }

    /// Restores input after a cancelled or completed reload.
    pub fn resume_input(&self) {
        self.surface.input_paused.set(false);
        self.surface.blurring_for_pause.set(false);
        if let Some(id) = self.surface.paused_focus.borrow_mut().take()
            && let Some(view) = self.surface.mounter.borrow().views.get(&id).cloned()
        {
            crate::text_input::focus(&view);
        }
    }

    /// Asks the user for one folder, in a sheet of the view's window: `done`
    /// gets its path on the main thread, or `None` when cancelled.
    pub fn choose_directory(&self, done: impl FnOnce(Option<PathBuf>) + 'static) {
        crate::file_requests::choose_directory(&self.surface, done);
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

    /// Shows (or hides) the performance monitor: a panel at the top right
    /// with the frame rate, what frames cost the main thread, what commits
    /// cost the engine thread (JS, layout), and the process' CPU, GPU and
    /// memory, also logged once a second (target `nsh::fps`). Measuring
    /// starts with it and stops when it hides; it survives reloads.
    pub fn set_fps_monitor(&self, show: bool) {
        let mut hud = self.fps.borrow_mut();
        match (show, hud.is_some()) {
            (true, false) => *hud = Some(crate::fps::Hud::show(self, self.fps_mode.clone())),
            (false, true) => *hud = None,
            _ => {}
        }
    }

    /// How the performance monitor shows, now and whenever it shows later
    /// (`setFpsMode`): its whole panel ([`nsh_core::FpsMode::Expanded`],
    /// the default; `NSH_FPS=collapsed` or `hidden` start it otherwise),
    /// a pill with the frame rate alone, colored by the frame budget
    /// ([`nsh_core::FpsMode::Collapsed`]), or nothing while it still
    /// measures and logs ([`nsh_core::FpsMode::Hidden`]). A click on the
    /// panel switches between the first two.
    pub fn set_fps_mode(&self, mode: nsh_core::FpsMode) {
        self.fps_mode.set(mode);
        if let Some(hud) = &*self.fps.borrow() {
            hud.update();
        }
    }

    /// A test hook, only with the `dev` feature: how many views the surface
    /// tracks for hover and how many for native gestures, by node id. The
    /// native checks read it to see what a deleted view leaves behind
    /// (`tests/native/deleted_tracking.rs`).
    #[cfg(feature = "dev")]
    pub fn input_tracking(&self) -> (usize, usize) {
        crate::input::tracked_counts(&self.surface)
    }

    /// A test hook, only with the `dev` feature: how many times the surface
    /// looked a sticky cell up by walking its scroll view's subtree rather
    /// than by node id. The native checks read it to see that the items a
    /// batch applies to a scroll view find its cells by id
    /// (`tests/native/sticky_lookup.rs`).
    #[cfg(feature = "dev")]
    pub fn sticky_cell_walks(&self) -> usize {
        self.surface.cell_walks.get()
    }

    /// A test hook, only with the `dev` feature: whether the surface's display
    /// link is currently running (not paused). Used by native checks to verify
    /// that idle hold periods stop ticking (`tests/native/scroll_indicator_hold.rs`).
    #[cfg(feature = "dev")]
    pub fn display_link_running(&self) -> bool {
        self.surface.display_link_running()
    }

    /// What the performance monitor measured, while it shows
    /// ([`AppView::set_fps_monitor`]): [`nsh_engine::perf::PerfMonitor::snapshot`]
    /// reads it.
    pub fn perf_monitor(&self) -> Option<Arc<nsh_engine::perf::PerfMonitor>> {
        self.fps.borrow().as_ref().map(|h| h.monitor().clone())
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
        crate::system::host_appearance_changed(&self.surface);
    }

    /// Development: loads the app from a `nsh dev` server (`ws://host:port/ws`)
    /// and loads it again on every rebuild (in place when it can: hot
    /// updates), with the dev server's assets, and build and runtime errors
    /// shown over the app (Cmd+R loads the latest build again). Its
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

    /// Stops the app.
    pub fn stop(&self) {
        self.surface.stop();
    }

    pub(crate) fn surface(&self) -> &Rc<Surface> {
        &self.surface
    }

    /// The view the surface is in (overlays go above it).
    pub(crate) fn container(&self) -> &NSView {
        &self.container
    }
}

fn initial_environment() -> Environment {
    Environment {
        window: Size::new(px(0.0), px(0.0)),
        color_scheme: ColorScheme::Light,
        os: Os::MacOs,
        idiom: Idiom::Desktop,
        screen_color: true,
        // `setString:forType:` says whether the pasteboard took the write.
        clipboard_write_result: true,
        canvas_render: true,
        file_requests: true,
        notifications: true,
        audio: true,
        web_input: true,
        web_evaluate: true,
        webview_requests: true,
        reads_active_descendants: true,
        // wgpu, in builds with it, until it finds no GPU.
        shaders: nsh_engine::shader::LINKED,
        ..Environment::default()
    }
}

/// The standalone app's window and view.
struct Running {
    window: Retained<NSWindow>,
    view: Rc<AppView>,
    keep_alive_on_close: bool,
    active: Cell<bool>,
    on_active: Box<dyn Fn(bool)>,
    quit_options: QuitRequestOptions,
    quit_requests: QuitRequests,
    /// It runs in the background ([`AppOptions::background`]).
    #[cfg(feature = "dev")]
    background: bool,
    /// A development host's window, made before its app's options came: it
    /// shows when the app comes (unless they say it starts hidden) or an
    /// error does ([`dev_app_came`], [`dev_error_shown`]).
    #[cfg(feature = "dev")]
    held: Cell<bool>,
}

/// A confirmation is shared by all exit sources. A system request can
/// join a confirmation already shown for Quit or the main window.
#[derive(Default)]
struct QuitRequests {
    /// `Some(true)` also owes AppKit a termination reply.
    pending: Option<bool>,
    serial: u64,
}

impl QuitRequests {
    /// Whether a new confirmation is needed. Starting a system request
    /// changes the serial so an old timeout cannot cancel a later one.
    fn request(&mut self, system: bool) -> bool {
        let notify = self.pending.is_none();
        if notify || (system && self.pending != Some(true)) {
            self.serial += 1;
            self.pending = Some(system);
        }
        notify
    }

    /// Clears the confirmation; whether AppKit needs an answer.
    fn take(&mut self) -> bool {
        self.pending.take() == Some(true)
    }
}

/// Shows the standalone app's window as it launches: key, the app active,
/// or, in the background, in front without activating the app.
fn show_launched(window: &NSWindow, surface: &Surface, background: bool) {
    crate::window::ensure_main_chrome(surface, window);
    if background {
        // Shown without activating the app (it never is: its window is
        // never key, and the test agent's input goes to it directly).
        window.orderFrontRegardless();
        crate::popup::make_first_responder(window, Some(surface.root.ns()));
        // The window that would be key: its state says it has the
        // keyboard, which the test agent's keys go to.
        crate::window::became_key(surface, window);
    } else {
        window.makeKeyAndOrderFront(None);
        crate::popup::make_first_responder(window, Some(surface.root.ns()));
        // Launch Services brings the app front itself unless the launch
        // asked it not to (`open -g`, #5491); a process that ran the app
        // directly leaves it to the app.
        let app = NSApplication::sharedApplication(surface.mtm);
        if !crate::window::launch_left_to_system(app.isActive()) {
            app.activate();
        }
        if !app.isActive() {
            // Shown without the app coming front, as `order_front` shows a
            // window of an inactive app.
            window.orderFrontRegardless();
        }
    }
    crate::box_none::shown(window);
}

/// The window of the standalone app whose surface is `surface`, while a
/// development host holds it unshown: taken (it shows now), with whether
/// the app runs in the background.
#[cfg(feature = "dev")]
fn take_held(surface: &Surface) -> Option<(Retained<NSWindow>, bool)> {
    RUNNING.with(|running| {
        let running = running.try_borrow().ok()?;
        let running = running.as_ref()?;
        let ours = std::ptr::eq(&**running.view.surface(), surface);
        (ours && running.held.replace(false)).then(|| (running.window.clone(), running.background))
    })
}

/// A development host's app came (`visible`: unless its nsh.json `window`
/// says the main window starts hidden): the window, held until the app's
/// options came, shows as the app's package would show it.
#[cfg(feature = "dev")]
pub(crate) fn dev_app_came(surface: &Surface, visible: bool) {
    let Some((window, background)) = take_held(surface) else {
        return;
    };
    if visible {
        show_launched(&window, surface, background);
        crate::window::main_shown(surface);
    }
}

/// A development host shows an error: the window shows with it while it is
/// hidden, held until the app came or hidden by the app (one hidden since
/// launch whose startup failed: a tray app before its icon came), so the
/// error is seen.
#[cfg(feature = "dev")]
pub(crate) fn dev_error_shown(surface: &Surface) {
    let hidden = RUNNING.with(|running| {
        let running = running.try_borrow().ok()?;
        let running = running.as_ref()?;
        if !std::ptr::eq(&**running.view.surface(), surface) {
            return None;
        }
        let held = running.held.replace(false);
        let hidden = !running.window.isVisible() && !running.window.isMiniaturized();
        (held || hidden).then(|| (running.window.clone(), running.background))
    });
    if let Some((window, background)) = hidden {
        show_launched(&window, surface, background);
        crate::window::main_shown(surface);
    }
}

thread_local! {
    static RUNNING: RefCell<Option<Running>> = const { RefCell::new(None) };
    /// Links that came before the app's engine started.
    static URL_SCHEMES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// What [`run_app`] runs when it starts the engine: before `app.run()`
    /// for a packaged app, once launching finished for a development host.
    static PENDING: RefCell<Option<Loaded>> = const { RefCell::new(None) };
    /// `applicationDidFinishLaunching:` came: a link before it launched the
    /// app ([`url_scheme`] during `finishLaunching`).
    static LAUNCHED: Cell<bool> = const { Cell::new(false) };
    /// The app asked to start again when its run ends
    /// ([`DesktopCommand::Restart`](nsh_core::desktop::DesktopCommand)).
    static RESTART: Cell<bool> = const { Cell::new(false) };
}

/// Hands `url`, a link the system opened the app with, to the running
/// app's engine, whose core keeps it until the app listens; keeps it until
/// the engine starts.
fn url_scheme(url: String) {
    let mut url = Some(url);
    // A development host's app starts once launching finished: kept for
    // its start.
    if PENDING.with(|p| p.borrow().is_some()) {
        URL_SCHEMES.with(|links| links.borrow_mut().extend(url.take()));
        return;
    }
    RUNNING.with(|running| {
        if let Some(running) = running.borrow().as_ref() {
            running.view.surface().control(|control| {
                if let Some(url) = url.take() {
                    control.dispatch_event(
                        nsh_core::ROOT_ID,
                        nsh_core::EventKind::UrlScheme,
                        nsh_core::EventPayload::Map(vec![(
                            nsh_core::url_scheme::URL,
                            nsh_core::PayloadValue::Str(url),
                        )]),
                    );
                }
            });
        }
    });
    let Some(url) = url else {
        return;
    };
    // The app's view is there but its engine is not yet (a development
    // session connecting): the link waits for the engine's start.
    let view = RUNNING.with(|running| running.borrow().as_ref().map(|r| r.view.clone()));
    match view {
        Some(view) => view.surface().launch_links.borrow_mut().push(url),
        None => URL_SCHEMES.with(|links| links.borrow_mut().push(url)),
    }
}

/// Starts [`run_app`]'s app, with the links that came before it.
fn start_pending() {
    let Some(source) = PENDING.with(|p| p.borrow_mut().take()) else {
        return;
    };
    let view = RUNNING.with(|running| running.borrow().as_ref().map(|r| r.view.clone()));
    let Some(view) = view else {
        return;
    };
    view.surface()
        .launch_links
        .borrow_mut()
        .extend(URL_SCHEMES.with(|links| std::mem::take(&mut *links.borrow_mut())));
    match source {
        Loaded::App(app) => view.load(*app),
        Loaded::Config(config) => view.load_with_config(*config),
        #[cfg(feature = "dev")]
        Loaded::DevServer(url) => crate::dev::start(&view, url),
    }
}

define_class!(
    /// Closes the app with its window.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshAppDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    impl Delegate {
        /// The Dock's Quit can be delegated to the app. System termination
        /// must finish the host-owned loop without an application veto.
        #[unsafe(method(handleQuitEvent:withReplyEvent:))]
        fn handle_quit_event(&self, _event: &AnyObject, _reply: &AnyObject) {
            if ask_quit(system_quit()).is_some() {
                return;
            }
            finish_running(&NSApplication::sharedApplication(MainThreadMarker::from(self)));
        }
    }

    unsafe impl NSApplicationDelegate for Delegate {
        // AppKit installs its own quit handler as it launches, and notifications
        // must be enabled before launching finishes or a press that starts the
        // app is lost.
        #[unsafe(method(applicationWillFinishLaunching:))]
        fn will_finish_launching(&self, _notification: &NSNotification) {
            handle_quit_events(Some(self));
            crate::notifications::enable();
        }

        // The links of the schemes the app claims (`CFBundleURLTypes`) and
        // the files of the types it opens (`CFBundleDocumentTypes`, as
        // `file://` URLs), those that launched it included.
        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, app: &NSApplication, urls: &NSArray<NSURL>) {
            for url in urls.iter() {
                if let Some(url) = url.absoluteString() {
                    url_scheme(url.to_string());
                }
            }
            // A link opened while the app runs brings it forward. The host
            // stays hidden: the app's `reopen` listeners open or focus the
            // window they want. One that launched the app leaves it to
            // Launch Services (`open -g <url>`, #5491).
            if !crate::window::launch_left_to_system(app.isActive()) {
                app.activate();
            }
            // The app's engine runs during `finishLaunching` (#7342), but the
            // link that launched it opens no window the app did not: the app
            // opens its first windows itself, as before.
            if !LAUNCHED.get() {
                return;
            }
            let surface = RUNNING.with(|running| {
                running
                    .borrow()
                    .as_ref()
                    .map(|running| running.view.surface().clone())
            });
            if let Some(surface) = surface {
                surface.event(
                    nsh_core::ROOT_ID,
                    nsh_core::EventKind::Window,
                    nsh_core::EventPayload::Window(Box::new(
                        nsh_core::desktop::WindowEvent::Reopen,
                    )),
                );
            }
        }

        // An address continued from another device (Handoff,
        // `AppOptions::handoff`), or a Universal Link: a link like the
        // others, which the core checks.
        #[unsafe(method(application:continueUserActivity:restorationHandler:))]
        fn continue_user_activity(
            &self,
            _app: &NSApplication,
            activity: &objc2_foundation::NSUserActivity,
            _restoration: &block2::DynBlock<dyn Fn(std::ptr::NonNull<AnyObject>)>,
        ) -> bool {
            match nsh_platform_apple::handoff::continued_url(activity)
                .or_else(|| nsh_platform_apple::handoff::web_link(activity))
            {
                Some(url) => {
                    url_scheme(url);
                    true
                }
                None => false,
            }
        }

        // A development host's app starts once the links it was launched
        // with came; a packaged app's started before `app.run()`.
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            LAUNCHED.set(true);
            start_pending();
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _app: &NSApplication) -> bool {
            false
        }

        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, app: &NSApplication) -> NSApplicationTerminateReply {
            if let Some(reply) = ask_quit(system_quit()) {
                return reply;
            }
            finish_running(app);
            answer_quit_event();
            // The caller owns process termination after run_app returns.
            NSApplicationTerminateReply::TerminateCancel
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, app: &NSApplication, visible: bool) -> bool {
            let running = RUNNING.with(|running| {
                running
                    .borrow()
                    .as_ref()
                    .map(|running| (running.window.clone(), running.view.surface().clone()))
            });
            let minimized = app.windows().iter().any(|window| window.isMiniaturized());
            match dock_reopen(
                running
                    .as_ref()
                    .is_some_and(|(_, surface)| surface.engine_running()),
                running.is_some(),
                visible || minimized,
                running
                    .as_ref()
                    .is_some_and(|(_, surface)| surface.main_window.shown.get()),
            ) {
                // The engine thread is gone. Restarting the process is what
                // opens a window; posting `reopen` into that thread does not.
                DockReopen::Restart => {
                    restart_app();
                    false
                }
                // The window already closed and the runner stopped, but this
                // process is still the one the Dock activates.
                DockReopen::Relaunch => {
                    RESTART.set(true);
                    finish_running(app);
                    false
                }
                DockReopen::Deliver { show_host } => {
                    let (window, surface) = running.expect("runner");
                    // AppKit reports no visible windows even when the app has
                    // retained a hidden window for its reopen listener.
                    if show_host
                        && !window.isVisible()
                        && surface.windows.try_borrow().is_ok_and(|windows| windows.is_empty())
                    {
                        window.makeKeyAndOrderFront(None);
                    }
                    surface.event(
                        nsh_core::ROOT_ID,
                        nsh_core::EventKind::Window,
                        nsh_core::EventPayload::Window(Box::new(
                            nsh_core::desktop::WindowEvent::Reopen,
                        )),
                    );
                    // AppKit's own answer to the click brings a minimized
                    // window back when no other is on screen. Without one it
                    // would ask for an untitled document, which no app here
                    // has.
                    minimized
                }
            }
        }

        // The Dock icon's menu the app set (`Menu.setDockMenu`), asked
        // each time it opens.
        #[unsafe(method_id(applicationDockMenu:))]
        fn dock_menu(&self, _app: &NSApplication) -> Option<Retained<NSMenu>> {
            crate::dock::menu()
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _notification: &NSNotification) {
            stop_running();
            // AppKit ends the process after this: `run_app` does not return.
            nsh_core::restart::run_at_exit();
        }
    }

    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowDidBecomeKey:))]
        fn window_did_become_key(&self, _notification: &NSNotification) {
            sync_running_active();
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, _notification: &NSNotification) {
            crate::pointer_lock::unlock_all();
            dispatch2::DispatchQueue::main().exec_async(move || {
                crate::popup::resign_key_unfocused();
                sync_running_active();
            });
        }

        // The user's close press: the app's `closeOnPress` says whether it
        // closes ([`crate::window`]), which closes it later.
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, window: &NSWindow) -> bool {
            let surface = RUNNING.with(|running| {
                running
                    .borrow()
                    .as_ref()
                    .filter(|running| &*running.window == window)
                    .map(|running| running.view.surface().clone())
            });
            match surface {
                Some(surface) => crate::window::main_should_close(&surface, window),
                None => true,
            }
        }

        // Before a zoom: the frame it returns to (`crate::window_state`).
        #[unsafe(method(windowShouldZoom:toFrame:))]
        fn should_zoom(&self, window: &NSWindow, _frame: NSRect) -> bool {
            let surface = RUNNING.with(|running| {
                running
                    .borrow()
                    .as_ref()
                    .filter(|running| &*running.window == window)
                    .map(|running| running.view.surface().clone())
            });
            if let Some(surface) = surface {
                crate::window_state::will_zoom(&surface.window, window);
            }
            true
        }

        // No notification says so: only the delegate hears that a full
        // screen transition failed (`crate::window_state`).
        #[unsafe(method(windowDidFailToEnterFullScreen:))]
        fn did_fail_to_enter_full_screen(&self, window: &NSWindow) {
            if let Some(surface) = running_surface(window) {
                crate::window_state::failed_to_enter_full_screen(
                    &surface,
                    crate::window_state::Target::Main,
                );
            }
        }

        #[unsafe(method(windowDidFailToExitFullScreen:))]
        fn did_fail_to_exit_full_screen(&self, window: &NSWindow) {
            if let Some(surface) = running_surface(window) {
                crate::window_state::failed_to_leave_full_screen(
                    &surface,
                    crate::window_state::Target::Main,
                );
            }
        }

        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            stop_running();
            // Leave AppKit's close callback before stopping its event loop,
            // including when the window closed while minimized.
            dispatch2::DispatchQueue::main().exec_async(|| {
                if let Some(mtm) = MainThreadMarker::new() {
                    finish_running(&NSApplication::sharedApplication(mtm));
                }
            });
        }
    }
);

/// Hands the quit Apple Event to `delegate`; `None` removes the handler.
fn handle_quit_events(delegate: Option<&Delegate>) {
    // `kCoreEventClass` and `kAEQuitApplication`.
    const CLASS: u32 = u32::from_be_bytes(*b"aevt");
    const QUIT: u32 = u32::from_be_bytes(*b"quit");
    // SAFETY: the shared manager does not retain its handler; run_window
    // removes the delegate before dropping it.
    unsafe {
        let events: *mut AnyObject =
            msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
        match delegate {
            Some(delegate) => {
                let _: () = msg_send![
                    events,
                    setEventHandler: delegate,
                    andSelector: sel!(handleQuitEvent:withReplyEvent:),
                    forEventClass: CLASS,
                    andEventID: QUIT
                ];
            }
            None => {
                let _: () =
                    msg_send![events, removeEventHandlerForEventClass: CLASS, andEventID: QUIT];
            }
        }
    }
}

/// Tells [`run_app_with_config`]'s caller whether any window of its surface has the keyboard.
pub(crate) fn sync_window_active(surface_key: u64) {
    RUNNING.with(|running| {
        if let Some(running) = &*running.borrow()
            && running.view.surface().key() == surface_key
        {
            update_running_active(running);
        }
    });
}

fn sync_running_active() {
    RUNNING.with(|running| {
        if let Some(running) = &*running.borrow() {
            update_running_active(running);
        }
    });
}

fn update_running_active(running: &Running) {
    let surface = running.view.surface();
    let active = crate::window::is_key(&running.window) || crate::window::has_key_window(surface);
    if !active {
        crate::text_input::disarm(surface);
    }
    if running.active.replace(active) != active {
        (running.on_active)(active);
    }
}

/// Runs `f` with the standalone runner's view on AppKit's main thread. May be
/// called from any thread; with no standalone runner `f` does not run.
pub fn with_running_view(f: impl FnOnce(&AppView) + Send + 'static) {
    dispatch2::DispatchQueue::main().exec_async(move || {
        let view = RUNNING.with(|running| running.borrow().as_ref().map(|r| r.view.clone()));
        if let Some(view) = view {
            f(&view);
        }
    });
}

/// The surface of the standalone app's main window, when it is `window`.
fn running_surface(window: &NSWindow) -> Option<Rc<Surface>> {
    RUNNING.with(|running| {
        running
            .borrow()
            .as_ref()
            .filter(|running| &*running.window == window)
            .map(|running| running.view.surface().clone())
    })
}

/// Closes the standalone app's main window (surface `key`'s) without
/// asking the app again: hidden with [`AppOptions::keep_alive_on_close`],
/// else closed, which ends the app. Whether the surface is that window's.
pub(crate) fn close_main_window(key: u64) -> bool {
    let target = RUNNING.with(|running| {
        running
            .borrow()
            .as_ref()
            .filter(|running| running.view.surface().key() == key)
            .map(|running| {
                (
                    running.window.clone(),
                    running.keep_alive_on_close,
                    running.view.surface().clone(),
                )
            })
    });
    let Some((window, keep_alive, surface)) = target else {
        return false;
    };
    if keep_alive {
        // Hidden, in full screen once it has left full screen.
        crate::window::hide(&surface, nsh_core::ROOT_ID, &window);
    } else {
        window.close();
    }
    true
}

/// Quits the standalone runner, including a retained hidden window.
/// Stops its engine and returns from [`run_app`]. May be called from any thread;
/// the request is dispatched to AppKit's main thread. With no standalone runner
/// this has no effect; embedded hosts own their application lifecycle.
/// With an intercepted system quit pending, runs the engine's cleanup
/// first, then approves AppKit's process termination instead of returning.
pub fn quit_app() {
    dispatch2::DispatchQueue::main().exec_async(|| {
        if RUNNING.with(|running| running.borrow().is_some())
            && let Some(mtm) = MainThreadMarker::new()
        {
            let app = NSApplication::sharedApplication(mtm);
            let system =
                RUNNING.with(|running| running.borrow_mut().as_mut().unwrap().quit_requests.take());
            // Stop the engine and flush storage before AppKit can exit
            // the process. Only a system request uses AppKit termination;
            // ordinary Quit still returns ownership to run_app's caller.
            if system {
                accepted_quit();
                // Keep AppKit's event loop running to finish termination.
                stop_running();
                app.replyToApplicationShouldTerminate(true);
            } else {
                finish_running(&app);
            }
        }
    });
}

/// Attempt a synchronous, ordinary quit for an embedding launcher that will relaunch
/// only after a clean exit. If an application owns asynchronous quit confirmation,
/// leave it running: that owner must coordinate the relaunch itself.
pub fn try_quit_for_relaunch(mtm: MainThreadMarker) -> bool {
    let can_quit = RUNNING.with(|state| {
        state.borrow().as_ref().is_some_and(|running| {
            !running.view.surface().chrome.asks_quit.get()
                && running.quit_requests.pending.is_none()
        })
    });
    if !can_quit {
        return false;
    }
    NSApplication::sharedApplication(mtm).terminate(None);
    RUNNING.with(|state| state.borrow().is_none())
}

/// Quits the standalone runner as [`quit_app`] does, and starts the app
/// again once this process has exited ([`nsh_core::restart`]). With no
/// standalone runner this has no effect.
pub(crate) fn restart_app() {
    dispatch2::DispatchQueue::main().exec_async(|| {
        if RUNNING.with(|running| running.borrow().is_some())
            && let Some(mtm) = MainThreadMarker::new()
        {
            RESTART.set(true);
            finish_running(&NSApplication::sharedApplication(mtm));
        }
    });
}

/// What a Dock click does. A click must open a window; it must not be posted
/// into an engine thread that is no longer reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DockReopen {
    /// The runner is up and the engine thread is gone. Quit, then start again.
    Restart,
    /// The runner already stopped, but this process is still the one the Dock
    /// activates. [`restart_app`] does nothing in that state.
    Relaunch,
    /// The engine is reading. Deliver `reopen`. Show the host window when
    /// nothing else is on screen and it has shown before: an app that opens its
    /// own windows never fills the host, so showing it would show an empty one.
    Deliver { show_host: bool },
}

/// `engine_alive`: the engine thread is still reading input.
/// `runner_alive`: the standalone runner is still installed.
/// `host_shown`: the host window has shown before.
/// A missing runner is decided first, so a dead engine is not told to restart
/// a runner that is already gone.
pub(crate) fn dock_reopen(
    engine_alive: bool,
    runner_alive: bool,
    any_window_visible: bool,
    host_shown: bool,
) -> DockReopen {
    if !runner_alive {
        DockReopen::Relaunch
    } else if !engine_alive {
        DockReopen::Restart
    } else {
        DockReopen::Deliver {
            show_host: !any_window_visible && host_shown,
        }
    }
}

/// The `nsh-engine` thread panicked, or was already gone when the last window
/// closed. Hop to the main thread and end the standalone process. A Dock click
/// then launches a new one. This does not restart by itself: a panic on the
/// first frame would loop. Safe to call from the engine thread; it does not
/// join that thread.
pub(crate) fn engine_thread_lost() {
    dispatch2::DispatchQueue::main().exec_async(engine_thread_lost_on_main);
}

fn engine_thread_lost_on_main() {
    if RUNNING.with(|running| running.borrow().is_none()) {
        return;
    }
    if let Some(mtm) = MainThreadMarker::new() {
        finish_running(&NSApplication::sharedApplication(mtm));
    }
}

/// Reports a standalone quit request without waiting for the engine.
/// System requests keep AppKit's termination pending until answered.
fn ask_quit(system: bool) -> Option<NSApplicationTerminateReply> {
    QUIT_SENDER.set(quit_sender());
    let request = RUNNING.with(|running| {
        let mut running = running.borrow_mut();
        let running = running.as_mut()?;
        let surface = running.view.surface();
        if !surface.chrome.asks_quit.get() || (system && !running.quit_options.system) {
            return None;
        }
        let extended = running.quit_options.system || running.quit_options.main_window_close;
        let notify = !extended || running.quit_requests.request(system);
        Some((surface.clone(), notify, running.quit_requests.serial))
    });
    let (surface, notify, serial) = request?;
    if notify {
        crate::chrome::ask_quit(&surface);
    }
    if system {
        // AppKit gives logout two minutes. Explicitly cancel before that
        // deadline rather than leaving our pending state behind.
        let key = surface.key();
        crate::surface::after(110_000, move || {
            let expired = RUNNING.with(|running| {
                running.borrow().as_ref().is_some_and(|running| {
                    running.view.surface().key() == key
                        && running.quit_requests.serial == serial
                        && running.quit_requests.pending == Some(true)
                })
            });
            if expired {
                cancel_quit_request(key);
            }
        });
        Some(NSApplicationTerminateReply::TerminateLater)
    } else {
        Some(NSApplicationTerminateReply::TerminateCancel)
    }
}

/// The main close uses either the window's guard or the shared quit
/// confirmation, never both. A retained window still hides on close.
pub(crate) fn ask_main_window_quit(key: u64, close_on_press: bool) -> bool {
    let ask = RUNNING.with(|running| {
        running.borrow().as_ref().is_some_and(|running| {
            running.view.surface().key() == key
                && close_on_press
                && !running.keep_alive_on_close
                && running.quit_options.main_window_close
        })
    });
    ask && ask_quit(false).is_some()
}

/// Configures only the standalone runner owning this surface.
pub(crate) fn set_quit_request_options(key: u64, options: QuitRequestOptions) {
    RUNNING.with(|running| {
        if let Some(running) = running.borrow_mut().as_mut()
            && running.view.surface().key() == key
        {
            running.quit_options = options;
        }
    });
    cancel_quit_request(key);
}

/// Identifies the confirmation a deferred listener removal may cancel.
pub(crate) fn pending_quit_request(key: u64) -> Option<u64> {
    RUNNING.with(|running| {
        let running = running.borrow();
        let running = running.as_ref()?;
        (running.view.surface().key() == key && running.quit_requests.pending.is_some())
            .then_some(running.quit_requests.serial)
    })
}

/// Resolves AppKit's pending request outside a mount or delegate callback.
pub(crate) fn cancel_quit_request(key: u64) {
    let system = RUNNING.with(|running| {
        let mut running = running.borrow_mut();
        running.as_mut().is_some_and(|running| {
            if running.view.surface().key() != key {
                return false;
            }
            QUIT_SENDER.set(None);
            running.quit_requests.take()
        })
    });
    if system {
        dispatch2::DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().unwrap();
            NSApplication::sharedApplication(mtm).replyToApplicationShouldTerminate(false);
        });
    }
}

/// Whether the quit AppKit asks about is the system's: logging out,
/// restarting or shutting down send the app a quit Apple event with a
/// reason (`keyAEQuitReason`); the Quit item, Command-Q and the Dock's
/// Quit carry none.
fn system_quit() -> bool {
    /// `keyAEQuitReason`, `'why?'`.
    const QUIT_REASON: u32 = u32::from_be_bytes(*b"why?");
    let Some(event) = NSAppleEventManager::sharedAppleEventManager().currentAppleEvent() else {
        return false;
    };
    // SAFETY: an `NSAppleEventDescriptor`'s attribute, nil when absent.
    let reason: Option<Retained<AnyObject>> =
        unsafe { msg_send![&event, attributeDescriptorForKeyword: QUIT_REASON] };
    reason.is_some()
}

type ExternalQuitHandler = Box<dyn FnOnce(i32)>;

thread_local! {
    static QUIT_SENDER: Cell<Option<i32>> = const { Cell::new(None) };
    static EXTERNAL_QUIT: RefCell<Option<ExternalQuitHandler>> = const { RefCell::new(None) };
}

/// Called on the main thread when the runner accepts an external quit Apple event.
/// A deferred confirmation preserves the sender; cancelling it discards the sender.
pub fn on_external_quit(_mtm: MainThreadMarker, handler: impl FnOnce(i32) + 'static) {
    QUIT_SENDER.set(None);
    EXTERNAL_QUIT.with(|slot| slot.replace(Some(Box::new(handler))));
}

fn accepted_quit() {
    if let Some(sender) = QUIT_SENDER.take()
        && let Some(handler) = EXTERNAL_QUIT.with(|slot| slot.take())
    {
        handler(sender);
    }
}

fn quit_sender() -> Option<i32> {
    let class = AnyClass::get(c"NSAppleEventManager")?;
    // SAFETY: Foundation provides the current event during synchronous dispatch.
    // keySenderPIDAttr is a read-only SInt32 populated by the Apple event manager.
    unsafe {
        let manager: Retained<AnyObject> = msg_send![class, sharedAppleEventManager];
        let event: Option<Retained<AnyObject>> = msg_send![&manager, currentAppleEvent];
        let event = event?;
        let id: u32 = msg_send![&event, eventID];
        if id != u32::from_be_bytes(*b"quit") {
            return None;
        }
        let pid: Option<Retained<AnyObject>> =
            msg_send![&event, attributeDescriptorForKeyword: u32::from_be_bytes(*b"spid")];
        pid.map(|pid| msg_send![&pid, int32Value])
    }
}

/// Tells the sender of the quit Apple event AppKit is handling, if one
/// asked, that the app quits. For our `TerminateCancel` AppKit would
/// answer `userCanceledErr`, which stops a logout, restart or shutdown.
fn answer_quit_event() {
    let manager = NSAppleEventManager::sharedAppleEventManager();
    let event = manager.suspendCurrentAppleEvent();
    if !event.is_null() {
        // Resuming sends the reply, which holds no error yet.
        // SAFETY: the id the manager just returned, used once.
        unsafe { manager.resumeWithSuspensionID(event) };
    }
}

/// Ends the standalone event loop, returning process ownership to its caller.
fn finish_running(app: &NSApplication) {
    accepted_quit();
    let window = RUNNING.with(|running| {
        running
            .borrow()
            .as_ref()
            .map(|running| running.window.clone())
    });
    if let Some(window) = window {
        // Quit has no window-close callback yet. Close without re-entering
        // this delegate, and keep the window alive until close returns.
        window.setDelegate(None);
        window.close();
    }
    stop_running();
    // `stop:` in a modal loop ends that loop, not the app's. With an alert
    // shown on its own (`system::run_alone`; the app stopping told it to
    // stop), the app's loop is stopped once that one is over: from the
    // default mode, which a modal loop does not run.
    if app.modalWindow().is_some() {
        let block = block2::RcBlock::new(|| {
            if let Some(mtm) = MainThreadMarker::new() {
                stop_event_loop(&NSApplication::sharedApplication(mtm));
            }
        });
        // SAFETY: an immutable constant of Foundation.
        let modes = NSArray::from_slice(&[unsafe { objc2_foundation::NSDefaultRunLoopMode }]);
        // SAFETY: the block runs on the main thread, where it was made.
        unsafe { objc2_foundation::NSRunLoop::mainRunLoop().performInModes_block(&modes, &block) };
        return;
    }
    stop_event_loop(app);
}

/// Stops the app's event loop ([`run_app`]'s `run`). `stop:` takes effect
/// after the next event. A close can arrive through a dispatch block rather
/// than an AppKit event, so nextEventMatchingMask is woken explicitly
/// instead of waiting for the user to move the mouse.
fn stop_event_loop(app: &NSApplication) {
    app.stop(None);
    crate::system::wake(app);
}

/// Stops the standalone app's engine (its window closes).
fn stop_running() {
    if let Some(running) = RUNNING.with(|r| r.borrow_mut().take()) {
        if running.active.replace(false) {
            (running.on_active)(false);
        }
        if running.quit_requests.pending == Some(true) {
            NSApplication::sharedApplication(running.view.surface().mtm)
                .replyToApplicationShouldTerminate(false);
        }
        running.view.stop();
        drop(running.window);
    }
}

/// Makes the image file `path` the application's icon ([`AppOptions::icon`]);
/// one that does not load leaves the icon it has, with a warning.
fn set_app_icon(app: &NSApplication, path: &std::path::Path) {
    use objc2::AnyThread as _;
    let Some(image) = objc2_app_kit::NSImage::initWithContentsOfFile(
        objc2_app_kit::NSImage::alloc(),
        &NSString::from_str(&path.to_string_lossy()),
    ) else {
        log::warn!("the app's icon {} is not an image", path.display());
        return;
    };
    // SAFETY: the setter is unsafe only because it might not take `None`;
    // this passes an image.
    unsafe { app.setApplicationIconImage(Some(&image)) };
}

/// Names the app `name` in the menu bar, which shows the bundle's name
/// as the app menu's title: an executable without a bundle (the
/// development host) would show its file's name. Before the app finishes
/// launching.
fn name_app(name: &str) {
    use objc2::ClassType;
    use objc2_foundation::{NSBundle, NSMutableDictionary};
    let Some(info) = NSBundle::mainBundle().infoDictionary() else {
        return;
    };
    let name = NSString::from_str(name);
    // A bundle's dictionary is mutable in practice; the dictionary of an
    // executable without one too.
    // SAFETY: `isKindOfClass:` takes any class; `setObject:forKey:` is
    // sent only to a mutable dictionary, with a string key and value.
    unsafe {
        let mutable: bool =
            msg_send![&*info, isKindOfClass: NSMutableDictionary::<NSString, NSString>::class()];
        if mutable {
            let _: () = msg_send![&*info, setObject: &*name, forKey: objc2_foundation::ns_string!("CFBundleName")];
        }
    }
}

/// Runs `source` in a window until it is closed. Must be called on the
/// main thread. By default closing the window stops the engine and returns;
/// `keep_alive_on_close` retains the same engine until Quit or [`quit_app`].
/// The caller can finish cleanup or restart after this function returns.
pub fn run_app(source: AppSource, mut options: AppOptions) -> std::process::ExitCode {
    options.notifications = true;
    run_window(Start::Source(Box::new(source)), options, |_| {})
}

/// [`run_app`] for an engine the embedding app configured
/// ([`AppView::load_with_config`]). `on_active` hears, on the main thread,
/// whether the window has the keyboard, from when it opens until it closes.
pub fn run_app_with_config(
    config: EngineConfig,
    options: AppOptions,
    on_active: impl Fn(bool) + 'static,
) -> std::process::ExitCode {
    run_window(Start::Config(Box::new(config)), options, on_active)
}

enum Start {
    Source(Box<AppSource>),
    Config(Box<EngineConfig>),
}

enum Loaded {
    App(Box<App>),
    Config(Box<EngineConfig>),
    #[cfg(feature = "dev")]
    DevServer(String),
}

fn run_window(
    start: Start,
    mut options: AppOptions,
    on_active: impl Fn(bool) + 'static,
) -> std::process::ExitCode {
    options.notifications = true;
    options.handoff |= nsh_platform_apple::handoff::declared();
    let mtm = MainThreadMarker::new().expect("run_app must be called on the main thread");
    if options.headless {
        options.background = true;
        nsh_platform_apple::headless::enable(mtm);
    }
    crate::window::note_launch();
    let app = NSApplication::sharedApplication(mtm);
    let policy = activation_policy(&options);
    app.setActivationPolicy(policy);
    crate::window::set_activation_policy(policy);
    if let Some(icon) = &options.icon {
        set_app_icon(&app, icon);
    }
    name_app(&options.title);
    crate::chrome::set_app_name(&options.title);
    crate::text::register_services(&app);
    let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(mtm), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // A later run finds the app launched already.
    handle_quit_events(Some(&delegate));

    // nsh.json `window`: known before the window is made, so its first
    // frame has it. A dev server's app comes later (its window options with it).
    let dev_host = matches!(&start, Start::Source(source) if source.is_dev_server());
    if dev_host && nsh_platform_apple::headless::is_enabled() {
        nsh_platform_apple::headless::quit_with_parent();
    }
    let loaded = match start {
        Start::Source(source) => match *source {
            AppSource::Rust(root) => Loaded::App(Box::new(App::Rust(root))),
            AppSource::Bundle(bundle) => Loaded::App(Box::new(App::Js(bundle))),
            #[cfg(feature = "dev")]
            AppSource::DevServer(url) => Loaded::DevServer(url),
        },
        Start::Config(config) => Loaded::Config(config),
    };
    let loaded_app = match &loaded {
        Loaded::App(app) => Some(app.as_ref()),
        Loaded::Config(config) => Some(&config.app),
        #[cfg(feature = "dev")]
        Loaded::DevServer(_) => None,
    };
    let mut launch = loaded_app
        .and_then(App::main_window)
        .cloned()
        .unwrap_or_default();
    if options.transparent {
        launch.attributes.transparent.get_or_insert(true);
    }
    // With `restoreBounds`, where it was last (the engine keeps it in the
    // app's storage as the window changes), fitted on the displays there
    // are now.
    let kept = match &loaded {
        Loaded::App(app) if launch.restore_bounds => EngineConfig {
            support_dir: nsh_engine::support_dir(),
            data_dir: options.data_dir.clone(),
            storage: options.storage.clone(),
            ..EngineConfig::new((**app).clone())
        }
        .main_window_placement(&crate::window_state::displays(mtm)),
        Loaded::Config(config) if launch.restore_bounds => {
            config.main_window_placement(&crate::window_state::displays(mtm))
        }
        _ => None,
    };
    let size = launch.default_size.map_or(
        NSSize::new(options.size.0 as f64, options.size.1 as f64),
        |s| {
            NSSize::new(
                f64::from(s.width.0.max(1.0)),
                f64::from(s.height.0.max(1.0)),
            )
        },
    );
    // A development host's window waits for its app, which brings the
    // window's options (`dev_app_came`).
    let held = match &loaded {
        #[cfg(feature = "dev")]
        Loaded::DevServer(_) => true,
        _ => false,
    };
    // The host never shows: the app opens the windows it declares.
    let shown = !held && launch.visible_at_launch();
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), size);
    // An unshown host window starts borderless and deferred so AppKit does not
    // build `NSThemeFrame` / Liquid Glass titlebar chrome or a WindowServer
    // backing for a window that never shows; `ensure_main_chrome` upgrades it
    // if anything ever shows or configures its chrome.
    let style = if shown {
        NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable
    } else {
        NSWindowStyleMask::Borderless
    };
    let window = crate::window::new_window(
        mtm,
        frame,
        style,
        true,
        options.keep_size,
        options.background,
        !shown,
    );
    // SAFETY: the window is kept in `RUNNING` until it closes.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str(&options.title));
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    let view = AppView::new(mtm, options.clone());
    view.surface().standalone.set(true);
    {
        let mut env = view.surface().environment.get();
        env.media_session = true;
        view.surface().environment.set(env);
    }
    // The application takes the app's appearance from its launch on.
    crate::system::apply_appearance(view.surface());
    if !shown {
        view.surface().main_window.deferred_chrome.set(true);
    }
    // The standalone window's attributes own its live transparency state;
    // the surface-only flag remains for embedded AppViews.
    view.surface().transparent.set(false);
    window.setContentView(Some(&view.view()));
    // Nothing is focused until the user or the app focuses it: the root
    // holds the keyboard, so becoming key never lets AppKit pick the first
    // key view (a field, its text selected).
    window.setInitialFirstResponder(Some(view.surface().root.ns()));
    crate::window::launch_main(view.surface(), &window, &launch, kept);
    if kept.is_none()
        && launch.display.is_none()
        && launch.default_position.is_none()
        && let Some(display) = options.display
    {
        center_on_display(&window, display);
    }
    if let Some((width, height)) = options.min_size {
        window.setContentMinSize(NSSize::new(width as f64, height as f64));
    }
    if let Some(name) = &options.frame_autosave_name {
        let name = NSString::from_str(name);
        window.setFrameUsingName(&name);
        window.setFrameAutosaveName(&name);
    }
    // A packaged app starts before `app.run()`, so its engine boots while
    // `NSApplication` finishes launching (#7342). The link or file that
    // launched it comes during that (`application:openURLs:`), after the
    // app's code ran, and reaches it like one opened while it runs, as on
    // iOS. A development host starts once launching finished
    // (`start_pending`).
    PENDING.with(|p| *p.borrow_mut() = Some(loaded));
    if shown {
        show_launched(&window, view.surface(), options.background);
    }
    let initial_active = window.isKeyWindow();
    on_active(initial_active);
    let view_surface = view.surface().clone();
    RUNNING.with(|r| {
        *r.borrow_mut() = Some(Running {
            window,
            view,
            keep_alive_on_close: options.keep_alive_on_close,
            active: Cell::new(initial_active),
            on_active: Box::new(on_active),
            quit_options: QuitRequestOptions::default(),
            quit_requests: QuitRequests::default(),
            #[cfg(feature = "dev")]
            background: options.background,
            #[cfg(feature = "dev")]
            held: Cell::new(held),
        })
    });
    // The mode it opens in, once it shows.
    crate::window::launched_main(
        &view_surface,
        kept.map(|p| p.mode).or(launch.default_mode),
        shown,
    );
    if !dev_host {
        start_pending();
    }
    crate::chrome::show_standard_menu(&view_surface);
    app.run();
    stop_running();
    handle_quit_events(None);
    app.setDelegate(None);
    drop(delegate);
    // The new process waits for this one to exit, so the caller's cleanup
    // after `run_app` returns still comes first.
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
    std::process::ExitCode::SUCCESS
}

/// Centers `window` on `display` (its visible part: below the menu bar,
/// beside the Dock), its title bar on it when the window is taller; leaves
/// it where it is when there is no such display.
fn center_on_display(window: &NSWindow, display: WindowDisplay) {
    let screens = NSScreen::screens(MainThreadMarker::from(window));
    let index = match display {
        WindowDisplay::Index(index) => index,
        WindowDisplay::Secondary => {
            let frames: Vec<NSRect> = screens.iter().map(|s| s.frame()).collect();
            match secondary(&frames) {
                Some(index) => index,
                None => return,
            }
        }
    };
    if index >= screens.count() {
        log::warn!(
            "there is no display {} ({} connected): the window opens on the main one",
            index + 1,
            screens.count()
        );
        return;
    }
    let area = screens.objectAtIndex(index).visibleFrame();
    let size = window.frame().size;
    let x = area.origin.x + ((area.size.width - size.width) / 2.0).max(0.0);
    // From the bottom: a window taller than the area keeps its top (the
    // title bar) inside it, as AppKit keeps it when it shows the window.
    let y = area.origin.y + area.size.height - size.height;
    let y = y - ((area.size.height - size.height) / 2.0).max(0.0);
    window.setFrameOrigin(NSPoint::new(x, y));
}

/// The first of the displays (their frames, the primary display's first)
/// besides the primary one that does not mirror it: a mirror shows the
/// same part of the desktop, so its frame is the primary's.
fn secondary(frames: &[NSRect]) -> Option<usize> {
    let primary = frames.first()?;
    frames.iter().position(|f| f != primary)
}

#[cfg(test)]
mod tests {
    use objc2_app_kit::NSApplicationActivationPolicy;
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    use super::{ActivationPolicy, AppOptions, AppSource, Bundle, activation_policy, secondary};

    /// The app's policy, unless it runs in the background, which never
    /// activates it.
    #[test]
    fn the_activation_policy_is_the_apps_unless_it_runs_in_the_background() {
        let options = |background, activation_policy| AppOptions {
            background,
            activation_policy,
            ..AppOptions::default()
        };
        assert_eq!(
            activation_policy(&AppOptions::default()),
            NSApplicationActivationPolicy::Regular
        );
        assert_eq!(
            activation_policy(&options(false, ActivationPolicy::Accessory)),
            NSApplicationActivationPolicy::Accessory
        );
        for policy in [ActivationPolicy::Regular, ActivationPolicy::Accessory] {
            assert_eq!(
                activation_policy(&options(true, policy)),
                NSApplicationActivationPolicy::Prohibited
            );
        }
    }

    fn frame(x: f64, y: f64, w: f64, h: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
    }

    /// A secondary display is the first that is not the primary one or a
    /// mirror of it; one display alone has none.
    #[test]
    fn the_secondary_display_skips_the_primary_and_its_mirrors() {
        let primary = frame(0.0, 0.0, 3008.0, 1692.0);
        let built_in = frame(3008.0, 0.0, 1800.0, 1169.0);
        assert_eq!(secondary(&[primary]), None);
        assert_eq!(secondary(&[]), None);
        assert_eq!(secondary(&[primary, built_in]), Some(1));
        assert_eq!(secondary(&[primary, primary, built_in]), Some(2));
        assert_eq!(secondary(&[primary, primary]), None);
    }

    /// A Dock click with no engine must not be delivered as `reopen`. A runner
    /// that already stopped is relaunched; a live engine with nothing visible
    /// shows the host window, but only one that has shown before.
    #[test]
    fn dock_reopen_restarts_a_dead_engine_and_shows_a_hidden_host() {
        use super::{DockReopen, dock_reopen};

        for host_shown in [false, true] {
            for visible in [false, true] {
                assert_eq!(
                    dock_reopen(false, false, visible, host_shown),
                    DockReopen::Relaunch
                );
                assert_eq!(
                    dock_reopen(false, true, visible, host_shown),
                    DockReopen::Restart
                );
                assert_eq!(
                    dock_reopen(true, true, visible, host_shown),
                    DockReopen::Deliver {
                        show_host: !visible && host_shown
                    }
                );
            }
        }
        // The app's own window is closed or minimized: the empty host stays hidden.
        assert_eq!(
            dock_reopen(true, true, false, false),
            DockReopen::Deliver { show_host: false }
        );
    }

    #[test]
    fn only_dev_server_sources_count_as_dev_hosts() {
        assert!(!AppSource::Bundle(Bundle::source(String::new())).is_dev_server());
        #[cfg(feature = "dev")]
        assert!(AppSource::DevServer("ws://127.0.0.1:0/ws".into()).is_dev_server());
    }
}
