//! Development host support: connects to the `nsh` dev server, loads every
//! pushed bundle, forwards logs to the developer's terminal and shows build
//! and runtime errors on screen.
//!
//! The dev client runs on its own thread (it reconnects with a backoff
//! when the server goes away); each of its events hops to the UI thread of
//! the surface with [`crate::window::UiThread::invoke`], which needs `Send`
//! closures, so the session's state lives in a thread-local map and events
//! find it by key (as the engine's batches find their surface).
//!
//! The status line and the error overlay are items the root view hosts
//! ([`Hosted`]): drawn above the whole app, modals included, with Direct2D
//! and DirectWrite, laid out against the root's size and placed again when
//! the window is resized ([`crate::surface::Surface::on_resized`]).
//!
//! A build after the first does not interrupt the app: the client keeps it
//! and the host shows a small "Update ready · Reload" button at the top
//! center ([`DevEvent::UpdateReady`]); a click, Ctrl+R or F5 applies it
//! ([`DevClient::reload`]).

use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use nsh_core::Color;
use nsh_dev::{
    DevClient, DevEvent, HostInfo,
    protocol::{BundleFormat, HostPlatform},
};
use nsh_engine::{App, BYTECODE_VERSION, Bundle, HotUpdate, Limits, Policy};
use rustc_hash::FxHashMap;
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct2D::{D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ROUNDED_RECT},
            DirectWrite::{
                DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
                DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_LINE_METRICS, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
                DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
                DWRITE_WORD_WRAPPING_WRAP, IDWriteTextFormat, IDWriteTextLayout,
            },
        },
    },
    core::HSTRING,
};
use windows_numerics::Vector2;

use crate::{
    app::AppView,
    geom::rect,
    image::AssetBase,
    input::{Cursor, PointerKind},
    render::{DrawCx, rect_f},
    view::{Hosted, ItemPointer, NshView},
};

/// Installs a logger that prints to stderr and forwards every line to the
/// dev server once connected. Call first thing in a development host.
pub fn init_logging() {
    nsh_dev::logging::init();
}

thread_local! {
    /// The dev sessions of this thread, by key.
    static SESSIONS: RefCell<FxHashMap<u64, Rc<RefCell<DevUi>>>> = RefCell::default();
}

static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

/// A connection to a dev server, loading its bundles into one view.
/// Dropping it (with its [`AppView`]) stops the client.
pub(crate) struct DevSession {
    key: u64,
    /// Keeps the client (and its thread) alive.
    _client: Arc<DevClient>,
}

impl Drop for DevSession {
    fn drop(&mut self) {
        let key = self.key;
        // Dropped during thread teardown: the map may be gone already.
        let ui = SESSIONS
            .try_with(|s| s.borrow_mut().remove(&key))
            .ok()
            .flatten();
        drop(ui);
    }
}

/// What a session shows and runs.
struct DevUi {
    /// Its key in [`SESSIONS`].
    key: u64,
    view: Weak<AppView>,
    /// The host's root view, which hosts the overlays unless the app opened
    /// a main `<Window>` ([`host_view`]).
    root: NshView,
    surface: Weak<crate::surface::Surface>,
    /// Build the app runs (loaded, or reached by hot updates): the server
    /// run it came from and its number.
    running: Option<(u64, u64)>,
    /// The latest bundle with its server run and number, for reloads.
    latest: Option<(u64, u64, Bundle)>,
    status: Option<Rc<StatusLine>>,
    /// The update prompt, while a build waits for the developer.
    prompt: Option<Rc<ReloadPrompt>>,
    /// The session's client, which applies the build that waits.
    client: std::sync::Weak<DevClient>,
    error: Option<Rc<ErrorOverlay>>,
    /// The window waits for the app's options to show: it shows when the
    /// first app comes, unless they say it starts hidden, or an error does
    /// ([`app_came`], [`show_error`]).
    held: bool,
}

/// What the status line says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status<'a> {
    /// Before the first connection, to the server at the URL.
    Connecting(&'a str),
    /// The server went away; the client keeps retrying.
    Reconnecting,
    /// The server is rebuilding the app.
    Building,
}

impl Status<'_> {
    fn text(self) -> String {
        match self {
            Status::Connecting(url) => format!("Connecting to {url}…"),
            Status::Reconnecting => "Dev server disconnected — reconnecting…".to_owned(),
            Status::Building => "Building…".to_owned(),
        }
    }
}

/// Connects `view` to the dev server at `url` (`ws://host:port/ws`).
pub(crate) fn start(view: &Rc<AppView>, url: String) {
    if let Some(base) = asset_base(&url) {
        view.set_asset_base(Some(AssetBase::Http(base)));
    }
    let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
    let surface = view.surface().clone();
    let ui = Rc::new(RefCell::new(DevUi {
        key,
        view: Rc::downgrade(view),
        root: surface.root.clone(),
        surface: Rc::downgrade(&surface),
        running: None,
        latest: None,
        status: None,
        prompt: None,
        client: std::sync::Weak::new(),
        error: None,
        held: true,
    }));
    SESSIONS.with(|s| s.borrow_mut().insert(key, ui.clone()));
    show_status(&ui, Status::Connecting(&url));
    install_reload_key(&surface, key);

    surface.set_error_handler(Box::new(move |message| {
        if let Some(ui) = session(key) {
            show_error(&ui, "Uncaught error", message, false);
        }
    }));
    surface.set_hot_update_failed(move || {
        if let Some(ui) = session(key) {
            reload(&ui);
        }
    });
    surface
        .on_resized
        .borrow_mut()
        .push(Box::new(move |width, height| {
            if let Some(ui) = session(key) {
                place(&ui.borrow(), (width, height));
            }
        }));

    let mut host = HostInfo::new(HostPlatform::Windows);
    host.device = device_name(std::env::var("COMPUTERNAME").ok().as_deref());
    host.bytecode_version = BYTECODE_VERSION.to_owned();
    host.ui_sets = crate::app::ui_sets()
        .iter()
        .flat_map(nsh_core::element::Registry::sets)
        .filter_map(|set| set.specifier().map(str::to_owned))
        .collect();
    host.tests = true;
    host.attach = true;
    host.reload_prompt = true;
    // A test session (`nsh test --target windows`), or a development
    // session `nsh test --attach` may drive: the surface keeps the model the
    // agent's steps see, from the first bundle on (posted messages keep
    // their order, so it comes before the bundle). Only a test changes how
    // the app runs (`Surface::testing`).
    let key_of_surface = surface.key();
    // The surface's UI thread, taken here: the dev client's and the
    // agent's threads post back to it.
    let thread = surface.ui_thread();
    let keep_model = move |model, testing| {
        thread.invoke(move || {
            if let Some(surface) = crate::surface::Surface::by_key(key_of_surface) {
                surface.set_test_model(Some(model), testing);
            }
        });
        Box::new(crate::agent::WindowsNative::new(key_of_surface, thread))
            as Box<dyn nsh_testing::agent::Native>
    };
    let tester = nsh_testing::agent::Tester::with_attach(
        move |model| keep_model(model, true),
        move |model| keep_model(model, false),
    );
    let tests = tester.clone();
    let started = nsh_dev::logging::start_client(url, host, move |event| {
        // Taken off the UI thread: a step waits for what it does there.
        let Some(event) = tests.event(event) else {
            return;
        };
        // Posted messages arrive in the order they were posted, so events
        // keep theirs.
        thread.invoke(move || {
            if let Some(ui) = session(key) {
                handle(&ui, event);
            }
        });
    });
    match started {
        Ok(client) => {
            tester.set_client(&client);
            ui.borrow_mut().client = Arc::downgrade(&client);
            *view.dev.borrow_mut() = Some(DevSession {
                key,
                _client: client,
            });
        }
        Err(err) => {
            log::error!("cannot start the dev client: {err}");
            hide_status(&ui);
            show_error(&ui, "Cannot connect", &err.to_string(), true);
        }
    }
}

fn session(key: u64) -> Option<Rc<RefCell<DevUi>>> {
    SESSIONS.with(|s| s.borrow().get(&key).cloned())
}

/// Ctrl+R (as on Linux, Cmd+R on macOS) and F5 (Windows' own) apply the
/// build that waits ([`DevEvent::UpdateReady`]), or load the latest build
/// again, wherever the window's focus is. F6 moves the keyboard focus to
/// the prompt and back; while it has it, Return and Space apply the build,
/// Escape gives the focus back and Tab leaves it for the app's next stop.
fn install_reload_key(surface: &crate::surface::Surface, key: u64) {
    const VK_TAB: u16 = 0x09;
    const VK_RETURN: u16 = 0x0d;
    const VK_ESCAPE: u16 = 0x1b;
    const VK_SPACE: u16 = 0x20;
    const VK_R: u16 = 0x52;
    const VK_F5: u16 = 0x74;
    const VK_F6: u16 = 0x75;
    surface.shortcuts.borrow_mut().push(Box::new(move |event| {
        let m = event.modifiers;
        let plain = !m.ctrl && !m.alt && !m.shift && !m.meta;
        let Some(ui) = session(key) else {
            return false;
        };
        let prompt = ui.borrow().prompt.clone();
        if let Some(prompt) = prompt {
            let focused = prompt.focused.get();
            match event.vk {
                VK_F6 if plain => {
                    set_prompt_focus(&ui, !focused);
                    return true;
                }
                VK_RETURN | VK_SPACE if focused && plain => {
                    if !event.repeat {
                        apply_update(&ui);
                    }
                    return true;
                }
                VK_ESCAPE if focused && plain => {
                    set_prompt_focus(&ui, false);
                    return true;
                }
                VK_TAB if focused => {
                    set_prompt_focus(&ui, false);
                    return false;
                }
                _ => {}
            }
        }
        let reload = match event.vk {
            VK_R => m.ctrl && !m.alt && !m.shift && !m.meta,
            VK_F5 => plain,
            _ => false,
        };
        if !reload {
            return false;
        }
        if !event.repeat {
            if ui.borrow().prompt.is_some() {
                apply_update(&ui);
            } else {
                reload_latest(&ui);
            }
        }
        true
    }));
}

