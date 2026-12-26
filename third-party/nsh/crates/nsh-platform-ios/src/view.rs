//! [`AppView`]: a view that runs a nsh app, for standalone apps and for
//! embedding in existing ones.

use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use nsh_engine::{App, AppError, AppErrorKind, Bundle, Root};
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_core_foundation::CGRect;
use objc2_ui_kit::{UIView, UIViewAutoresizing};

use crate::surface::{Surface, SurfaceOptions};

/// A UIKit view running a nsh app.
///
/// Add [`AppView::view`] to any hierarchy, then [`AppView::run`] a Rust
/// app's root component or [`AppView::load`] a JS bundle (or, in
/// development builds, [`AppView::connect_dev_server`]). Loading again
/// replaces the running app. Dropping the `AppView` stops the app.
pub struct AppView {
    inner: Rc<Inner>,
}

pub(crate) struct Inner {
    /// Hosts the surface and, in development, overlays above it.
    pub(crate) container: Retained<UIView>,
    state: RefCell<State>,
}

/// Receives the app's errors as text.
type ErrorHandler = Rc<dyn Fn(&str)>;
/// Receives the app's errors with their parts.
type AppErrorHandler = Rc<dyn Fn(&AppError)>;

struct State {
    surface: Option<Surface>,
    options: SurfaceOptions,
    /// The embedding app's locale and text size.
    host: nsh_engine::HostEnvironment,
    /// The embedding app's theme overrides.
    host_tokens: Option<nsh_engine::Tokens>,
    /// Font files the embedding app registers.
    fonts: Vec<Vec<u8>>,
    on_error: Option<ErrorHandler>,
    on_app_error: Option<AppErrorHandler>,
    /// URLs opened ([`AppView::open_url`]) before any app was loaded.
    urls: Vec<String>,
    #[cfg(feature = "dev")]
    dev: Option<crate::dev::DevSession>,
    /// A test session's model of the app, for every surface from now on.
    #[cfg(feature = "dev")]
    test_model: Option<std::sync::Arc<nsh_testing::agent::Model>>,
}

impl AppView {
    /// Creates an empty view; it resizes with its superview.
    pub fn new(mtm: MainThreadMarker, frame: CGRect, options: SurfaceOptions) -> AppView {
        let container = UIView::initWithFrame(UIView::alloc(mtm), frame);
        container.setAutoresizingMask(
            UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
        );
        crate::register_app_components(&options.components);
        AppView {
            inner: Rc::new(Inner {
                container,
                state: RefCell::new(State {
                    surface: None,
                    options,
                    host: nsh_engine::HostEnvironment::default(),
                    host_tokens: None,
                    fonts: Vec::new(),
                    on_error: None,
                    on_app_error: None,
                    urls: Vec::new(),
                    #[cfg(feature = "dev")]
                    dev: None,
                    #[cfg(feature = "dev")]
                    test_model: None,
                }),
            }),
        }
    }

    /// The view to add to a hierarchy.
    pub fn view(&self) -> &UIView {
        &self.inner.container
    }

    /// Runs `bundle`, replacing the running app (its state is reset).
    pub fn load(&self, bundle: Bundle) {
        Inner::load(&self.inner, App::Js(bundle));
    }

    /// Runs a Rust app: its root component (`Root::of::<App>()`), replacing
    /// the running app.
    pub fn run(&self, root: Root) {
        Inner::load(&self.inner, App::Rust(root));
    }

    /// Hands `url`, a link the system opened the standalone app with, to
    /// the running app (`UrlScheme`).
    pub(crate) fn url_scheme(&self, url: String) {
        self.inner.url_scheme(url);
    }

