//! Development host support: connects to the `nsh` dev server, loads every
//! pushed bundle, forwards logs to the developer's terminal and shows build
//! and runtime errors on screen.
//!
//! The dev client runs on its own thread; each of its events hops to the
//! main queue, which needs `Send` closures, so the session's state lives
//! in a thread-local map and events find it by key (as the engine's
//! batches find their surface).
//!
//! The status line ("Connecting…", "Building…") and the error overlay are
//! AppKit views above the surface: the status line and the update prompt
//! in the app's own window the developer sees (an app mounting `<Window>`
//! leaves the host's window hidden), the overlay in [`AppView`]'s
//! container. The status line lets the pointer through; the overlay takes it, and a click that
//! selects no text dismisses it; Cmd+C copies the selected text and the
//! Copy action beside the title puts the whole error on the pasteboard. Cmd+R loads the latest build again.
//!
//! A build after the first does not interrupt the app: the client keeps it
//! and the host shows a small "Update ready · Reload" button at the top
//! center ([`DevEvent::UpdateReady`]); a click, or Cmd+R, applies it
//! ([`DevClient::reload`]).

use std::{
    cell::RefCell,
    io::Write,
    ptr::NonNull,
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use nsh_dev::{
    DevClient, DevEvent, HostInfo,
    protocol::{BundleFormat, HostPlatform},
};
use nsh_engine::{App, BYTECODE_VERSION, Bundle, HotUpdate, Limits, Policy};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::AnyObject, sel,
};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSButton, NSColor, NSControl, NSCursor, NSEvent, NSEventMask,
    NSEventModifierFlags, NSFont, NSFontAttributeName, NSFontWeightRegular, NSFontWeightSemibold,
    NSForegroundColorAttributeName, NSLineBreakMode, NSPasteboard, NSPasteboardTypeString,
    NSResponder, NSScrollView, NSText, NSTextField, NSTextView, NSView,
};
use objc2_foundation::{
    NSMutableAttributedString, NSObject, NSObjectProtocol, NSPoint, NSRange, NSRect, NSSize,
    NSString,
};
use rustc_hash::FxHashMap;

use crate::{app::AppView, image::AssetBase};

/// The client of the most recent session: logs go there.
static CLIENT: Mutex<std::sync::Weak<DevClient>> = Mutex::new(std::sync::Weak::new());
/// While connected, logs go to the dev server only (the developer's
/// terminal); otherwise to stderr.
static CONNECTED: AtomicBool = AtomicBool::new(false);

struct DevLogger;

impl log::Log for DevLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target().starts_with("nsh")
            || metadata.target() == "js"
            || metadata.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = record.args().to_string();
        let client = CLIENT.lock().ok().and_then(|c| c.upgrade());
        match client {
            Some(client) if CONNECTED.load(Ordering::Relaxed) => {
                client.log(record.level().into(), record.target(), &message)
            }
            _ => {
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "{:>5} {} {message}",
                    record.level(),
                    record.target()
                );
            }
        }
    }

    fn flush(&self) {}
}