/// Loads the latest build from scratch (Ctrl+R, F5).
fn reload_latest(ui: &Rc<RefCell<DevUi>>) {
    let (view, bundle) = {
        let mut ui = ui.borrow_mut();
        let Some((session, version, bundle)) = ui.latest.clone() else {
            return;
        };
        ui.running = Some((session, version));
        (ui.view.upgrade(), bundle)
    };
    if let Some(view) = view {
        log::info!("reloading");
        hide_error(ui);
        view.load(App::Js(bundle));
    }
}

/// `ws://host:port/ws` → `http://host:port/assets/`, where the dev server
/// serves the app's assets.
fn asset_base(url: &str) -> Option<String> {
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("ws://") {
        ("http", rest)
    } else {
        ("https", url.strip_prefix("wss://")?)
    };
    let host = rest.split('/').next().filter(|h| !h.is_empty())?;
    Some(format!("{scheme}://{host}/assets/"))
}

/// The name the developer's terminal shows for this machine.
fn device_name(computer: Option<&str>) -> String {
    match computer.map(str::trim) {
        Some(name) if !name.is_empty() => format!("Windows ({name})"),
        _ => "Windows".to_owned(),
    }
}

fn handle(ui: &Rc<RefCell<DevUi>>, event: DevEvent) {
    match event {
        DevEvent::Connected => hide_status(ui),
        DevEvent::Disconnected => show_status(ui, Status::Reconnecting),
        // The client's thread hands them to the test agent.
        DevEvent::Testing
        | DevEvent::Attachable
        | DevEvent::Step { .. }
        | DevEvent::TestSetup { .. }
        | DevEvent::Fetch { .. } => {}
        DevEvent::Root => {
            hide_status(ui);
            let Some(root) = crate::app::root() else {
                return show_error(
                    ui,
                    "This host cannot run the app",
                    "The app is of Rust only, and this host was not built with its root.",
                    true,
                );
            };
            let view = {
                let mut ui = ui.borrow_mut();
                ui.latest = None;
                ui.running = None;
                ui.view.upgrade()
            };
            let Some(view) = view else { return };
            hide_error(ui);
            let app = App::Rust(root);
            app_came(ui, &view, &app);
            view.load(app);
        }
        DevEvent::Building => show_status(ui, Status::Building),
        DevEvent::UpdateReady => {
            hide_status(ui);
            show_prompt(ui);
        }
        DevEvent::BuildFailed(message) => {
            hide_status(ui);
            show_error(ui, "Build failed", &message, false)
        }
        DevEvent::CannotRun { message, .. } => {
            hide_status(ui);
            show_error(ui, "This host cannot run the app", &message, true)
        }
        DevEvent::Bundle {
            session,
            version,
            format,
            bytes,
            source_map,
            capabilities,
            app_id,
            url_schemes,
            limits,
            extensions,
            window,
            application,
        } => {
            hide_status(ui);
            let mut bundle = match format {
                // SAFETY: compiled for this runtime's bytecode version (the
                // handshake) by the dev server the developer connected to,
                // a trusted source (docs/dev/sandbox.md).
                BundleFormat::Bytecode => {
                    unsafe { Bundle::bytecode(bytes) }.with_policy(Policy::development())
                }
                BundleFormat::Source => match String::from_utf8(bytes) {
                    Ok(code) => Bundle::source(code).with_policy(Policy::development()),
                    Err(_) => {
                        return show_error(
                            ui,
                            "Invalid bundle",
                            "the dev server sent non-UTF-8 source",
                            true,
                        );
                    }
                },
            };
            if let Some(map) = source_map {
                bundle = bundle.with_source_map(map);
            }
            // nsh.json `window`: the engine sends its attributes to the
            // window with the first frame; its size, position and mode are
            // taken the first time a session loads.
            bundle = bundle
                .with_main_window(window.as_deref())
                .with_application(application.as_deref())
                .with_extensions(dev_extensions(extensions));
            bundle = match bundle
                .with_url_schemes(url_schemes)
                .with_app_id(app_id.as_deref())
                .with_capabilities_json(capabilities.as_deref())
            {
                Ok(bundle) => bundle,
                Err(err) => return show_error(ui, "Invalid capabilities", &err, true),
            };
            let limits = match Limits::development(limits.as_deref()) {
                Ok(limits) => limits,
                Err(err) => return show_error(ui, "Invalid limits", &err, true),
            };
            let (view, running) = {
                let mut ui = ui.borrow_mut();
                ui.latest = Some((session, version, bundle.clone()));
                (ui.view.upgrade(), ui.running.replace((session, version)))
            };
            // Already there through a hot update.
            if running == Some((session, version)) {
                return;
            }
            let Some(view) = view else { return };
            log::info!("loading build {version}");
            hide_prompt(ui);
            hide_error(ui);
            if running.is_none_or(|(s, _)| s != session)
                && let Some(window) = &bundle.main_window
            {
                view.place_main_window(window, None);
            }
            view.set_limits(limits);
            let app = App::Js(bundle);
            app_came(ui, &view, &app);
            view.load(app);
        }
        DevEvent::Patch {
            session,
            version,
            base,
            code,
            source_map,
        } => {
            let view = {
                let ui = ui.borrow();
                if ui.running != Some((session, base)) {
                    // Not for the running build: its bundle follows.
                    return;
                }
                ui.view.upgrade()
            };
            let Some(view) = view else { return };
            let update = HotUpdate {
                name: format!("hot-{version}.js"),
                code,
                source_map: source_map.map(Into::into),
            };
            let mut applied = false;
            view.surface().control(|c| {
                c.hot_update(update);
                applied = true;
            });
            if applied {
                log::info!("updating to build {version}");
                ui.borrow_mut().running = Some((session, version));
                hide_status(ui);
                hide_prompt(ui);
                hide_error(ui);
            }
        }
        // Events added later for other hosts (`DevEvent` is non-exhaustive).
        _ => {}
    }
}

/// A hot update could not be applied in place: loads its build from
/// scratch, or, while that bundle is still on its way, lets it load when it
/// comes.
fn reload(ui: &Rc<RefCell<DevUi>>) {
    let (view, bundle) = {
        let mut ui = ui.borrow_mut();
        let target = ui.running.take();
        let bundle = match &ui.latest {
            Some((session, version, bundle)) if Some((*session, *version)) == target => {
                bundle.clone()
            }
            _ => return,
        };
        ui.running = target;
        (ui.view.upgrade(), bundle)
    };
    if let Some(view) = view {
        log::info!("reloading after an update that could not be applied in place");
        view.load(App::Js(bundle));
    }
}

/// Places the overlays for a root of `size` (points).
///
/// The error panel stays below the update prompt and status pill so a
/// rebuild or disconnect stays visible over an error and the reload pill
/// stays clickable.
fn place(ui: &DevUi, size: (f32, f32)) {
    let host = host_view(ui);
    let size = if host == ui.root {
        size
    } else {
        view_size(&host)
    };
    if let Some(error) = &ui.error {
        let item = error.clone() as Rc<dyn Hosted>;
        host.set_native(&item, rect(0.0, 0.0, size.0, size.1));
        host.raise_native(&item);
    }
    if let Some(prompt) = &ui.prompt {
        let r = prompt.layout(size.0);
        let item = prompt.clone() as Rc<dyn Hosted>;
        host.set_native(&item, rect(r.0, r.1, r.2, r.3));
        host.raise_native(&item);
    }
    if let Some(status) = &ui.status {
        let r = status.layout(size.0);
        let item = status.clone() as Rc<dyn Hosted>;
        host.set_native(&item, rect(r.0, r.1, r.2, r.3));
        host.raise_native(&item);
    }
}

fn root_size(ui: &DevUi) -> (f32, f32) {
    view_size(&host_view(ui))
}

fn view_size(view: &NshView) -> (f32, f32) {
    let s = view.state();
    (s.frame.size.width.0, s.frame.size.height.0)
}

/// Where the overlays show: the content of the app's main `<Window>` when
/// it opened one (the host's own window then stays hidden), else the root.
fn host_view(ui: &DevUi) -> NshView {
    ui.surface
        .upgrade()
        .and_then(|surface| crate::app_window::main_content(&surface))
        .unwrap_or_else(|| ui.root.clone())
}

/// Takes `item` off whichever view hosts it.
fn remove_overlay(ui: &DevUi, item: Rc<dyn Hosted>) {
    let host = host_view(ui);
    if host != ui.root {
        host.remove_native(&item);
    }
    ui.root.remove_native(&item);
}