    /// Sets where `asset:/…` files (images, fonts) are read from. A change
    /// applies from the next [`AppView::load`].
    pub fn set_asset_base(&self, base: Option<crate::AssetBase>) {
        let mut state = self.inner.state.borrow_mut();
        let changed = match (&state.options.asset_base, &base) {
            (None, None) => false,
            (Some(crate::AssetBase::Http(a)), Some(crate::AssetBase::Http(b))) => a != b,
            (Some(crate::AssetBase::Directory(a)), Some(crate::AssetBase::Directory(b))) => a != b,
            _ => true,
        };
        if changed {
            state.options.asset_base = base;
            // The next load starts a surface with the new location.
            if let Some(old) = state.surface.take() {
                old.view().removeFromSuperview();
            }
        }
    }

    /// What the apps this view loads are granted at most (`None`: what each
    /// app declares). Applies from the next [`AppView::load`].
    pub fn set_granted_capabilities(&self, granted: Option<nsh_engine::Capabilities>) {
        self.reconfigure(|options| options.granted = granted);
    }

    /// Registers native component `name` (`nativeComponent(name, ...)` in
    /// JS): `factory` makes one for every element. Applies to elements
    /// created from now on.
    pub fn register_component(&self, name: &str, factory: crate::ComponentFactory) {
        self.inner
            .state
            .borrow()
            .options
            .components
            .register(name, factory);
    }

    /// Watches the app's `<Scroll>` whose `nativeID` is `native_id`, for native
    /// UI of the host that follows or drives the app's scrolling in the frame
    /// of the scroll, without JS (a sheet under the content, say): `watcher`
    /// gets a [`crate::ScrollHandle`] when the scroll view is there. With
    /// several of the same `nativeID`, the newest one is watched. One watcher
    /// per `nativeID`; `None` stops watching. On the main thread.
    pub fn watch_scroll(
        &self,
        native_id: &str,
        watcher: Option<std::rc::Rc<dyn crate::ScrollWatcher>>,
    ) {
        let watchers = self.inner.state.borrow().options.scroll_watchers.clone();
        watchers.watch(native_id, watcher);
    }

    /// Hands `url`, one of the embedding app's URLs, to the running app as
    /// the system opening it would (`UrlScheme.on("open")`, `nsh`); before an
    /// app runs, the next one loaded gets it. On the main thread.
    pub fn open_url(&self, url: &str) {
        self.inner.url_scheme(url.to_owned());
    }

    /// The channel with the apps this view runs (`nsh/host`): their
    /// launch parameters ([`nsh_engine::HostChannel::set_params`], read when
    /// an app starts), events to them ([`nsh_engine::HostChannel::send`])
    /// and handlers of their calls and posts
    /// ([`nsh_engine::HostChannel::handle`], run on the engine thread). One
    /// channel for every app the view loads.
    pub fn host(&self) -> nsh_engine::HostChannel {
        self.inner.state.borrow().options.host.clone()
    }

    /// The VM limits of the apps this view loads. Applies from the next
    /// [`AppView::load`].
    pub fn set_limits(&self, limits: nsh_engine::Limits) {
        self.inner.set_limits(limits);
    }

    /// Whether scroll views make the views of their content only near
    /// their viewport (true, the default), or all of it (false). Turned
    /// off, what is not made yet is made in the next frames, e.g. to draw a
    /// whole scroll view into an image; turned on again, what is far away
    /// is given up. Applies to the running app and the apps loaded next.
    pub fn set_content_culling(&self, enabled: bool) {
        let mut state = self.inner.state.borrow_mut();
        state.options.content_culling = enabled;
        if let Some(surface) = &state.surface {
            surface.set_content_culling(enabled);
        }
    }

    /// Gives the address of the apps this view loads (`UrlScheme.setUrl`)
    /// to the system as the current `NSUserActivity` (Handoff;
    /// [`SurfaceOptions::handoff`]). Applies from the next [`AppView::load`]:
    /// a change removes the running app, as [`AppView::set_limits`] does.
    pub fn set_handoff(&self, handoff: bool) {
        if self.inner.state.borrow().options.handoff != handoff {
            self.reconfigure(|options| options.handoff = handoff);
        }
    }