/// Installs a logger that prints to stderr and forwards every line to the
/// dev server once connected. Call first thing in a development host.
pub fn init_logging() {
    static LOGGER: DevLogger = DevLogger;
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

thread_local! {
    /// The dev sessions of this (main) thread, by key.
    static SESSIONS: RefCell<FxHashMap<u64, Rc<RefCell<DevUi>>>> = RefCell::default();
}

static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

/// A connection to a dev server, loading its bundles into one view.
/// Dropping it (with its [`AppView`]) stops the client.
pub(crate) struct DevSession {
    key: u64,
    /// Keeps the client (and its thread) alive.
    _client: Arc<DevClient>,
    /// The Cmd+R key monitor.
    monitor: Option<Retained<AnyObject>>,
}

impl Drop for DevSession {
    fn drop(&mut self) {
        if let Some(monitor) = self.monitor.take() {
            // SAFETY: a monitor `addLocalMonitorForEventsMatchingMask`
            // returned.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        let key = self.key;
        // Dropped during thread teardown: the map may be gone already.
        let ui = SESSIONS
            .try_with(|s| s.borrow_mut().remove(&key))
            .ok()
            .flatten();
        if let Some(ui) = &ui {
            hide_status(ui);
            hide_prompt(ui);
            hide_error(ui);
        }
        drop(ui);
    }
}

/// What a session shows and runs.
struct DevUi {
    key: u64,
    view: Weak<AppView>,
    /// Build the app runs (loaded, or reached by hot updates): the server
    /// run it came from and its number.
    running: Option<(u64, u64)>,
    /// The latest bundle with its server run and number, for reloads.
    latest: Option<(u64, u64, Bundle)>,
    /// The status line: a pill holding its label.
    status: Option<(Retained<NSView>, Retained<NSTextField>)>,
    /// The update prompt, while a build waits for the developer.
    prompt: Option<Retained<NSButton>>,
    /// The session's client, which applies the build that waits.
    client: std::sync::Weak<DevClient>,
    error: Option<Retained<NSView>>,
}

/// Connects `view` to the dev server at `url` (`ws://host:port/ws`).
pub(crate) fn start(view: &Rc<AppView>, url: String) {
    if let Some(base) = asset_base(&url) {
        view.set_asset_base(Some(AssetBase::Http(base)));
    }
    let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
    let ui = Rc::new(RefCell::new(DevUi {
        key,
        view: Rc::downgrade(view),
        running: None,
        latest: None,
        status: None,
        prompt: None,
        client: std::sync::Weak::new(),
        error: None,
    }));
    SESSIONS.with(|s| s.borrow_mut().insert(key, ui.clone()));
    show_status(&ui, &format!("Connecting to {url}…"));

    let surface = view.surface();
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

    let mut host = HostInfo::new(HostPlatform::MacOs);
    host.device = device_name();
    host.bytecode_version = BYTECODE_VERSION.to_owned();
    host.ui_sets = crate::app::ui_sets()
        .iter()
        .flat_map(nsh_core::element::Registry::sets)
        .filter_map(|set| set.specifier().map(str::to_owned))
        .collect();
    host.tests = true;
    host.attach = true;
    host.reload_prompt = true;
    // A test session (`nsh test --target macos`), or a development session
    // `nsh test --attach` may drive: the surface keeps the model the agent's
    // steps see, from the first bundle on. Only a test changes how the app
    // runs (`Surface::testing`).
    let key_of_surface = surface.key();
    let keep_model = move |model, testing| {
        DispatchQueue::main().exec_async(move || {
            if let Some(surface) = crate::surface::Surface::with_key(key_of_surface) {
                surface.set_test_model(Some(model), testing);
                if testing {
                    crate::system::testing_started(&surface);
                }
            }
        });
        Box::new(crate::agent::MacNative::new(key_of_surface))
            as Box<dyn nsh_testing::agent::Native>
    };
    let tester = nsh_testing::agent::Tester::with_attach(
        move |model| keep_model(model, true),
        move |model| keep_model(model, false),
    );
    let tests = tester.clone();
    let started = DevClient::start(url, host, move |event| {
        // Taken off the main queue: a step waits for what it does there.
        let Some(event) = tests.event(event) else {
            return;
        };
        match event {
            DevEvent::Connected => CONNECTED.store(true, Ordering::Relaxed),
            DevEvent::Disconnected => CONNECTED.store(false, Ordering::Relaxed),
            _ => {}
        }
        // The main queue is serial: events keep their order.
        DispatchQueue::main().exec_async(move || {
            if let Some(ui) = session(key) {
                handle(&ui, event);
            }
        });
    });
    match started {
        Ok(client) => {
            let client = Arc::new(client);
            tester.set_client(&client);
            *CLIENT.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&client);
            ui.borrow_mut().client = Arc::downgrade(&client);
            *view.dev.borrow_mut() = Some(DevSession {
                key,
                _client: client,
                monitor: reload_key(key),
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

fn device_name() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is writable for its length; the name is NUL-terminated
    // when it fits.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
    let host = if ok {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).into_owned()
    } else {
        String::new()
    };
    let host = host.trim_end_matches(".local");
    if host.is_empty() || host == "localhost" {
        "macOS".to_owned()
    } else {
        format!("macOS ({host})")
    }
}

/// Cmd+R in the session's window loads the latest build again.
fn reload_key(key: u64) -> Option<Retained<AnyObject>> {
    let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a valid event.
        let e = unsafe { event.as_ref() };
        let command = e
            .modifierFlags()
            .intersection(NSEventModifierFlags::DeviceIndependentFlagsMask)
            == NSEventModifierFlags::Command;
        let r = crate::input::shortcut_key(e) == Some('r');
        if command
            && r
            && let Some(ui) = session(key)
            && in_window(&ui, e)
        {
            if ui.borrow().prompt.is_some() {
                apply_update(&ui);
            } else {
                reload_latest(&ui);
            }
            return std::ptr::null_mut();
        }
        event.as_ptr()
    });
    // SAFETY: the block returns the event it got, or null (handled); the
    // monitor is removed when the session drops.
    unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block) }
}