fn show_status(ui: &RefCell<DevUi>, status: Status<'_>) {
    let text = status.text();
    let mut ui = ui.borrow_mut();
    match &ui.status {
        Some(line) => line.set_text(text),
        None => ui.status = Some(Rc::new(StatusLine::new(text))),
    }
    let size = root_size(&ui);
    place(&ui, size);
}

fn hide_status(ui: &RefCell<DevUi>) {
    let mut ui = ui.borrow_mut();
    if let Some(line) = ui.status.take() {
        remove_overlay(&ui, line);
    }
}

fn show_prompt(ui: &RefCell<DevUi>) {
    let mut state = ui.borrow_mut();
    if state.prompt.is_some() {
        return;
    }
    state.prompt = Some(Rc::new(ReloadPrompt::new(state.key)));
    let size = root_size(&state);
    place(&state, size);
    let surface = state.surface.upgrade();
    drop(state);
    if let Some(surface) = surface {
        crate::access::dev_prompt_shown(&surface);
    }
}

fn hide_prompt(ui: &RefCell<DevUi>) {
    let mut state = ui.borrow_mut();
    let Some(prompt) = state.prompt.take() else {
        return;
    };
    remove_overlay(&state, prompt.clone());
    let surface = state.surface.upgrade();
    drop(state);
    if let Some(surface) = surface {
        crate::access::dev_prompt_hidden(&surface, prompt.focused.get());
    }
}

/// Gives the prompt the keyboard focus, or gives it back to the app.
fn set_prompt_focus(ui: &RefCell<DevUi>, focused: bool) {
    let state = ui.borrow();
    let Some(prompt) = state.prompt.clone() else {
        return;
    };
    if prompt.focused.replace(focused) == focused {
        return;
    }
    place(&state, root_size(&state));
    let surface = state.surface.upgrade();
    drop(state);
    if let Some(surface) = surface {
        crate::access::dev_prompt_focus(&surface, focused);
    }
}

/// The update prompt as UI Automation's button ([`crate::access`]).
pub(crate) struct PromptElement {
    /// The window it shows in (`ROOT_ID`: the main one).
    pub(crate) window: nsh_core::NodeId,
    /// Where the last frame drew it, in window pixels.
    pub(crate) rect: Option<RECT>,
    pub(crate) focused: bool,
}

/// The update prompt surface `key` shows, if any.
pub(crate) fn prompt_element(key: u64) -> Option<PromptElement> {
    SESSIONS.with(|s| {
        let s = s.try_borrow().ok()?;
        s.values().find_map(|ui| {
            let ui = ui.try_borrow().ok()?;
            let surface = ui.surface.upgrade().filter(|s| s.key() == key)?;
            let prompt = ui.prompt.as_ref()?;
            Some(PromptElement {
                window: crate::app_window::window_of(&surface, &host_view(&ui)),
                rect: prompt.placed.get(),
                focused: prompt.focused.get(),
            })
        })
    })
}

/// UI Automation invoked the update prompt of surface `key`.
pub(crate) fn invoke_prompt(key: u64) {
    // Not while UI Automation's call is still in the dev host.
    crate::window::UiThread::current().invoke(move || {
        if let Some(ui) = session_of(key) {
            apply_update(&ui);
        }
    });
}

/// UI Automation moved the focus to the update prompt of surface `key`.
pub(crate) fn focus_prompt(key: u64) {
    if let Some(ui) = session_of(key) {
        set_prompt_focus(&ui, true);
    }
}

/// The session showing in surface `key`.
fn session_of(key: u64) -> Option<Rc<RefCell<DevUi>>> {
    SESSIONS.with(|s| {
        s.borrow()
            .values()
            .find(|ui| {
                ui.try_borrow()
                    .ok()
                    .and_then(|ui| ui.surface.upgrade())
                    .is_some_and(|s| s.key() == key)
            })
            .cloned()
    })
}

/// The developer chose to reload: the client applies the build that waits,
/// or has the session start again after a change to the app's Rust code.
fn apply_update(ui: &RefCell<DevUi>) {
    let client = ui.borrow().client.upgrade();
    hide_prompt(ui);
    if let Some(client) = client {
        client.reload();
    }
}

/// `app` came: the host window stays hidden unless `visible_at_launch()`
/// says to show it; in window model v2 the host remains hidden and the app
/// opens its own `<Window>`s.
fn app_came(ui: &RefCell<DevUi>, view: &AppView, app: &App) {
    if !std::mem::take(&mut ui.borrow_mut().held) {
        return;
    }
    if app
        .main_window()
        .is_some_and(nsh_core::desktop::MainWindowOptions::visible_at_launch)
    {
        view.show();
    } else {
        log::info!("the app host window stays hidden; the app opens its own windows");
    }
}

/// Shows `title` and `message` over the whole app; a click dismisses it.
/// `prose` wraps the message to the view; otherwise its lines are kept
/// (code frames, stack traces) and cut at the right edge. A hidden window
/// shows with it.
fn show_error(ui: &Rc<RefCell<DevUi>>, title: &str, message: &str, prose: bool) {
    hide_error(ui);
    let held = std::mem::take(&mut ui.borrow_mut().held);
    let view = ui.borrow().view.upgrade();
    // A hidden window, held for the app or hidden by it (one hidden since
    // launch whose startup failed: a tray app before its icon came), shows
    // the error, so it is seen. The error shows in the app's main `<Window>`
    // when it opened one ([`host_view`]): that window shows, and the host's
    // own window stays hidden, or it would come up as a second, blank one.
    if let Some(view) = view {
        use windows::Win32::UI::WindowsAndMessaging::{IsWindowVisible, SW_SHOW, ShowWindow};
        let app_window = ui.borrow().surface.upgrade().and_then(|surface| {
            crate::app_window::main_content(&surface)
                .map(|content| crate::app_window::hwnd_showing(&surface, &content))
        });
        // SAFETY: plain queries on the app's live windows.
        let visible = |hwnd| unsafe { IsWindowVisible(hwnd) }.as_bool();
        match error_window(
            held,
            visible(view.hwnd()),
            app_window.map(|h| (h, visible(h))),
        ) {
            ErrorWindow::Host => view.show(),
            // SAFETY: shows the app's live window.
            ErrorWindow::App(hwnd) => {
                let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
            }
            ErrorWindow::None => {}
        }
    }
    let mut state = ui.borrow_mut();
    state.error = Some(Rc::new(ErrorOverlay {
        surface: state.surface.clone(),
        key: state.key,
        title: title.to_owned(),
        message: clean_message(message).into_owned(),
        prose,
        copied: Cell::new(false),
        pressed: Cell::new(ErrorPress::None),
        layout: RefCell::new(None),
    }));
    let size = root_size(&state);
    place(&state, size);
}

/// Which window [`show_error`] shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorWindow<W> {
    /// The host's own window, which hosts the error.
    Host,
    /// The app's hidden main `<Window>`, which hosts the error.
    App(W),
    /// None: the window hosting the error shows already.
    None,
}

/// The window to show for an error: the one hosting it, when `held` for
/// the app or hidden. `app` is the app's main `<Window>` and whether it
/// shows, when it opened one; the host's window then stays hidden.
fn error_window<W>(held: bool, host_visible: bool, app: Option<(W, bool)>) -> ErrorWindow<W> {
    match app {
        Some((window, false)) => ErrorWindow::App(window),
        Some((_, true)) => ErrorWindow::None,
        None if held || !host_visible => ErrorWindow::Host,
        None => ErrorWindow::None,
    }
}

fn hide_error(ui: &RefCell<DevUi>) {
    let mut ui = ui.borrow_mut();
    if let Some(error) = ui.error.take() {
        remove_overlay(&ui, error);
    }
}

// ---------------------------------------------------------------------------
// Drawing

const WHITE: Color = Color::rgba(255, 255, 255, 255);
/// The status line's pill.
const STATUS_BACKGROUND: Color = Color::rgba(26, 26, 26, 217);
/// The error overlay's panel.
const ERROR_BACKGROUND: Color = Color::rgba(30, 31, 34, 250);
/// The error's title: it alone says it is an error.
const ERROR_TITLE: Color = Color::rgba(255, 107, 107, 255);
/// The Copy button's fill.
const COPY_BACKGROUND: Color = Color::rgba(255, 255, 255, 31);
const HINT: Color = Color::rgba(255, 255, 255, 179);

/// The status line's padding (points): sideways, then up and down.
const STATUS_PAD: (f32, f32) = (14.0, 6.0);
/// The status line's distance from the top and the sides.
const STATUS_MARGIN: (f32, f32) = (16.0, 10.0);

/// The error overlay's margins (points).
const ERROR_TOP: f32 = 20.0;
const ERROR_BOTTOM: f32 = 24.0;
const ERROR_SIDE: f32 = 16.0;
const ERROR_GAP: f32 = 12.0;
/// The Copy button's size and its gap after the title (points).
const COPY_SIZE: (f32, f32) = (76.0, 28.0);
const COPY_GAP: f32 = 12.0;
/// Longest message shown (UTF-16 units are counted by DirectWrite; this
/// caps the characters handed to it): a runaway log stays cheap.
const MAX_MESSAGE_CHARS: usize = 20_000;

