//! The development host's update prompt ("Update ready · Reload") under a
//! hidden title bar (#5605): it shows below the bar's strip, where a press
//! drags the window, and a click on it applies the build. Once with the
//! app's own window (`window().id("main")`), once with the host's window
//! the root's bar hides. Each case owns a process: the host connects to its
//! own dev server and runs until the check ends it.
//!
//! The press is sent through the window (`sendEvent:`), which reaches the
//! prompt wherever it is: the window server's own handling of a real press
//! in the title bar's strip does not run here, so the check asserts where
//! the prompt lies.
//!
//! ```sh
//! NSH_RELOAD_PROMPT_CHECK_ONLY=1 cargo test -p nsh-platform-macos --features dev --test native -- --ignored
//! ```

use std::{
    process::Command,
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    time::Duration,
};

use nsh_core::{
    desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::desktop,
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, Message, rc::Retained},
    objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSView, NSWindow},
    objc2_foundation::{NSPoint, NSProcessInfo},
};

const TITLE: &str = "Reload prompt check";
/// The app's bar: as tall as in #5605.
const BAR: f32 = 46.0;

static READY: AtomicBool = AtomicBool::new(false);

thread_local! {
    static SERVER: std::cell::RefCell<Option<nsh_dev::DevServer>> =
        const { std::cell::RefCell::new(None) };
}

fn case() -> String {
    std::env::var("NSH_RELOAD_PROMPT_CASE").unwrap()
}

fn hide_title_bar() {
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(Points(BAR));
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(bar);
    desktop::current_window().set(attributes);
}

#[component]
fn Content() -> impl IntoElement {
    hide_title_bar();
    set_timeout(Duration::from_millis(300), || READY.store(true, SeqCst));
    view().flex_1().child(text("Reload prompt check"))
}

#[component]
fn App() -> impl IntoElement {
    if case() == "window" {
        desktop::window()
            .id("main")
            .title(TITLE)
            .default_size(size(px(480.0), px(300.0)))
            .content(content)
            .into_element()
    } else {
        content().into_element()
    }
}

fn later(stage: usize) {
    dispatch2::DispatchQueue::main()
        .after(dispatch2::DispatchTime::NOW.time(200_000_000), move || {
            drive(stage)
        })
        .unwrap();
}

/// The window the app shows: its own (`window`), or the host's (`root`),
/// which this check orders in itself (the host keeps it out while no test
/// or developer brought it up).
fn main_window(app: &NSApplication) -> Option<Retained<NSWindow>> {
    let windows = app.windows();
    let ours = |w: &NSWindow| w.title().to_string() == TITLE;
    if case() == "root" {
        let window = windows.iter().find(|w| ours(w))?;
        if !window.isVisible() {
            window.orderFront(None);
        }
        return Some(window);
    }
    windows.iter().find(|w| ours(w) && w.isVisible())
}

/// The class of `view`, without the subclass key-value observing makes.
fn class_name(view: &NSView) -> String {
    let name = view.class().name().to_string_lossy().into_owned();
    name.strip_prefix("NSKVONotifying_")
        .map(str::to_owned)
        .unwrap_or(name)
}

/// The first view of class `name` under `view`.
fn find(view: &NSView, name: &str) -> Option<Retained<NSView>> {
    if class_name(view) == name {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|v| find(&v, name))
}

/// The view a point in `window` hits, as AppKit finds it for a click.
fn hit(window: &NSWindow, at: NSPoint) -> Option<Retained<NSView>> {
    let content = window.contentView()?;
    // SAFETY: the content view's superview (the frame view), which takes
    // window points.
    let frame = unsafe { content.superview() }?;
    frame.hitTest(at)
}

fn mouse(window: &NSWindow, kind: NSEventType, at: NSPoint) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        at,
        NSEventModifierFlags::empty(),
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        0,
        1,
        if kind == NSEventType::LeftMouseDown { 1.0 } else { 0.0 },
    )
    .expect("a mouse event")
}

fn drive(stage: usize) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let Some(window) = main_window(&app).filter(|_| READY.load(SeqCst)) else {
        later(stage);
        return;
    };
    let content = window.contentView().unwrap();
    let height = content.frame().size.height;
    match stage {
        0 => {
            // The host asks before applying a build: the prompt shows.
            SERVER.with(|s| s.borrow().as_ref().unwrap().restart_ready());
        }
        1 => {
            let Some(prompt) = find(&content, "NshDevReload") else {
                later(1);
                return;
            };
            // Window points: y grows upwards from the bottom.
            let rect = prompt.convertRect_toView(prompt.bounds(), None);
            let top = height - (rect.origin.y + rect.size.height);
            let center = NSPoint::new(
                rect.origin.x + rect.size.width / 2.0,
                rect.origin.y + rect.size.height / 2.0,
            );
            let hit_name = hit(&window, center).map(|v| class_name(&v));
            // A point of the strip beside the prompt: the app's root, which
            // drags the window from there (`input::window_drag`).
            let strip = NSPoint::new(rect.origin.x - 40.0, height - f64::from(BAR) / 2.0);
            let strip_name = hit(&window, strip).map(|v| class_name(&v));
            println!(
                "prompt top={top} bottom={} bar={BAR} hit={hit_name:?} strip hit={strip_name:?}",
                top + rect.size.height
            );
            assert!(
                top >= f64::from(BAR),
                "the prompt ({top}..{}) lies in the title bar's strip (0..{BAR})",
                top + rect.size.height
            );
            assert_eq!(hit_name.as_deref(), Some("NshDevReload"));
            assert_eq!(strip_name.as_deref(), Some("NshView"));
            // The button tracks the press until its release: queue the
            // release, then press.
            app.postEvent_atStart(&mouse(&window, NSEventType::LeftMouseUp, center), false);
            window.sendEvent(&mouse(&window, NSEventType::LeftMouseDown, center));
        }
        2 => {
            // Applying the build takes the prompt down.
            assert!(
                find(&content, "NshDevReload").is_none(),
                "the click did not reach the prompt"
            );
            println!("prompt applied");
            std::process::exit(0);
        }
        _ => unreachable!(),
    }
    later(stage + 1);
}

#[allow(clippy::field_reassign_with_default)]
pub(super) fn run_case() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(30));
        eprintln!("reload prompt check timed out");
        std::process::exit(2);
    });
    platform::set_root(platform::Root::of::<App>);
    let server =
        nsh_dev::DevServer::start("127.0.0.1:0".parse().unwrap(), "", None, |_| {}).unwrap();
    server.publish_root();
    let url = format!("ws://{}/ws", server.local_addr());
    SERVER.with(|slot| *slot.borrow_mut() = Some(server));
    later(0);
    let mut options = platform::AppOptions::default();
    options.title = TITLE.into();
    let _ = platform::run_app(platform::AppSource::DevServer(url), options);
    panic!("the check ends the process");
}

pub(super) fn run() {
    for case in ["window", "root"] {
        let output = Command::new(std::env::current_exe().unwrap())
            .arg("--ignored")
            .env("NSH_RELOAD_PROMPT_CASE", case)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{case}: {stdout}\n{stderr}");
        assert!(
            stdout.contains("prompt applied"),
            "{case}: {stdout}\n{stderr}"
        );
        println!(
            "reload_prompt: {case}: {}",
            stdout
                .lines()
                .find(|l| l.starts_with("prompt top"))
                .unwrap_or("")
        );
    }
}