/// Whether `event` happened in the window showing the session's view.
fn in_window(ui: &RefCell<DevUi>, event: &NSEvent) -> bool {
    let Some(view) = ui.borrow().view.upgrade() else {
        return false;
    };
    let mtm = MainThreadMarker::new().expect("main thread");
    let Some(window) = event.window(mtm) else {
        return false;
    };
    [view.container().window(), overlay_container(&view).window()]
        .iter()
        .any(|ours| ours.as_deref() == Some(&*window))
}

/// Where the status line and the update prompt go: the app's own window
/// the developer sees (an app mounting `<Window>` shows nothing in the
/// host's window, which stays hidden), else the host's container.
fn overlay_container(view: &AppView) -> Retained<NSView> {
    crate::window::visible_container(view.surface())
        .unwrap_or_else(|| Retained::from(view.container()))
}

fn handle(ui: &Rc<RefCell<DevUi>>, event: DevEvent) {
    match event {
        DevEvent::Connected => hide_status(ui),
        DevEvent::Disconnected => show_status(ui, "Dev server disconnected — reconnecting…"),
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
            app_came(&view, &app);
            view.load(app);
        }
        DevEvent::Building => show_status(ui, "Building…"),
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
            // The window is open already: the engine applies its
            // attributes with the first commit.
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
            view.set_limits(limits);
            let app = App::Js(bundle);
            app_came(&view, &app);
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

/// `app` came: the standalone host's window, held until the app's options
/// came, shows unless they say it starts hidden (nsh.json
/// `window.defaultVisible: false`), as the app's package shows it.
fn app_came(view: &AppView, app: &App) {
    let visible = app
        .main_window()
        .is_some_and(nsh_core::desktop::MainWindowOptions::visible_at_launch);
    crate::app::dev_app_came(view.surface(), visible);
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

/// Loads the latest build from scratch (Cmd+R).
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

define_class!(
    /// The status line's pill: lets the pointer through to the app.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshDevStatus"]
    struct StatusView;

    unsafe impl NSObjectProtocol for StatusView {}

    impl StatusView {
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> Option<Retained<NSView>> {
            None
        }
    }
);

/// Horizontal and vertical padding of the status line's text.
const STATUS_PADDING: (f64, f64) = (14.0, 6.0);

fn show_status(ui: &RefCell<DevUi>, text: &str) {
    let mut ui = ui.borrow_mut();
    let Some(view) = ui.view.upgrade() else {
        return;
    };
    let container = overlay_container(&view);
    let (pill, label) = match &ui.status {
        Some((pill, label)) => (pill.clone(), label.clone()),
        None => {
            let mtm = MainThreadMarker::new().expect("main thread");
            // SAFETY: NSView's designated initializer.
            let pill: Retained<StatusView> =
                unsafe { msg_send![StatusView::alloc(mtm), initWithFrame: NSRect::ZERO] };
            let pill: Retained<NSView> = Retained::into_super(pill);
            pill.setWantsLayer(true);
            if let Some(layer) = pill.layer() {
                let fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.1, 0.1, 0.1, 0.85);
                layer.setBackgroundColor(Some(&fill.CGColor()));
            }
            let label = NSTextField::labelWithString(&NSString::new(), mtm);
            // SAFETY: AppKit's font weight constant.
            let weight = unsafe { NSFontWeightSemibold };
            label.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, weight)));
            label.setTextColor(Some(&NSColor::whiteColor()));
            label.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            pill.addSubview(&label);
            ui.status = Some((pill.clone(), label.clone()));
            (pill, label)
        }
    };
    if crate::view::superview(&pill).as_deref() != Some(&*container) {
        container.addSubview(&pill);
    }
    label.setStringValue(&NSString::from_str(text));
    // Centered at the top, at most the width of the view less margins.
    let bounds = container.bounds();
    let fit = label.fittingSize();
    let width = fit
        .width
        .min(bounds.size.width - 32.0 - 2.0 * STATUS_PADDING.0)
        .max(0.0);
    let size = NSSize::new(
        width + 2.0 * STATUS_PADDING.0,
        fit.height + 2.0 * STATUS_PADDING.1,
    );
    // The container is not flipped: y grows upwards.
    pill.setFrame(NSRect::new(
        NSPoint::new(
            ((bounds.size.width - size.width) / 2.0).round(),
            bounds.size.height - 10.0 - size.height,
        ),
        size,
    ));
    pill.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewMinXMargin
            | NSAutoresizingMaskOptions::ViewMaxXMargin
            | NSAutoresizingMaskOptions::ViewMinYMargin,
    );
    if let Some(layer) = pill.layer() {
        layer.setCornerRadius(size.height / 2.0);
    }
    label.setFrame(NSRect::new(
        NSPoint::new(STATUS_PADDING.0, STATUS_PADDING.1),
        NSSize::new(width, fit.height),
    ));
}