/// A DirectWrite text format: `family` at `size` points.
fn text_format(family: &str, size: f32, weight: DWRITE_FONT_WEIGHT) -> Option<IDWriteTextFormat> {
    // SAFETY: plain factory call with valid strings.
    unsafe {
        crate::gfx::dwrite()
            .CreateTextFormat(
                &HSTRING::from(family),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                &HSTRING::from("en-us"),
            )
            .ok()
    }
}

/// Cuts lines that overflow `format`'s layouts with an ellipsis.
fn trim_with_ellipsis(format: &IDWriteTextFormat) {
    let trimming = DWRITE_TRIMMING {
        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
        delimiter: 0,
        delimiterCount: 0,
    };
    // SAFETY: plain DirectWrite calls on live objects.
    unsafe {
        if let Ok(sign) = crate::gfx::dwrite().CreateEllipsisTrimmingSign(format) {
            let _ = format.SetTrimming(&trimming, &sign);
        }
    }
}

/// `text` laid out with `format` in a box of `width` × `height`.
fn layout(
    text: &str,
    format: &IDWriteTextFormat,
    width: f32,
    height: f32,
) -> Option<IDWriteTextLayout> {
    let wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: plain factory call; the string outlives the call.
    unsafe {
        crate::gfx::dwrite()
            .CreateTextLayout(&wide, format, width.max(1.0), height.max(1.0))
            .ok()
    }
}

/// The size `layout`'s text takes.
fn measure(layout: &IDWriteTextLayout) -> (f32, f32) {
    let mut m = DWRITE_TEXT_METRICS::default();
    // SAFETY: a valid out pointer.
    match unsafe { layout.GetMetrics(&mut m) } {
        Ok(()) => (m.widthIncludingTrailingWhitespace, m.height),
        Err(_) => (0.0, 0.0),
    }
}

/// The heights of `layout`'s lines, with their lengths (UTF-16 units).
fn line_metrics(layout: &IDWriteTextLayout) -> Vec<DWRITE_LINE_METRICS> {
    let mut count = 0u32;
    // SAFETY: a valid out pointer; the first call only counts (and fails
    // with "insufficient buffer").
    let _ = unsafe { layout.GetLineMetrics(None, &mut count) };
    let mut lines = vec![DWRITE_LINE_METRICS::default(); count as usize];
    // SAFETY: a buffer of the size just reported.
    if unsafe { layout.GetLineMetrics(Some(&mut lines), &mut count) }.is_err() {
        lines.clear();
    }
    lines
}

fn draw_layout(cx: &DrawCx<'_>, layout: &IDWriteTextLayout, x: f32, y: f32, color: Color) {
    // SAFETY: a COM call between BeginDraw and EndDraw.
    unsafe {
        cx.dc.DrawTextLayout(
            Vector2 { X: x, Y: y },
            layout,
            cx.solid(color),
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
    }
}

/// The pill at the top of the window that says what the dev client does.
/// Information only: the app below keeps its input.
struct StatusLine {
    text: RefCell<String>,
    /// The text's layout, for the width it was made for.
    layout: RefCell<Option<(f32, IDWriteTextLayout)>>,
}

impl StatusLine {
    fn new(text: String) -> Self {
        StatusLine {
            text: RefCell::new(text),
            layout: RefCell::new(None),
        }
    }

    fn set_text(&self, text: String) {
        if *self.text.borrow() != text {
            *self.text.borrow_mut() = text;
            self.layout.borrow_mut().take();
        }
    }

    /// Lays the text out for a root `width` points wide: the line's frame
    /// (x, y, width, height), centered at the top.
    fn layout(&self, width: f32) -> (f32, f32, f32, f32) {
        let max = (width - 2.0 * (STATUS_MARGIN.0 + STATUS_PAD.0)).max(1.0);
        let mut cached = self.layout.borrow_mut();
        if cached.as_ref().is_none_or(|(w, _)| *w != max) {
            *cached = text_format("Segoe UI", 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)
                .and_then(|format| {
                    // SAFETY: plain DirectWrite call on a live format.
                    unsafe {
                        let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                    }
                    trim_with_ellipsis(&format);
                    layout(&self.text.borrow(), &format, max, 100.0)
                })
                .map(|l| (max, l));
        }
        let (tw, th) = cached.as_ref().map_or((0.0, 16.0), |(_, l)| measure(l));
        let (w, h) = (tw.min(max) + 2.0 * STATUS_PAD.0, th + 2.0 * STATUS_PAD.1);
        (((width - w) / 2.0).max(0.0), STATUS_MARGIN.1, w, h)
    }
}

impl Hosted for StatusLine {
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        let pill = D2D1_ROUNDED_RECT {
            rect: rect_f(0.0, 0.0, size.0, size.1),
            radiusX: size.1 / 2.0,
            radiusY: size.1 / 2.0,
        };
        // SAFETY: a COM call between BeginDraw and EndDraw.
        unsafe {
            cx.dc
                .FillRoundedRectangle(&pill, cx.solid(STATUS_BACKGROUND))
        };
        if let Some((_, layout)) = &*self.layout.borrow() {
            draw_layout(cx, layout, STATUS_PAD.0, STATUS_PAD.1, WHITE);
        }
    }

    fn hit(&self, _x: f32, _y: f32, _size: (f32, f32)) -> bool {
        false
    }

    fn bypasses_box_only(&self) -> bool {
        true
    }
}

/// What the update prompt says.
const PROMPT_TITLE: &str = "Update ready · Reload";
/// Segoe MDL2 Assets' Refresh glyph (Windows 10 and later).
const PROMPT_ICON: &str = "\u{E72C}";
/// The update prompt's padding (points): sideways, then up and down.
const PROMPT_PAD: (f32, f32) = (12.0, 5.0);
/// Between the prompt's icon and its title.
const PROMPT_GAP: f32 = 6.0;
/// Room around the pill for its focus ring (points), and the ring's width.
const PROMPT_RING: f32 = 3.0;
const PROMPT_RING_WIDTH: f32 = 2.0;
/// What assistive technologies read for the prompt, and its keys.
pub(crate) const PROMPT_NAME: &str = "Update ready, Reload";
pub(crate) const PROMPT_KEYS: &str = "Ctrl+R";

/// The update prompt: a small pill at the top center, clear of the
/// caption buttons, in the system's light or dark colors, with hover and
/// pressed states. A click applies the build that waits; F6 gives it the
/// keyboard focus (as Windows moves to notification bars), with a focus
/// ring, and Return or Space then apply it. UI Automation exposes it as a
/// button ([`crate::access`]).
struct ReloadPrompt {
    key: u64,
    hover: Cell<bool>,
    pressed: Cell<bool>,
    focused: Cell<bool>,
    /// Where the last frame drew it, in window pixels.
    placed: Cell<Option<RECT>>,
    /// The icon's and the title's layouts.
    layout: RefCell<Option<(IDWriteTextLayout, IDWriteTextLayout)>>,
}

impl ReloadPrompt {
    fn new(key: u64) -> Self {
        ReloadPrompt {
            key,
            hover: Cell::new(false),
            pressed: Cell::new(false),
            focused: Cell::new(false),
            placed: Cell::new(None),
            layout: RefCell::new(None),
        }
    }

    /// The prompt's frame (x, y, width, height) in a root `width` points
    /// wide, centered at the top, with room for the focus ring.
    fn layout(&self, width: f32) -> (f32, f32, f32, f32) {
        let mut cached = self.layout.borrow_mut();
        if cached.is_none() {
            let icon = text_format("Segoe MDL2 Assets", 11.0, DWRITE_FONT_WEIGHT_NORMAL)
                .and_then(|f| layout(PROMPT_ICON, &f, 100.0, 100.0));
            let title = text_format("Segoe UI", 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)
                .and_then(|f| layout(PROMPT_TITLE, &f, 400.0, 100.0));
            *cached = icon.zip(title);
        }
        let ((iw, ih), (tw, th)) = cached
            .as_ref()
            .map_or(((0.0, 0.0), (0.0, 16.0)), |(i, t)| (measure(i), measure(t)));
        let w = iw + PROMPT_GAP + tw + 2.0 * PROMPT_PAD.0 + 2.0 * PROMPT_RING;
        let h = ih.max(th) + 2.0 * PROMPT_PAD.1 + 2.0 * PROMPT_RING;
        (
            ((width - w) / 2.0).max(0.0),
            STATUS_MARGIN.1 - PROMPT_RING,
            w,
            h,
        )
    }

    /// Draws the prompt again (its state changed), after input is done
    /// with the root's items.
    fn redraw(&self) {
        let key = self.key;
        crate::window::UiThread::current().invoke(move || {
            if let Some(ui) = session(key) {
                let ui = ui.borrow();
                place(&ui, root_size(&ui));
            }
        });
    }
}

