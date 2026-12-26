//! The user's own mouse closes nothing in a test's app (`nsh test --target
//! macos`): neither a press in another app, which reaches this one through
//! a global event monitor, nor one in another of its windows is a press
//! outside its overlays. The test agent's presses still are, and so are
//! the user's in an app no test drives. A headless app, which nobody sees,
//! watches no other app at all.
//!
//! No press leaves this process: the check takes the place of AppKit's
//! global monitors, keeps their handlers and calls them as AppKit does for
//! a press in another app. Each case owns a process, as a host's test
//! session does.
//!
//! ```sh
//! NSH_USER_PRESSES_CHECK_ONLY=1 cargo test -p nsh-platform-macos --features dev --test native -- --ignored
//! ```

use std::{
    cell::RefCell,
    process::Command,
    ptr::NonNull,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use block2::{Block, RcBlock};
use dispatch2::DispatchQueue;
use nsh_core::{
    element::{desktop, overlay},
    prelude::*,
};
use nsh_dev::{DevServer, protocol::TestStep};
use nsh_platform_macos::{
    self as platform,
    objc2::{
        ClassType, MainThreadMarker, MainThreadOnly,
        rc::Retained,
        runtime::{AnyClass, AnyObject, Imp, Sel},
        sel,
    },
    objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType,
        NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSPoint, NSProcessInfo, NSRect, NSSize},
};

const CASE: &str = "NSH_USER_PRESSES_CASE";

/// How many presses outside the overlay heard.
static HEARD: AtomicUsize = AtomicUsize::new(0);
/// The test session of a case a test drives.
static SERVER: OnceLock<Arc<DevServer>> = OnceLock::new();

type Handler = Block<dyn Fn(NonNull<NSEvent>)>;
/// A global monitor the app asked for.
type Monitor = (NSEventMask, RcBlock<dyn Fn(NonNull<NSEvent>)>);

thread_local! {
    /// The global monitors the app asked for.
    static GLOBAL: RefCell<Vec<Monitor>> = const { RefCell::new(Vec::new()) };
    /// Another window of the app's, without a root view.
    static OTHER: RefCell<Option<Retained<NSWindow>>> = const { RefCell::new(None) };
}

/// In the place of `+addGlobalMonitorForEventsMatchingMask:handler:`: keeps
/// the handler and gives no monitor.
extern "C-unwind" fn add_global_monitor(
    _: &AnyClass,
    _: Sel,
    mask: NSEventMask,
    handler: &Handler,
) -> *mut AnyObject {
    GLOBAL.with_borrow_mut(|g| g.push((mask, handler.copy())));
    std::ptr::null_mut()
}

fn keep_global_monitors() {
    let method = NSEvent::class()
        .class_method(sel!(addGlobalMonitorForEventsMatchingMask:handler:))
        .expect("AppKit has the method");
    // SAFETY: the function has the method's signature, whose result may be
    // nil; no monitor exists yet.
    unsafe {
        method.set_implementation(std::mem::transmute::<
            extern "C-unwind" fn(&AnyClass, Sel, NSEventMask, &Handler) -> *mut AnyObject,
            Imp,
        >(add_global_monitor));
    }
}

fn content() -> impl IntoElement {
    let anchor = element_ref();
    view()
        .size_full()
        .bg(rgb(0xffffff))
        .child(view().element_ref(&anchor).w(px(80.0)).h(px(24.0)))
        .child(
            view()
                .test_id("page")
                .w(px(80.0))
                .h(px(24.0))
                .mt(px(120.0))
                .on_press(|| {}),
        )
        .child(
            overlay()
                .anchor(&anchor)
                .placement(Placement::Bottom)
                .on_press_outside(|_: &Point<Points>| {
                    HEARD.fetch_add(1, Ordering::SeqCst);
                })
                .child(view().w(px(80.0)).h(px(24.0)).bg(rgb(0xeecc88))),
        )
}

#[component]
fn Scene() -> impl IntoElement {
    desktop::window()
        .id("main")
        .title("User presses check")
        .default_size(size(px(240.0), px(200.0)))
        .content(content)
}

/// Runs `f` on the main thread, between its events.
fn on_main<R: Send>(f: impl FnOnce(MainThreadMarker) -> R + Send) -> R {
    let mut out = None;
    DispatchQueue::main().exec_sync(|| {
        out = Some(f(MainThreadMarker::new().expect("the main queue's thread")));
    });
    out.expect("the main queue ran it")
}

/// Waits for the overlay's panel, a child window of the app's.
fn wait_for_overlay() {
    let end = Instant::now() + Duration::from_secs(10);
    while !on_main(|mtm| {
        NSApplication::sharedApplication(mtm)
            .windows()
            .iter()
            .any(|w| w.isVisible() && w.parentWindow().is_some())
    }) {
        assert!(Instant::now() < end, "the overlay never showed");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn press(window: &NSWindow, kind: NSEventType) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        NSPoint::new(10.0, 10.0),
        NSEventModifierFlags::empty(),
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        0,
        1,
        1.0,
    )
    .expect("a mouse event")
}