define_class!(
    /// The update prompt: a small capsule button applying the build that
    /// waits ([`DevEvent::UpdateReady`]).
    #[unsafe(super(NSButton, NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = u64]
    #[name = "NshDevReload"]
    struct ReloadButton;

    unsafe impl NSObjectProtocol for ReloadButton {}

    impl ReloadButton {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(reload:))]
        fn reload(&self, _sender: Option<&AnyObject>) {
            if let Some(ui) = session(*self.ivars()) {
                apply_update(&ui);
            }
        }
    }
);

/// What the update prompt says.
const PROMPT_TITLE: &str = "Update ready · Reload";

/// Shows the update prompt at the top center, clear of the window's
/// corners (its traffic lights, a custom title bar's buttons) and below a
/// hidden title bar's strip ([`prompt_top`]): AppKit's inline capsule,
/// which follows light and dark appearance, highlights when pressed and
/// takes keyboard focus.
fn show_prompt(ui: &RefCell<DevUi>) {
    let mut state = ui.borrow_mut();
    let Some(view) = state.view.upgrade() else {
        return;
    };
    let container = overlay_container(&view);
    let button = match &state.prompt {
        Some(button) => button.clone(),
        None => {
            let mtm = MainThreadMarker::new().expect("main thread");
            let button = ReloadButton::alloc(mtm).set_ivars(state.key);
            // SAFETY: NSButton's designated initializer.
            let button: Retained<ReloadButton> =
                unsafe { msg_send![super(button), initWithFrame: NSRect::ZERO] };
            let button: Retained<NSButton> = Retained::into_super(button);
            button.setBezelStyle(objc2_app_kit::NSBezelStyle::Badge);
            button.setControlSize(objc2_app_kit::NSControlSize::Small);
            button.setTitle(&NSString::from_str(PROMPT_TITLE));
            if let Some(image) =
                objc2_app_kit::NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str("arrow.clockwise"),
                    None,
                )
            {
                button.setImage(Some(&image));
                button.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
            }
            button.setToolTip(Some(&NSString::from_str("Apply the latest build (⌘R)")));
            // SAFETY: the button is its own target (controls do not retain
            // their target) and implements the action.
            unsafe {
                button.setTarget(Some(&button));
                button.setAction(Some(sel!(reload:)));
            }
            button.sizeToFit();
            state.prompt = Some(button.clone());
            button
        }
    };
    if crate::view::superview(&button).as_deref() != Some(&*container) {
        container.addSubview(&button);
    }
    let bounds = container.bounds();
    let size = button.frame().size;
    let top = prompt_top(crate::window::title_bar_top(view.surface(), &container));
    // The container is not flipped: y grows upwards.
    button.setFrame(NSRect::new(
        NSPoint::new(
            ((bounds.size.width - size.width) / 2.0).round(),
            bounds.size.height - top - size.height,
        ),
        size,
    ));
    button.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewMinXMargin
            | NSAutoresizingMaskOptions::ViewMaxXMargin
            | NSAutoresizingMaskOptions::ViewMinYMargin,
    );
}