impl Hosted for ReloadPrompt {
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        let dark = crate::system::system_dark();
        let (fill, border, text) = if dark {
            let fill = match (self.pressed.get(), self.hover.get()) {
                (true, _) => Color::rgba(70, 70, 72, 255),
                (false, true) => Color::rgba(58, 58, 60, 255),
                _ => Color::rgba(44, 44, 46, 255),
            };
            (fill, Color::rgba(255, 255, 255, 38), WHITE)
        } else {
            let fill = match (self.pressed.get(), self.hover.get()) {
                (true, _) => Color::rgba(224, 224, 226, 255),
                (false, true) => Color::rgba(240, 240, 242, 255),
                _ => Color::rgba(255, 255, 255, 255),
            };
            (fill, Color::rgba(0, 0, 0, 38), Color::rgba(28, 28, 30, 255))
        };
        let (r, (w, h)) = (
            PROMPT_RING,
            (size.0 - 2.0 * PROMPT_RING, size.1 - 2.0 * PROMPT_RING),
        );
        let pill = D2D1_ROUNDED_RECT {
            rect: rect_f(r + 0.5, r + 0.5, w - 1.0, h - 1.0),
            radiusX: (h - 1.0) / 2.0,
            radiusY: (h - 1.0) / 2.0,
        };
        // SAFETY: COM calls between BeginDraw and EndDraw.
        unsafe {
            cx.dc.FillRoundedRectangle(&pill, cx.solid(fill));
            cx.dc
                .DrawRoundedRectangle(&pill, cx.solid(border), 1.0, None);
            if self.focused.get() {
                // Windows' high visibility focus ring, outside the
                // control: a primary ring in the text's contrast color and
                // a thin one around it in the other, which shows on any
                // background the app has.
                let (primary, secondary) = if dark {
                    (WHITE, Color::rgba(0, 0, 0, 255))
                } else {
                    (Color::rgba(0, 0, 0, 228), WHITE)
                };
                let ring = |inset: f32| D2D1_ROUNDED_RECT {
                    rect: rect_f(inset, inset, size.0 - 2.0 * inset, size.1 - 2.0 * inset),
                    radiusX: (size.1 - 2.0 * inset) / 2.0,
                    radiusY: (size.1 - 2.0 * inset) / 2.0,
                };
                let outline = PROMPT_RING - PROMPT_RING_WIDTH;
                cx.dc.DrawRoundedRectangle(
                    &ring(outline / 2.0),
                    cx.solid(secondary),
                    outline,
                    None,
                );
                cx.dc.DrawRoundedRectangle(
                    &ring(outline + PROMPT_RING_WIDTH / 2.0),
                    cx.solid(primary),
                    PROMPT_RING_WIDTH,
                    None,
                );
            }
        }
        if let Some((icon, title)) = &*self.layout.borrow() {
            let (iw, ih) = measure(icon);
            let (_, th) = measure(title);
            draw_layout(cx, icon, r + PROMPT_PAD.0, (size.1 - ih) / 2.0, text);
            draw_layout(
                cx,
                title,
                r + PROMPT_PAD.0 + iw + PROMPT_GAP,
                (size.1 - th) / 2.0,
                text,
            );
        }
    }

    fn pointer(&self, event: &ItemPointer) -> bool {
        let size = self.layout.borrow().as_ref().map(|(i, t)| {
            let ((iw, ih), (tw, th)) = (measure(i), measure(t));
            (
                iw + PROMPT_GAP + tw + 2.0 * PROMPT_PAD.0,
                ih.max(th) + 2.0 * PROMPT_PAD.1,
            )
        });
        let (x, y) = (event.x - PROMPT_RING, event.y - PROMPT_RING);
        let inside = size.is_some_and(|(w, h)| (0.0..=w).contains(&x) && (0.0..=h).contains(&y));
        let (hover, pressed, focused) = (self.hover.get(), self.pressed.get(), self.focused.get());
        match event.kind {
            PointerKind::Down => {
                self.pressed.set(true);
                // Pointer input hides the keyboard focus ring.
                self.focused.set(false);
            }
            PointerKind::Move => self.hover.set(inside),
            PointerKind::Up => {
                self.pressed.set(false);
                if pressed && inside {
                    let key = self.key;
                    // Not while input still walks the root's items.
                    crate::window::UiThread::current().invoke(move || {
                        if let Some(ui) = session(key) {
                            apply_update(&ui);
                        }
                    });
                    return true;
                }
            }
            PointerKind::Cancel | PointerKind::Leave => {
                self.hover.set(false);
                self.pressed.set(false);
            }
        }
        if (hover, pressed, focused) != (self.hover.get(), self.pressed.get(), self.focused.get()) {
            self.redraw();
        }
        true
    }

    fn hit(&self, x: f32, y: f32, size: (f32, f32)) -> bool {
        // The pill, not the room for its ring.
        let r = PROMPT_RING;
        x >= r && y >= r && x < size.0 - r && y < size.1 - r
    }

    fn cursor(&self, _x: f32, _y: f32) -> Option<Cursor> {
        Some(Cursor::Arrow)
    }

    fn placed(&self, rect: Option<RECT>) {
        self.placed.set(rect);
    }

    fn bypasses_box_only(&self) -> bool {
        true
    }
}

/// Where a pointer press on [`ErrorOverlay`] started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorPress {
    None,
    Copy,
    Dismiss,
}

/// The error overlay's layouts for one size.
struct ErrorLayout {
    size: (f32, f32),
    title: Option<IDWriteTextLayout>,
    /// Tall enough for both the title and the Copy button beside it
    /// (measured down from [`ERROR_TOP`]).
    header_height: f32,
    copy_rect: (f32, f32, f32, f32),
    message: Option<IDWriteTextLayout>,
    hint: Option<IDWriteTextLayout>,
    hint_height: f32,
    /// The Copy button's labels: before and after a click.
    copy: [Option<IDWriteTextLayout>; 2],
}

/// The Copy button's frame (x, y, width, height) in an overlay of `size`,
/// beside a title `title_width` points wide whose first line is
/// `first_line_height` points tall. Keeps clear of the window's top-right
/// corner, where a custom title bar puts its caption buttons.
fn copy_rect(size: (f32, f32), title_width: f32, first_line_height: f32) -> (f32, f32, f32, f32) {
    let max_x = (size.0 - ERROR_SIDE - COPY_SIZE.0).max(0.0);
    let min_x = ERROR_SIDE.min(max_x);
    let desired_x = if title_width > 0.0 {
        ERROR_SIDE + title_width + COPY_GAP
    } else {
        ERROR_SIDE
    };
    let x = desired_x.clamp(min_x, max_x);
    let max_y = (size.1 - COPY_SIZE.1).max(0.0);
    let y = (ERROR_TOP + (first_line_height - COPY_SIZE.1) / 2.0).clamp(0.0, max_y);
    (x, y, COPY_SIZE.0, COPY_SIZE.1)
}

fn point_in_rect((x, y, w, h): (f32, f32, f32, f32), px: f32, py: f32) -> bool {
    (x..=x + w).contains(&px) && (y..=y + h).contains(&py)
}

fn point_in_size((w, h): (f32, f32), px: f32, py: f32) -> bool {
    px >= 0.0 && py >= 0.0 && px < w && py < h
}

/// A panel over the whole app with an error's title and message; a click
/// dismisses it, one on its Copy button copies the error.
struct ErrorOverlay {
    /// The surface it is drawn on: its window owns what Copy puts on the
    /// clipboard.
    surface: Weak<crate::surface::Surface>,
    /// The dev session it belongs to.
    key: u64,
    title: String,
    message: String,
    prose: bool,
    /// Whether the Copy button was clicked (it says "Copied" then).
    copied: Cell<bool>,
    /// Where the active pointer press began.
    pressed: Cell<ErrorPress>,
    layout: RefCell<Option<ErrorLayout>>,
}

impl ErrorOverlay {
    fn lay_out(&self, size: (f32, f32)) -> ErrorLayout {
        let width = (size.0 - 2.0 * ERROR_SIDE).max(1.0);
        // Leave room for the Copy button beside the title.
        let title_max_width = (width - COPY_GAP - COPY_SIZE.0).max(1.0);
        let title = text_format("Segoe UI", 16.0, DWRITE_FONT_WEIGHT_BOLD)
            .and_then(|f| layout(&self.title, &f, title_max_width, size.1));
        let copy = ["Copy", "Copied"].map(|label| {
            text_format("Segoe UI", 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)
                .and_then(|f| layout(label, &f, COPY_SIZE.0, COPY_SIZE.1))
        });
        let (title_width, title_height, first_line_height) = match &title {
            Some(l) => {
                let mut m = DWRITE_TEXT_METRICS::default();
                // SAFETY: a valid out pointer.
                let (w, h) = match unsafe { l.GetMetrics(&mut m) } {
                    Ok(()) => (m.width, m.height),
                    Err(_) => (0.0, 0.0),
                };
                let first = line_metrics(l).first().map_or(h, |line| line.height);
                (w, h, first)
            }
            None => (0.0, 0.0, 0.0),
        };
        let copy_rect = copy_rect(size, title_width, first_line_height);
        let header_height = title_height.max(copy_rect.1 + copy_rect.3 - ERROR_TOP);
        let hint = text_format("Segoe UI", 11.0, DWRITE_FONT_WEIGHT_NORMAL)
            .and_then(|f| layout("Click to dismiss · Ctrl+R to reload", &f, width, size.1));
        let hint_height = hint.as_ref().map_or(0.0, |l| measure(l).1);
        let room = (size.1
            - ERROR_TOP
            - header_height
            - ERROR_GAP
            - ERROR_GAP
            - hint_height
            - ERROR_BOTTOM)
            .max(0.0);
        let message = text_format("Consolas", 12.0, DWRITE_FONT_WEIGHT_NORMAL).and_then(|f| {
            // SAFETY: plain DirectWrite call on a live format.
            unsafe {
                let _ = f.SetWordWrapping(if self.prose {
                    DWRITE_WORD_WRAPPING_WRAP
                } else {
                    DWRITE_WORD_WRAPPING_NO_WRAP
                });
            }
            if !self.prose {
                trim_with_ellipsis(&f);
            }
            // Measured unbounded: trimming gives the lines below a layout's
            // height no height at all.
            let full = layout(&self.message, &f, width, f32::MAX)?;
            // What does not fit is cut at a line, and says how much is left.
            let heights: Vec<(f32, u32)> = line_metrics(&full)
                .iter()
                .map(|l| (l.height, l.length))
                .collect();
            let Some(fit) = fitting_lines(&heights, room) else {
                return Some(full);
            };
            // The marker line may be taller than the line it was measured
            // as (a fallback font for the ellipsis): drop lines until the
            // result fits.
            let mut cut = None;
            for n in (0..=fit).rev() {
                let keep = heights[..n].iter().map(|l| l.1 as usize).sum();
                let candidate = layout(&truncate_at(&self.message, keep), &f, width, f32::MAX)?;
                let fits = measure(&candidate).1 <= room + 0.5;
                cut = Some(candidate);
                if fits {
                    break;
                }
            }
            cut
        });
        ErrorLayout {
            size,
            title,
            header_height,
            copy_rect,
            message,
            hint,
            hint_height,
            copy,
        }
    }
}