    /// Where the apps this view loads keep their caches (the images they
    /// downloaded) and how much each keeps ([`SurfaceOptions::cache`]). A
    /// change applies from the next [`AppView::load`].
    pub fn set_cache(&self, cache: nsh_engine::CacheOptions) {
        if self.inner.state.borrow().options.cache != cache {
            self.reconfigure(|options| options.cache = cache);
        }
    }

    /// Where the apps this view loads keep their data
    /// ([`SurfaceOptions::support_dir`]).
    #[cfg(feature = "embed")]
    pub(crate) fn support_dir(&self) -> Option<std::path::PathBuf> {
        self.inner.state.borrow().options.support_dir.clone()
    }

    /// The directory the storage (`nsh/storage`) of the apps this view loads
    /// is kept in (`storage.json` in it), overriding each app's own in
    /// [`SurfaceOptions::support_dir`] (`None`: theirs). A change applies from
    /// the next [`AppView::load`].
    pub fn set_storage_directory(&self, dir: Option<std::path::PathBuf>) {
        if self.inner.state.borrow().options.storage != dir {
            self.reconfigure(|options| options.storage = dir);
        }
    }

    /// The embedding app's appearance, which stands in for the system's:
    /// [`Appearance::Light`] or [`Appearance::Dark`] (the host's own light
    /// or dark mode), or [`Appearance::System`] to follow the system's
    /// again, at once and for every app loaded later. An appearance the app
    /// sets itself (`nsh.json` `"appearance"`, `setColorScheme`) still wins,
    /// as it does over the system's.
    ///
    /// [`Appearance::Light`]: nsh_core::platform::Appearance::Light
    /// [`Appearance::Dark`]: nsh_core::platform::Appearance::Dark
    /// [`Appearance::System`]: nsh_core::platform::Appearance::System
    pub fn set_appearance(&self, appearance: nsh_core::platform::Appearance) {
        crate::system::set_host_appearance(appearance, &self.inner.container);
        if let Some(surface) = &self.inner.state.borrow().surface {
            surface.host_appearance_changed();
        }
    }

    /// The embedding app's locale, which stands in for the user's: what
    /// `Intl` formats for by default and what `locale()` (`nsh/device`) and
    /// Rust components' `locale()` read, at once and for every app loaded
    /// later. `None` follows the system's again.
    pub fn set_locale(&self, locale: Option<nsh_engine::Locale>) {
        self.set_host(|host| host.locale = locale);
    }

    /// The embedding app's text size relative to the default (1.0), which
    /// stands in for Dynamic Type's: every text that allows font scaling is
    /// laid out again at it, and `fontScale()` reads it, at once and for
    /// every app loaded later. Lengths stay as they are (spacing, sizes,
    /// radii): boxes sized by their text grow with it. `None` follows the
    /// system's again.
    pub fn set_font_scale(&self, scale: Option<f32>) {
        self.set_host(|host| host.font_scale = scale);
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
        self.set_host(|host| host.ui_scale = Some(scale));
    }

    /// The embedding app's theme overrides: a theme file of shadcn/ui's
    /// (`{ "cssVars": { "theme": { … }, "light": { … }, "dark": { … } } }`,
    /// values as CSS writes them, as `nsh.json`'s `"theme"`), whose
    /// tokens win over the app's of the same names, light and dark, while
    /// the app's others stay (a brand's `primary` and `radius`). Classes
    /// naming them (`bg-primary`) are resolved again at once, and every
    /// app loaded later starts with them. `None` gives the app its own
    /// theme back. Fails, changing nothing, on a file that does not parse.
    pub fn set_theme_overrides(&self, json: Option<&str>) -> Result<(), nsh_base::ThemeError> {
        let tokens = json.map(nsh_base::theme_overrides).transpose()?;
        let mut state = self.inner.state.borrow_mut();
        state.host_tokens = tokens;
        if let Some(surface) = &state.surface {
            surface.set_host_tokens(state.host_tokens.clone());
        }
        Ok(())
    }