/// The update prompt's top edge, from the container's top (points), under
/// a hidden title bar `title_bar` points tall (0 under the system's): 10
/// points below it. The strip of a hidden title bar is the window's: a
/// press there that no app view claims drags it (`input::window_drag`),
/// and AppKit can take a press there for the title bar's own (from macOS
/// 27 it does for a control that is not a stop of the keyboard, as the
/// prompt is without keyboard navigation turned on: `window::NshWindow`),
/// so a prompt there moved the window instead of reloading (#5605).
fn prompt_top(title_bar: f64) -> f64 {
    title_bar.max(0.0) + 10.0
}

fn hide_prompt(ui: &RefCell<DevUi>) {
    if let Some(button) = ui.borrow_mut().prompt.take() {
        button.removeFromSuperview();
    }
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

fn hide_status(ui: &RefCell<DevUi>) {
    if let Some((pill, _)) = ui.borrow_mut().status.take() {
        pill.removeFromSuperview();
    }
}

define_class!(
    /// The error overlay's text: selectable; a click that selects nothing
    /// dismisses the overlay.
    #[unsafe(super(NSTextView, NSText, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = u64]
    #[name = "NshDevErrorText"]
    struct ErrorText;

    unsafe impl NSObjectProtocol for ErrorText {}

    impl ErrorText {
        /// A click in an inactive window dismisses too (the app's views
        /// take first clicks as well).
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            // NSTextView tracks the mouse until it goes up.
            // SAFETY: NSTextView's own handling.
            let _: () = unsafe { msg_send![super(self), mouseDown: event] };
            if self.selectedRange().length == 0
                && let Some(ui) = session(*self.ivars())
            {
                hide_error(&ui);
            }
        }
    }
);

define_class!(
    /// The error overlay: takes every click (the app below gets none while
    /// it shows); a click outside the text dismisses it.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = u64]
    #[name = "NshDevError"]
    struct ErrorView;

    unsafe impl NSObjectProtocol for ErrorView {}

    impl ErrorView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            if let Some(ui) = session(*self.ivars()) {
                hide_error(&ui);
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, _event: &NSEvent) {}
    }
);

define_class!(
    /// The error overlay's Copy button: puts the title and message on the
    /// pasteboard (selecting a long stack trace by hand is error-prone).
    #[unsafe(super(NSButton, NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = String]
    #[name = "NshDevErrorCopy"]
    struct CopyButton;

    unsafe impl NSObjectProtocol for CopyButton {}

    impl CopyButton {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(copyError:))]
        fn copy_error(&self, _sender: Option<&AnyObject>) {
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            // SAFETY: an immutable AppKit constant.
            pasteboard.setString_forType(&NSString::from_str(self.ivars()), unsafe {
                NSPasteboardTypeString
            });
            set_copy_label(self, "Copied");
        }

        /// The default arrow, as over any button: the text view around it
        /// would otherwise show its I-beam.
        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            self.addCursorRect_cursor(self.bounds(), &NSCursor::arrowCursor());
        }
    }
);