impl Hosted for ErrorOverlay {
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        let mut cached = self.layout.borrow_mut();
        if cached.as_ref().is_none_or(|l| l.size != size) {
            *cached = Some(self.lay_out(size));
        }
        let Some(l) = &*cached else { return };
        // SAFETY: a COM call between BeginDraw and EndDraw.
        unsafe {
            cx.dc.FillRectangle(
                &rect_f(0.0, 0.0, size.0, size.1),
                cx.solid(ERROR_BACKGROUND),
            )
        };
        let (bx, by, bw, bh) = l.copy_rect;
        let button = D2D1_ROUNDED_RECT {
            rect: rect_f(bx, by, bw, bh),
            radiusX: 6.0,
            radiusY: 6.0,
        };
        // SAFETY: a COM call between BeginDraw and EndDraw.
        unsafe {
            cx.dc
                .FillRoundedRectangle(&button, cx.solid(COPY_BACKGROUND))
        };
        if let Some(label) = &l.copy[usize::from(self.copied.get())] {
            let (w, h) = measure(label);
            draw_layout(cx, label, bx + (bw - w) / 2.0, by + (bh - h) / 2.0, WHITE);
        }
        let mut y = ERROR_TOP;
        if let Some(title) = &l.title {
            draw_layout(cx, title, ERROR_SIDE, y, ERROR_TITLE);
        }
        y += l.header_height + ERROR_GAP;
        let bottom = size.1 - ERROR_BOTTOM - l.hint_height - ERROR_GAP;
        if let Some(message) = &l.message {
            cx.push_clip_rect(
                ERROR_SIDE,
                y,
                size.0 - 2.0 * ERROR_SIDE,
                (bottom - y).max(0.0),
            );
            draw_layout(cx, message, ERROR_SIDE, y, WHITE);
            cx.pop();
        }
        if let Some(hint) = &l.hint {
            draw_layout(
                cx,
                hint,
                ERROR_SIDE,
                size.1 - ERROR_BOTTOM - l.hint_height,
                HINT,
            );
        }
    }

    fn pointer(&self, event: &ItemPointer) -> bool {
        match event.kind {
            PointerKind::Down => {
                let target = self.layout.borrow().as_ref().map_or(ErrorPress::None, |l| {
                    if !point_in_size(l.size, event.x, event.y) {
                        ErrorPress::None
                    } else if point_in_rect(l.copy_rect, event.x, event.y) {
                        ErrorPress::Copy
                    } else {
                        ErrorPress::Dismiss
                    }
                });
                self.pressed.set(target);
            }
            PointerKind::Move => {}
            PointerKind::Cancel | PointerKind::Leave => {
                self.pressed.set(ErrorPress::None);
            }
            PointerKind::Up => {
                let pressed = self.pressed.replace(ErrorPress::None);
                let action = self.layout.borrow().as_ref().map_or(ErrorPress::None, |l| {
                    let in_copy = point_in_rect(l.copy_rect, event.x, event.y);
                    match pressed {
                        ErrorPress::Copy if in_copy => ErrorPress::Copy,
                        ErrorPress::Dismiss
                            if point_in_size(l.size, event.x, event.y) && !in_copy =>
                        {
                            ErrorPress::Dismiss
                        }
                        _ => ErrorPress::None,
                    }
                });
                match action {
                    ErrorPress::Copy => {
                        let error = format!("{}\n\n{}", self.title, self.message);
                        if let Some(surface) = self.surface.upgrade()
                            && !crate::system::set_clipboard_text(surface.hwnd(), &error)
                        {
                            log::debug!("windows: cannot set the clipboard");
                        }
                        self.copied.set(true);
                        // Drawn again with its new label.
                        let key = self.key;
                        crate::window::UiThread::current().invoke(move || {
                            if let Some(ui) = session(key) {
                                let ui = ui.borrow();
                                place(&ui, root_size(&ui));
                            }
                        });
                    }
                    ErrorPress::Dismiss => {
                        // Not while input still walks the root's items.
                        let key = self.key;
                        crate::window::UiThread::current().invoke(move || {
                            if let Some(ui) = session(key) {
                                hide_error(&ui);
                            }
                        });
                    }
                    ErrorPress::None => {}
                }
            }
        }
        true
    }

    fn cursor(&self, _x: f32, _y: f32) -> Option<Cursor> {
        Some(Cursor::Arrow)
    }

    fn bypasses_box_only(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// Text helpers (pure, tested)

/// The message as the overlay shows it: terminal color codes removed
/// (build errors may carry them), Windows line ends made plain and the
/// length capped.
fn clean_message(message: &str) -> Cow<'_, str> {
    let needs = message.contains('\u{1b}')
        || message.contains('\r')
        || message.chars().nth(MAX_MESSAGE_CHARS).is_some();
    if !needs {
        return Cow::Borrowed(message);
    }
    let mut out = String::with_capacity(message.len().min(MAX_MESSAGE_CHARS * 4));
    let mut chars = message.chars().peekable();
    let mut count = 0;
    while let Some(c) = chars.next() {
        match c {
            // CSI sequences: ESC [ parameters final-byte.
            '\u{1b}' => {
                if chars.peek() == Some(&'[') {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
            }
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    out.push('\n');
                    count += 1;
                }
            }
            c => {
                if count == MAX_MESSAGE_CHARS {
                    out.push('…');
                    break;
                }
                out.push(c);
                count += 1;
            }
        }
    }
    Cow::Owned(out)
}

/// When the laid out lines (`(height, length in UTF-16 units)`) do not fit
/// in `room` points, how many of them to keep so that they and one more
/// line (saying what was cut) do; `None` when all fit.
fn fitting_lines(lines: &[(f32, u32)], room: f32) -> Option<usize> {
    let total: f32 = lines.iter().map(|l| l.0).sum();
    if total <= room {
        return None;
    }
    let mut used = lines.first().map_or(0.0, |l| l.0);
    let mut keep = 0;
    for (height, _) in lines {
        if used + height > room {
            break;
        }
        used += height;
        keep += 1;
    }
    Some(keep)
}

/// The first `keep` UTF-16 units of `text` (whole characters), then a line
/// saying how many lines of the text were left out.
fn truncate_at(text: &str, keep: usize) -> String {
    let mut units = 0;
    let mut end = 0;
    for (i, c) in text.char_indices() {
        if units + c.len_utf16() > keep {
            break;
        }
        units += c.len_utf16();
        end = i + c.len_utf8();
    }
    let (head, rest) = text.split_at(end);
    let head = head.trim_end_matches(['\n', ' ']);
    let rest = rest.trim_start_matches('\n');
    if rest.is_empty() {
        return head.to_owned();
    }
    let more = rest.lines().count();
    let unit = if more == 1 { "line" } else { "lines" };
    if head.is_empty() {
        format!("… {more} more {unit}")
    } else {
        format!("{head}\n… {more} more {unit}")
    }
}