    /// Registers a font file (TrueType, OpenType, WOFF or WOFF2) the host
    /// ships, so every app this view loads can name its family in
    /// `fontFamily` without bundling the file. A font registered before a
    /// load is in that app's first frame; one registered while an app runs
    /// is used from the next layout. Fails, registering nothing, when
    /// `data` is not a font; a file registered again is kept once.
    pub fn register_font(&self, data: &[u8]) -> Result<(), String> {
        nsh_core::font_family(data)?;
        let mut state = self.inner.state.borrow_mut();
        if !nsh_core::keep_font(&mut state.fonts, data) {
            return Ok(());
        }
        if let Some(surface) = &state.surface {
            surface.add_font(data.to_vec());
        }
        Ok(())
    }

    fn set_host(&self, change: impl FnOnce(&mut nsh_engine::HostEnvironment)) {
        let mut state = self.inner.state.borrow_mut();
        change(&mut state.host);
        if let Some(surface) = &state.surface {
            surface.set_host_environment(state.host);
        }
    }

    fn reconfigure(&self, change: impl FnOnce(&mut SurfaceOptions)) {
        self.inner.reconfigure(change);
    }

    /// Receives the app's errors as text (the bundle failed to load, an
    /// uncaught JS exception, which the app outlives, a stopped VM) on the
    /// main thread. They are always logged; development builds also show
    /// them over the app. [`AppView::on_app_error`] tells them apart.
    pub fn set_error_handler(&self, handler: impl Fn(&str) + 'static) {
        self.inner.state.borrow_mut().on_error = Some(Rc::new(handler));
    }

    /// Receives the app's errors with their parts on the main thread: what
    /// went wrong ([`AppError::kind`]; [`AppError::is_fatal`] when the app
    /// cannot go on, where a host falls back to another build), the message
    /// and the stack. A handler of [`AppView::set_error_handler`] hears the
    /// same errors, first. The handler may load another app in this view.
    pub fn on_app_error(&self, handler: impl Fn(&AppError) + 'static) {
        self.inner.state.borrow_mut().on_app_error = Some(Rc::new(handler));
    }

    /// Loads bundles from a `nsh dev` server (`ws://host:port/ws`) and
    /// reloads on every rebuild; build and runtime errors show over the app.
    #[cfg(feature = "dev")]
    pub fn connect_dev_server(&self, url: String) {
        // `ws://host:port/ws` -> assets at `http://host:port/assets/`.
        if let Some(rest) = url.strip_prefix("ws://")
            && let Some((host, _)) = rest.split_once('/')
        {
            self.inner.state.borrow_mut().options.asset_base =
                Some(crate::AssetBase::Http(format!("http://{host}/assets/")));
        }
        let session = crate::dev::DevSession::start(Rc::downgrade(&self.inner), url);
        self.inner.state.borrow_mut().dev = session;
    }
}

impl Inner {
    fn reconfigure(&self, change: impl FnOnce(&mut SurfaceOptions)) {
        let mut state = self.state.borrow_mut();
        change(&mut state.options);
        // The next load starts a surface with the new options.
        if let Some(old) = state.surface.take() {
            old.view().removeFromSuperview();
        }
    }

    /// The VM limits of the apps loaded from now on (a change starts the
    /// next load on a surface of its own).
    pub(crate) fn set_limits(&self, limits: nsh_engine::Limits) {
        if self.state.borrow().options.limits != limits {
            self.reconfigure(|options| options.limits = limits);
        }
    }