/// Sets the Copy button's label: quiet text, no bezel, readable on the
/// overlay's dark fill.
fn set_copy_label(button: &NSButton, label: &str) {
    let title = NSMutableAttributedString::from_nsstring(&NSString::from_str(label));
    let whole = NSRange::new(0, label.encode_utf16().count());
    // SAFETY: AppKit's attribute name and weight constants.
    unsafe {
        title.addAttribute_value_range(
            NSForegroundColorAttributeName,
            &NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.7),
            whole,
        );
        title.addAttribute_value_range(
            NSFontAttributeName,
            &NSFont::systemFontOfSize_weight(11.0, NSFontWeightSemibold),
            whole,
        );
    }
    button.setAttributedTitle(&title);
}

/// Adds the Copy button for `text` to `view` (the error text, flipped),
/// on the title's line just after it: it scrolls with the text and keeps
/// clear of the window's corners, where a custom title bar puts its
/// buttons.
fn add_copy_button(view: &NSTextView, title_len: usize, text: String, mtm: MainThreadMarker) {
    let button = CopyButton::alloc(mtm).set_ivars(text);
    // SAFETY: NSButton's designated initializer.
    let button: Retained<CopyButton> =
        unsafe { msg_send![super(button), initWithFrame: NSRect::ZERO] };
    button.setBordered(false);
    set_copy_label(&button, "Copy");
    // SAFETY: the button is its own target (controls do not retain their
    // target) and implements the action.
    unsafe {
        button.setTarget(Some(&button));
        button.setAction(Some(sel!(copyError:)));
    }
    button.sizeToFit();
    // The title's line, in the text view's (flipped) coordinates.
    // SAFETY: plain getters; the text view keeps both.
    let line = unsafe {
        match (view.layoutManager(), view.textContainer()) {
            (Some(layout), Some(container)) => {
                let glyphs = layout.glyphRangeForCharacterRange_actualCharacterRange(
                    NSRange::new(0, title_len),
                    std::ptr::null_mut(),
                );
                layout.boundingRectForGlyphRange_inTextContainer(glyphs, &container)
            }
            _ => NSRect::ZERO,
        }
    };
    let origin = view.textContainerOrigin();
    let size = NSSize::new(
        button.frame().size.width.max(52.0),
        button.frame().size.height,
    );
    button.setFrame(NSRect::new(
        NSPoint::new(
            origin.x + line.origin.x + line.size.width + 12.0,
            origin.y + line.origin.y + (line.size.height - size.height) / 2.0,
        ),
        size,
    ));
    view.addSubview(&button);
}