/// What the overlay heard once the app handled what was sent to it.
fn heard() -> usize {
    std::thread::sleep(Duration::from_millis(300));
    on_main(|_| HEARD.swap(0, Ordering::SeqCst))
}

/// The user presses in another app; returns how many monitors of this one
/// heard it.
fn press_in_another_app() -> usize {
    on_main(|_| {
        let handlers: Vec<_> = GLOBAL.with_borrow(|g| {
            g.iter()
                .filter(|(mask, _)| mask.contains(NSEventMask::LeftMouseDown))
                .map(|(_, handler)| handler.clone())
                .collect()
        });
        OTHER.with_borrow(|other| {
            let event = press(
                other.as_ref().expect("the other window"),
                NSEventType::LeftMouseDown,
            );
            for handler in &handlers {
                handler.call((NonNull::from(&*event),));
            }
        });
        handlers.len()
    })
}

/// The user clicks in the app's other window.
fn click_other_window() {
    on_main(|mtm| {
        OTHER.with_borrow(|other| {
            let other = other.as_ref().expect("the other window");
            for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
                NSApplication::sharedApplication(mtm).postEvent_atStart(&press(other, kind), false);
            }
        });
    });
}

fn open_other_window(mtm: MainThreadMarker) {
    // SAFETY: a plain window made on the main thread, kept until the
    // process ends.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(40.0, 40.0), NSSize::new(60.0, 60.0)),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    crate::test_window::show_background(&window);
    OTHER.set(Some(window));
}

/// Presses as the user, then as the agent of `server`'s test session, and
/// prints what the overlay heard.
fn check(server: Option<&DevServer>) {
    let timeout = Duration::from_secs(15);
    if let Some(server) = server {
        let end = Instant::now() + Duration::from_secs(10);
        while !server.has_tester() {
            assert!(Instant::now() < end, "no host took the test session");
            std::thread::sleep(Duration::from_millis(10));
        }
        server
            .step(TestStep::Ready { timeout_ms: 10_000 }, timeout)
            .expect("the app rendered");
    }
    wait_for_overlay();
    on_main(open_other_window);
    heard();
    let monitors = press_in_another_app();
    let another_app = heard();
    click_other_window();
    let other_window = heard();
    let agent = server.map_or(0, |server| {
        let step = TestStep::Press {
            selector: "id:page".into(),
        };
        server.step(step, timeout).expect("the agent's press");
        heard()
    });
    println!(
        "monitors {monitors}, another app {another_app}, other window {other_window}, agent {agent}"
    );
}

#[allow(clippy::field_reassign_with_default)]
pub(super) fn run_case() {
    let case = std::env::var(CASE).expect("the case");
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(40));
        eprintln!("user presses check timed out");
        std::process::exit(2);
    });
    keep_global_monitors();
    let mut options = platform::AppOptions::default();
    options.title = "User presses check".into();
    options.background = true;
    options.headless = case == "headless";
    let source = if case == "app" {
        platform::AppSource::Rust(platform::Root::of::<Scene>())
    } else {
        platform::set_root(platform::Root::of::<Scene>);
        let server =
            Arc::new(DevServer::start("127.0.0.1:0".parse().unwrap(), "", None, |_| {}).unwrap());
        server.test_session();
        server.publish_root();
        let url = format!("ws://{}/ws", server.local_addr());
        let _ = SERVER.set(server);
        platform::AppSource::DevServer(url)
    };
    std::thread::spawn(move || {
        // A failed step ends the process, not only this thread.
        let done = std::panic::catch_unwind(|| {
            check(SERVER.get().map(|server| &**server));
        });
        std::process::exit(if done.is_ok() { 0 } else { 1 });
    });
    let _ = platform::run_app(source, options);
    panic!("the check ends the process");
}

fn output_of(case: &str) -> String {
    let output = Command::new(std::env::current_exe().unwrap())
        .arg("--ignored")
        .env(CASE, case)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{case}: {stdout}\n{stderr}");
    stdout
}

pub(super) fn run() {
    for (case, expected) in [
        ("app", "monitors 1, another app 1, other window 1, agent 0"),
        ("test", "monitors 1, another app 0, other window 0, agent 1"),
        (
            "headless",
            "monitors 0, another app 0, other window 0, agent 1",
        ),
    ] {
        let stdout = output_of(case);
        assert!(
            stdout.contains(expected),
            "{case}: {stdout}, not {expected}"
        );
    }
    println!("user_presses: only the agent's presses are outside a test's overlays");
}