    pub(crate) fn load(this: &Rc<Inner>, app: App) {
        let mut state = this.state.borrow_mut();
        if let Some(surface) = &state.surface {
            return surface.reload(app);
        }
        let mtm = this.container.mtm();
        let options = state.options.clone();
        let surface = match Surface::new(mtm, app, this.container.bounds(), options) {
            Ok(surface) => surface,
            Err(err) => {
                // The handler may configure or reload this same view.
                drop(state);
                let message = format!("failed to start the engine: {err}");
                log::error!("{message}");
                let error = AppError::new(AppErrorKind::Load, &message);
                return Rc::clone(this).report(&error);
            }
        };
        surface.view().setAutoresizingMask(
            UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
        );
        surface.set_host_environment(state.host);
        surface.set_host_tokens(state.host_tokens.clone());
        surface.set_host_fonts(state.fonts.clone());
        #[cfg(feature = "dev")]
        surface.set_test_model(state.test_model.clone());
        let weak: Weak<Inner> = Rc::downgrade(this);
        surface.on_app_error(move |error| {
            if let Some(inner) = weak.upgrade() {
                inner.report(error);
            }
        });
        #[cfg(feature = "dev")]
        {
            let weak: Weak<Inner> = Rc::downgrade(this);
            surface.set_hot_failed_handler(move || {
                if let Some(inner) = weak.upgrade() {
                    crate::dev::DevSession::reload(&inner);
                }
            });
        }
        // Below development overlays.
        this.container.insertSubview_atIndex(surface.view(), 0);
        for url in std::mem::take(&mut state.urls) {
            surface.url_scheme(url);
        }
        state.surface = Some(surface);
    }

    /// Hands `url`, a link the system opened the app with, to the running
    /// app ([`Surface::url_scheme`]); before an app runs, the next one
    /// loaded gets it.
    pub(crate) fn url_scheme(&self, url: String) {
        let mut state = self.state.borrow_mut();
        match &state.surface {
            Some(surface) => surface.url_scheme(url),
            None => state.urls.push(url),
        }
    }

    /// Applies a development update in place; false when no app runs.
    #[cfg(feature = "dev")]
    pub(crate) fn hot_update(&self, update: nsh_engine::HotUpdate) -> bool {
        self.state
            .borrow()
            .surface
            .as_ref()
            .is_some_and(|s| s.hot_update(update))
    }

    #[cfg(feature = "dev")]
    /// Keeps `model` of the app for `nsh test --target ios`, in the surface
    /// running now and those to come.
    #[cfg(feature = "dev")]
    pub(crate) fn set_test_model(&self, model: std::sync::Arc<nsh_testing::agent::Model>) {
        let mut state = self.state.borrow_mut();
        if let Some(surface) = &state.surface {
            surface.set_test_model(Some(model.clone()));
        }
        state.test_model = Some(model);
    }

    /// `f` with the running app's mounter.
    #[cfg(feature = "dev")]
    pub(crate) fn with_mounter<R>(&self, f: impl FnOnce(&crate::mount::Mounter) -> R) -> Option<R> {
        self.state.borrow().surface.as_ref()?.with_mounter(f)
    }

    /// Whether `nsh test` drives the apps this view runs.
    #[cfg(feature = "dev")]
    pub(crate) fn tested(&self) -> bool {
        self.state.borrow().test_model.is_some()
    }

    /// The channel with the apps this view runs ([`AppView::host`]).
    #[cfg(feature = "dev")]
    pub(crate) fn host(&self) -> nsh_engine::HostChannel {
        self.state.borrow().options.host.clone()
    }

    #[cfg(feature = "dev")]
    pub(crate) fn dev(&self) -> std::cell::Ref<'_, Option<crate::dev::DevSession>> {
        std::cell::Ref::map(self.state.borrow(), |s| &s.dev)
    }

    fn report(&self, error: &AppError) {
        let message = error.to_string();
        // Handlers may configure or reload this same view: neither runs
        // while the state is borrowed.
        let handler = self.state.borrow().on_error.clone();
        if let Some(handler) = handler {
            handler(&message);
        }
        let handler = self.state.borrow().on_app_error.clone();
        if let Some(handler) = handler {
            handler(error);
        }
        #[cfg(feature = "dev")]
        if let Some(dev) = &self.state.borrow().dev {
            dev.show_error(&self.container, "Uncaught error", &message);
        }
    }
}