/// Shows `title` and `message` over the whole app; a click dismisses it
/// (unless it selected text to copy). `prose` wraps the message to the
/// view; otherwise its lines are kept (code frames, stack traces) and it
/// scrolls sideways.
fn show_error(ui: &Rc<RefCell<DevUi>>, title: &str, message: &str, prose: bool) {
    hide_error(ui);
    let (view, key) = {
        let ui = ui.borrow();
        (ui.view.upgrade(), ui.key)
    };
    let Some(view) = view else { return };
    // A hidden window (held for the app, or hidden by it) shows the error.
    crate::app::dev_error_shown(view.surface());
    let container = view.container();
    let mtm = MainThreadMarker::new().expect("main thread");
    let bounds = container.bounds();
    let fill =
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;

    let overlay = ErrorView::alloc(mtm).set_ivars(key);
    // SAFETY: NSView's designated initializer.
    let overlay: Retained<ErrorView> = unsafe { msg_send![super(overlay), initWithFrame: bounds] };
    let overlay: Retained<NSView> = Retained::into_super(overlay);
    overlay.setAutoresizingMask(fill);
    overlay.setWantsLayer(true);
    if let Some(layer) = overlay.layer() {
        // Opaque: the app's own text must not show through the message.
        let dark = NSColor::colorWithSRGBRed_green_blue_alpha(0.118, 0.122, 0.133, 1.0);
        layer.setBackgroundColor(Some(&dark.CGColor()));
    }

    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), overlay.bounds());
    scroll.setAutoresizingMask(fill);
    scroll.setDrawsBackground(false);
    scroll.setHasVerticalScroller(true);
    scroll.setHasHorizontalScroller(!prose);
    scroll.setAutohidesScrollers(true);

    let text = ErrorText::alloc(mtm).set_ivars(key);
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), scroll.contentSize());
    // SAFETY: NSTextView's designated initializer.
    let text: Retained<ErrorText> = unsafe { msg_send![super(text), initWithFrame: frame] };
    text.setEditable(false);
    text.setSelectable(true);
    text.setDrawsBackground(false);
    text.setRichText(false);
    text.setTextContainerInset(NSSize::new(16.0, 20.0));
    text.setVerticallyResizable(true);
    text.setMaxSize(NSSize::new(f64::MAX, f64::MAX));
    text.setMinSize(frame.size);
    if prose {
        text.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    } else {
        // As wide as its longest line (`sizeToFit` below), so it scrolls
        // sideways to the ends of long lines.
        text.setHorizontallyResizable(true);
        // SAFETY: a plain getter; the text view keeps its container.
        if let Some(c) = unsafe { text.textContainer() } {
            c.setWidthTracksTextView(false);
            c.setContainerSize(NSSize::new(f64::MAX, f64::MAX));
        }
    }

    let hint = "Click to dismiss · Cmd+R to reload";
    let all = format!("{title}\n\n{message}\n\n{hint}");
    text.setString(&NSString::from_str(&all));
    let units = |s: &str| s.encode_utf16().count();
    let title_len = units(title);
    let message_at = title_len + 2;
    let hint_at = message_at + units(message) + 2;
    // SAFETY: plain getters; AppKit's attribute name and weight constants.
    unsafe {
        if let Some(storage) = text.textStorage() {
            let whole = NSRange::new(0, units(&all));
            let ranges = [
                (
                    NSRange::new(0, title_len),
                    NSFont::systemFontOfSize_weight(14.0, NSFontWeightSemibold),
                ),
                (
                    NSRange::new(message_at, units(message)),
                    NSFont::monospacedSystemFontOfSize_weight(11.0, NSFontWeightRegular),
                ),
                (
                    NSRange::new(hint_at, units(hint)),
                    NSFont::systemFontOfSize_weight(11.0, NSFontWeightRegular),
                ),
            ];
            storage.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::whiteColor(),
                whole,
            );
            for (range, font) in ranges {
                storage.addAttribute_value_range(NSFontAttributeName, &font, range);
            }
            // The title alone says it is an error, in a soft red.
            storage.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.42, 0.42, 1.0),
                NSRange::new(0, title_len),
            );
            storage.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.7),
                NSRange::new(hint_at, units(hint)),
            );
        }
    }
    text.sizeToFit();
    scroll.setDocumentView(Some(&text));
    add_copy_button(&text, title_len, format!("{title}\n\n{message}"), mtm);
    overlay.addSubview(&scroll);
    container.addSubview(&overlay);
    // Cmd+C copies the selected text.
    if let Some(window) = container.window() {
        let responder: &NSResponder = &text;
        let _ = crate::popup::make_first_responder(&window, Some(responder));
    }
    ui.borrow_mut().error = Some(overlay);
    // The status line stays above the overlay.
    if let Some((pill, _)) = &ui.borrow().status {
        container.addSubview(pill);
    }
}

fn hide_error(ui: &RefCell<DevUi>) {
    if let Some(error) = ui.borrow_mut().error.take() {
        error.removeFromSuperview();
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
    use super::asset_base;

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
    }
}