/// The extensions the dev server sends with the app (`nsh run --extension`),
/// as the engine runs them: from source, on no trial.
fn dev_extensions(
    extensions: Vec<nsh_dev::protocol::DevExtension>,
) -> Vec<nsh_engine::LaunchedExtension> {
    extensions
        .into_iter()
        .filter_map(|e| {
            let id = e.id.clone();
            let extension = nsh_engine::LaunchedExtension::development(
                e.id,
                e.version,
                e.build,
                &e.api,
                e.source,
                e.source_map,
            );
            if extension.is_none() {
                log::warn!("extension {id}: API {:?} is not MAJOR.MINOR", e.api);
            }
            extension
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_shows_in_the_app_window_not_a_blank_host() {
        // The app opened its main `<Window>`: the host's own window stays
        // hidden even while held, so no second, blank window comes up.
        assert_eq!(
            error_window(true, false, Some((7, true))),
            ErrorWindow::None
        );
        assert_eq!(
            error_window(false, false, Some((7, false))),
            ErrorWindow::App(7)
        );
        // No `<Window>` of its own: the host window hosts the error.
        assert_eq!(error_window::<u8>(true, true, None), ErrorWindow::Host);
        assert_eq!(error_window::<u8>(false, false, None), ErrorWindow::Host);
        assert_eq!(error_window::<u8>(false, true, None), ErrorWindow::None);
    }

    #[test]
    fn asset_base_from_ws_url() {
        assert_eq!(
            asset_base("ws://127.0.0.1:8790/ws").as_deref(),
            Some("http://127.0.0.1:8790/assets/")
        );
        assert_eq!(
            asset_base("wss://dev.example.com/ws").as_deref(),
            Some("https://dev.example.com/assets/")
        );
        assert_eq!(asset_base("http://x/ws"), None);
        assert_eq!(asset_base("ws:///ws"), None);
    }

    #[test]
    fn status_texts() {
        assert_eq!(
            Status::Connecting("ws://127.0.0.1:8790/ws").text(),
            "Connecting to ws://127.0.0.1:8790/ws…"
        );
        assert_eq!(
            Status::Reconnecting.text(),
            "Dev server disconnected — reconnecting…"
        );
        assert_eq!(Status::Building.text(), "Building…");
    }

    #[test]
    fn device_names() {
        assert_eq!(device_name(Some("DESKTOP-42")), "Windows (DESKTOP-42)");
        assert_eq!(device_name(Some("  ")), "Windows");
        assert_eq!(device_name(None), "Windows");
    }

    #[test]
    fn clean_message_strips_colors_and_crlf() {
        assert!(matches!(clean_message("plain\nlines"), Cow::Borrowed(_)));
        assert_eq!(
            clean_message("\u{1b}[31merror\u{1b}[0m: x\r\n  at y\rz"),
            "error: x\n  at y\nz"
        );
    }

    #[test]
    fn clean_message_caps_length() {
        let long = "a".repeat(MAX_MESSAGE_CHARS + 10);
        let cleaned = clean_message(&long);
        assert_eq!(cleaned.chars().count(), MAX_MESSAGE_CHARS + 1);
        assert!(cleaned.ends_with('…'));
    }

    #[test]
    fn fitting_lines_keeps_room_for_the_marker() {
        let lines = [(10.0, 5), (10.0, 6), (10.0, 7), (10.0, 8)];
        assert_eq!(fitting_lines(&lines, 40.0), None);
        // 35 points: the marker and two lines.
        assert_eq!(fitting_lines(&lines, 35.0), Some(2));
        assert_eq!(fitting_lines(&lines, 5.0), Some(0));
        assert_eq!(fitting_lines(&[], 0.0), None);
    }

    #[test]
    fn truncate_at_counts_what_is_left() {
        let text = "one\ntwo\nthree\nfour";
        assert_eq!(truncate_at(text, 4), "one\n… 3 more lines");
        assert_eq!(truncate_at(text, 8), "one\ntwo\n… 2 more lines");
        assert_eq!(truncate_at(text, 14), "one\ntwo\nthree\n… 1 more line");
        assert_eq!(truncate_at(text, 100), text);
        assert_eq!(truncate_at(text, 0), "… 4 more lines");
    }

    #[test]
    fn long_messages_are_cut_to_fit() {
        let message = (1..=40)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let overlay = ErrorOverlay {
            surface: Weak::new(),
            key: 0,
            title: "Build failed".to_owned(),
            message,
            prose: false,
            copied: Cell::new(false),
            pressed: Cell::new(ErrorPress::None),
            layout: RefCell::new(None),
        };
        let l = overlay.lay_out((320.0, 200.0));
        let message = l.message.expect("a layout");
        let lines = line_metrics(&message);
        let room =
            200.0 - ERROR_TOP - l.header_height - 2.0 * ERROR_GAP - l.hint_height - ERROR_BOTTOM;
        assert!(
            lines.len() > 1 && lines.len() < 40,
            "{} lines in {room} points",
            lines.len()
        );
        assert!(measure(&message).1 <= room + 0.5);
    }

    #[test]
    fn truncate_at_keeps_whole_characters() {
        // "é" is one UTF-16 unit, the emoji two.
        // The cut line counts as left out.
        assert_eq!(truncate_at("é😀x\ny", 2), "é\n… 2 more lines");
        assert_eq!(truncate_at("é😀x\ny", 3), "é😀\n… 2 more lines");
    }

    /// Removes a test session from [`SESSIONS`] when dropped.
    struct SessionGuard(u64);

    impl Drop for SessionGuard {
        fn drop(&mut self) {
            let _ = SESSIONS.try_with(|s| s.borrow_mut().remove(&self.0));
        }
    }

    fn test_session(size: (f32, f32)) -> (Rc<RefCell<DevUi>>, NshView, SessionGuard) {
        let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
        let root = NshView::new(nsh_core::ROOT_ID, nsh_core::ViewKind::View);
        root.state_mut().frame = rect(0.0, 0.0, size.0, size.1);
        let ui = Rc::new(RefCell::new(DevUi {
            key,
            view: Weak::new(),
            root: root.clone(),
            surface: Weak::new(),
            running: None,
            latest: None,
            status: None,
            prompt: None,
            client: std::sync::Weak::new(),
            error: None,
            held: false,
        }));
        SESSIONS.with(|s| s.borrow_mut().insert(key, ui.clone()));
        (ui, root, SessionGuard(key))
    }

    fn pointer_event(kind: PointerKind, x: f32, y: f32) -> ItemPointer {
        ItemPointer {
            kind,
            x,
            y,
            clicks: 1,
            modifiers: crate::input::Modifiers::default(),
            button: 0,
            pointer: 1,
            touch: false,
            pen: false,
        }
    }

    fn pump_ui_thread() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        };
        let mut msg = MSG::default();
        // SAFETY: pumps this test thread's own message queue so closures
        // posted via `UiThread::current().invoke` run synchronously.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
    }

    fn native_index(root: &NshView, item: &Rc<dyn Hosted>) -> Option<usize> {
        root.state()
            .natives
            .iter()
            .position(|n| Rc::ptr_eq(&n.item, item))
    }

    #[test]
    fn copy_button_sits_beside_title_and_stays_in_bounds() {
        let make = |title: &str| ErrorOverlay {
            surface: Weak::new(),
            key: 0,
            title: title.to_owned(),
            message: "line 1\nline 2".to_owned(),
            prose: false,
            copied: Cell::new(false),
            pressed: Cell::new(ErrorPress::None),
            layout: RefCell::new(None),
        };

        // Short title on a wide window: beside the title, clear of the
        // top-right window caption buttons, and above the message.
        let short = make("Build failed");
        let l = short.lay_out((800.0, 600.0));
        let title_layout = l.title.as_ref().expect("title layout");
        let mut m = DWRITE_TEXT_METRICS::default();
        // SAFETY: a valid out pointer.
        unsafe { title_layout.GetMetrics(&mut m) }.expect("title metrics");
        let first_line = line_metrics(title_layout)
            .first()
            .map_or(m.height, |line| line.height);
        let (bx, by, bw, bh) = l.copy_rect;
        assert!((bx - (ERROR_SIDE + m.width + COPY_GAP)).abs() < 0.5);
        assert!(
            bx + bw < 800.0 - 150.0,
            "Copy button should sit beside the title, not in the top-right corner ({bx}..{})",
            bx + bw
        );
        let expected_y = ERROR_TOP + (first_line - COPY_SIZE.1) / 2.0;
        assert!((by - expected_y).abs() < 0.5);
        assert!(by >= 0.0);
        let message_y = ERROR_TOP + l.header_height + ERROR_GAP;
        assert!(message_y >= by + bh + ERROR_GAP - 0.5);
        assert!(message_y >= ERROR_TOP + m.height + ERROR_GAP - 0.5);

        // Long wrapped title: stays inside horizontal and vertical bounds,
        // does not overlap the title, and keeps the message below both.
        let long = make(
            "This host cannot run the application because a required native extension is missing",
        );
        let l = long.lay_out((320.0, 240.0));
        let title_layout = l.title.as_ref().expect("long title layout");
        let mut m = DWRITE_TEXT_METRICS::default();
        // SAFETY: a valid out pointer.
        unsafe { title_layout.GetMetrics(&mut m) }.expect("long title metrics");
        assert!(line_metrics(title_layout).len() > 1);
        let (bx, by, bw, bh) = l.copy_rect;
        assert!(bx >= ERROR_SIDE);
        assert!(bx + bw <= 320.0 - ERROR_SIDE + 0.5);
        assert!(bx >= ERROR_SIDE + m.width + COPY_GAP - 0.5);
        assert!(by >= 0.0);
        let message_y = ERROR_TOP + l.header_height + ERROR_GAP;
        assert!(message_y >= ERROR_TOP + m.height + ERROR_GAP - 0.5);
        assert!(message_y >= by + bh + ERROR_GAP - 0.5);

        // Narrow windows: never clips past top/right when the button fits,
        // and never panics or produces negative coordinates on tiny windows.
        for (w, h) in [(140.0, 200.0), (96.0, 200.0), (50.0, 20.0)] {
            let l = long.lay_out((w, h));
            let (bx, by, bw, bh) = l.copy_rect;
            assert!(bx >= 0.0 && by >= 0.0, "negative rect at ({w}, {h})");
            if w >= 2.0 * ERROR_SIDE + COPY_SIZE.0 {
                assert!(bx >= ERROR_SIDE && bx + bw <= w - ERROR_SIDE + 0.5);
            } else if w >= COPY_SIZE.0 {
                assert!(bx + bw <= w + 0.5);
            }
            if h >= COPY_SIZE.1 {
                assert!(by + bh <= h + 0.5);
            }
        }
    }

    #[test]
    fn error_overlay_pointer_tracks_press_origin() {
        let size = (400.0, 300.0);
        let (ui, root, _guard) = test_session(size);
        show_error(&ui, "Build failed", "unexpected token", false);
        let overlay = ui.borrow().error.clone().expect("error overlay");
        let layout = overlay.lay_out(size);
        let (bx, by, bw, bh) = layout.copy_rect;
        *overlay.layout.borrow_mut() = Some(layout);

        let (cx, cy) = (bx + bw / 2.0, by + bh / 2.0);
        let (ox, oy) = (ERROR_SIDE, 200.0);
        assert!(!point_in_rect((bx, by, bw, bh), ox, oy));

        // Stray Up without a preceding Down is ignored everywhere.
        assert!(overlay.pointer(&pointer_event(PointerKind::Up, ox, oy)));
        assert!(overlay.pointer(&pointer_event(PointerKind::Up, cx, cy)));
        pump_ui_thread();
        assert!(ui.borrow().error.is_some());
        assert!(!overlay.copied.get());

        // Down on Copy -> Up outside Copy neither copies nor dismisses.
        assert!(overlay.pointer(&pointer_event(PointerKind::Down, cx, cy)));
        assert!(overlay.pointer(&pointer_event(PointerKind::Move, ox, oy)));
        assert!(overlay.pointer(&pointer_event(PointerKind::Up, ox, oy)));
        pump_ui_thread();
        assert!(ui.borrow().error.is_some());
        assert!(!overlay.copied.get());

        // Down outside Copy -> Up on Copy neither copies nor dismisses.
        assert!(overlay.pointer(&pointer_event(PointerKind::Down, ox, oy)));
        assert!(overlay.pointer(&pointer_event(PointerKind::Move, cx, cy)));
        assert!(overlay.pointer(&pointer_event(PointerKind::Up, cx, cy)));
        pump_ui_thread();
        assert!(ui.borrow().error.is_some());
        assert!(!overlay.copied.get());

        // Cancel and Leave clear the active press for both targets.
        for kind in [PointerKind::Cancel, PointerKind::Leave] {
            assert!(overlay.pointer(&pointer_event(PointerKind::Down, cx, cy)));
            assert!(overlay.pointer(&pointer_event(kind, cx, cy)));
            assert!(overlay.pointer(&pointer_event(PointerKind::Up, cx, cy)));
            assert!(overlay.pointer(&pointer_event(PointerKind::Down, ox, oy)));
            assert!(overlay.pointer(&pointer_event(kind, ox, oy)));
            assert!(overlay.pointer(&pointer_event(PointerKind::Up, ox, oy)));
        }
        pump_ui_thread();
        assert!(ui.borrow().error.is_some());
        assert!(!overlay.copied.get());

        // Presses starting or ending outside the overlay bounds do nothing.
        assert!(overlay.pointer(&pointer_event(PointerKind::Down, -5.0, -5.0)));
        assert!(overlay.pointer(&pointer_event(PointerKind::Up, ox, oy)));
        assert!(overlay.pointer(&pointer_event(PointerKind::Down, ox, oy)));
        assert!(overlay.pointer(&pointer_event(PointerKind::Up, -5.0, -5.0)));
        pump_ui_thread();
        assert!(ui.borrow().error.is_some());

        // Down on Copy -> Up on Copy marks copied and keeps the overlay open.
        assert!(overlay.pointer(&pointer_event(PointerKind::Down, cx, cy)));
        assert!(overlay.pointer(&pointer_event(PointerKind::Up, cx, cy)));
        pump_ui_thread();
        assert!(overlay.copied.get());
        assert!(ui.borrow().error.is_some());

        // Down outside Copy -> Up outside Copy dismisses the overlay.
        assert!(overlay.pointer(&pointer_event(PointerKind::Down, ox, oy)));
        assert!(overlay.pointer(&pointer_event(PointerKind::Up, ox, oy)));
        pump_ui_thread();
        assert!(ui.borrow().error.is_none());
        assert!(root.state().natives.is_empty());
    }

    #[test]
    fn overlays_keep_error_below_prompt_and_status() {
        let size = (640.0, 480.0);

        // Status first, then error: status stays above error.
        let (ui, root, _guard) = test_session(size);
        show_status(&ui, Status::Building);
        show_error(&ui, "Uncaught error", "boom", false);
        let error = ui.borrow().error.clone().expect("error") as Rc<dyn Hosted>;
        let status = ui.borrow().status.clone().expect("status") as Rc<dyn Hosted>;
        let (ei, si) = (
            native_index(&root, &error).expect("error hosted"),
            native_index(&root, &status).expect("status hosted"),
        );
        assert!(ei < si, "expected error < status");

        // Error first, then status: status stays above error.
        let (ui, root, _guard) = test_session(size);
        show_error(&ui, "Build failed", "boom", false);
        show_status(&ui, Status::Reconnecting);
        let error = ui.borrow().error.clone().expect("error") as Rc<dyn Hosted>;
        let status = ui.borrow().status.clone().expect("status") as Rc<dyn Hosted>;
        let (ei, si) = (
            native_index(&root, &error).expect("error hosted"),
            native_index(&root, &status).expect("status hosted"),
        );
        assert!(ei < si, "expected error < status");

        // Status, then prompt (with recorded placement), then error:
        // error < prompt < status, and prompt's placed rect is kept intact.
        let (ui, root, _guard) = test_session(size);
        show_status(&ui, Status::Reconnecting);
        show_prompt(&ui);
        let placed = RECT {
            left: 100,
            top: 10,
            right: 260,
            bottom: 36,
        };
        ui.borrow()
            .prompt
            .as_ref()
            .expect("prompt")
            .placed(Some(placed));
        show_error(&ui, "Uncaught error", "boom", false);
        let error = ui.borrow().error.clone().expect("error") as Rc<dyn Hosted>;
        let prompt_rc = ui.borrow().prompt.clone().expect("prompt");
        assert_eq!(prompt_rc.placed.get(), Some(placed));
        let prompt = prompt_rc as Rc<dyn Hosted>;
        let status = ui.borrow().status.clone().expect("status") as Rc<dyn Hosted>;
        let (ei, pi, si) = (
            native_index(&root, &error).expect("error hosted"),
            native_index(&root, &prompt).expect("prompt hosted"),
            native_index(&root, &status).expect("status hosted"),
        );
        assert!(ei < pi && pi < si, "expected error < prompt < status");

        // Hit testing walks natives in reverse: clicking the prompt pill
        // hits the prompt above the error overlay (status passes through),
        // while clicking elsewhere hits the error overlay.
        let natives = root.state().natives.clone();
        let prompt_rect = natives[pi].rect;
        let hit_at = |x: f32, y: f32| {
            natives.iter().rev().find(|n| {
                n.item.hit(
                    x - n.rect.origin.x.0,
                    y - n.rect.origin.y.0,
                    (n.rect.size.width.0, n.rect.size.height.0),
                )
            })
        };
        let pill_hit = hit_at(
            prompt_rect.origin.x.0 + prompt_rect.size.width.0 / 2.0,
            prompt_rect.origin.y.0 + prompt_rect.size.height.0 / 2.0,
        )
        .expect("pill hit");
        assert!(Rc::ptr_eq(&pill_hit.item, &prompt));
        let bg_hit = hit_at(ERROR_SIDE, 200.0).expect("overlay hit");
        assert!(Rc::ptr_eq(&bg_hit.item, &error));

        // Error first, then status, then prompt: still error < prompt < status.
        let (ui, root, _guard) = test_session(size);
        show_error(&ui, "Build failed", "boom", false);
        show_status(&ui, Status::Building);
        show_prompt(&ui);
        let error = ui.borrow().error.clone().expect("error") as Rc<dyn Hosted>;
        let prompt = ui.borrow().prompt.clone().expect("prompt") as Rc<dyn Hosted>;
        let status = ui.borrow().status.clone().expect("status") as Rc<dyn Hosted>;
        let (ei, pi, si) = (
            native_index(&root, &error).expect("error hosted"),
            native_index(&root, &prompt).expect("prompt hosted"),
            native_index(&root, &status).expect("status hosted"),
        );
        assert!(ei < pi && pi < si, "expected error < prompt < status");

        // Error first, then prompt, then status: still error < prompt < status.
        let (ui, root, _guard) = test_session(size);
        show_error(&ui, "Build failed", "boom", false);
        show_prompt(&ui);
        show_status(&ui, Status::Reconnecting);
        let error = ui.borrow().error.clone().expect("error") as Rc<dyn Hosted>;
        let prompt = ui.borrow().prompt.clone().expect("prompt") as Rc<dyn Hosted>;
        let status = ui.borrow().status.clone().expect("status") as Rc<dyn Hosted>;
        let (ei, pi, si) = (
            native_index(&root, &error).expect("error hosted"),
            native_index(&root, &prompt).expect("prompt hosted"),
            native_index(&root, &status).expect("status hosted"),
        );
        assert!(ei < pi && pi < si, "expected error < prompt < status");
    }
}
