//! A window's `capture` attribute (#7141) is its `NSWindow.sharingType`:
//! `false` is `NSWindowSharingNone`, which leaves it out of what other
//! processes read of the screen (screenshots, recordings, screen sharing);
//! `true` is the default `NSWindowSharingReadOnly`. A window opening with
//! `capture: false` is left out from its first frame, and `WindowRef.set`
//! turns it back and forth. An overlay shown past the window's edges (a
//! popover, a menu, a tooltip) is in a panel of its own, which AppKit does
//! not leave out with its parent: it follows the window, as it opens and
//! while it shows.
//!
//! The check reads `kCGWindowSharingState`, the state WindowServer keeps
//! and other processes act on, not the `NSWindow.sharingType` getter: on
//! macOS 27.2, for an app started by LaunchServices or launchd, the getter
//! stays at `.none` once the window has left the default, and WindowServer
//! refuses to go back to "none" after the window was put back in captures.
//! A window opening with `capture: false`, and a single `true` after it,
//! work everywhere; the last `false` is reported, not failed, when macOS
//! refuses it.
//!
//! With `NSH_WINDOW_CAPTURE_HOLD_MS` set, the check keeps the window on the
//! screen that long at each step and prints its window number, to look at
//! with `screencapture -l <number>` from outside.

use std::{
    ffi::c_void,
    sync::atomic::{AtomicU8, Ordering::SeqCst},
    time::{Duration, Instant},
};

use nsh_core::{
    desktop::WindowAttributes,
    element::{desktop, overlay},
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, rc::Retained, runtime::AnyObject},
    objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSEventMask, NSWindow, NSWindowSharingType,
        NSWindowStyleMask,
    },
    objc2_foundation::{
        NSArray, NSDate, NSDefaultRunLoopMode, NSDictionary, NSNumber, NSPoint, NSRect, NSSize,
        NSString,
    },
};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *mut c_void;
}

/// `kCGWindowListOptionIncludingWindow`.
const INCLUDING_WINDOW: u32 = 1 << 3;

const TITLE: &str = "NSH window capture";

/// Which `capture` the app sets next (0: none yet, 1: `true`, 2: `false`).
static STEP: AtomicU8 = AtomicU8::new(0);
/// The last step the app applied.
static APPLIED: AtomicU8 = AtomicU8::new(0);

#[component]
fn Content() -> impl IntoElement {
    let window = desktop::current_window();
    let button = element_ref();
    set_interval(Duration::from_millis(10), move || {
        let want = STEP.load(SeqCst);
        if want == APPLIED.load(SeqCst) {
            return;
        }
        let mut attrs = WindowAttributes::default();
        attrs.capture = Some(want == 1);
        window.set(attrs);
        APPLIED.store(want, SeqCst);
    });
    view()
        .flex_1()
        .bg(rgb(0xdc2626))
        .child(text("Not in captures").text_size(px(18.0)))
        .child(
            view()
                .element_ref(&button)
                .w(px(80.0))
                .h(px(24.0))
                .bg(rgb(0xffffff)),
        )
        .child(
            overlay()
                .anchor(&button)
                .placement(Placement::Bottom)
                .child(view().w(px(160.0)).h(px(48.0)).bg(rgb(0xfde68a))),
        )
}

#[component]
fn CaptureApp() -> impl IntoElement {
    let mut attrs = WindowAttributes::default();
    attrs.capture = Some(false);
    desktop::window()
        .id("capture")
        .title(TITLE)
        .default_size(size(px(320.0), px(200.0)))
        .attributes(attrs)
        .content(content)
}

fn pump(ms: u64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let deadline = Instant::now() + Duration::from_millis(ms);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { NSDefaultRunLoopMode };
    while Instant::now() < deadline {
        if let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&NSDate::dateWithTimeIntervalSinceNow(0.005)),
            mode,
            true,
        ) {
            app.sendEvent(&event);
        }
        app.updateWindows();
    }
}

fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        pump(10);
    }
}

/// Keeps `window` on the screen to look at from outside.
fn hold(window: &NSWindow, step: &str) {
    if let Some(ms) = std::env::var("NSH_WINDOW_CAPTURE_HOLD_MS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        println!(
            "window_capture: {step}: window number {}, sharing type {}, WindowServer {}",
            window.windowNumber(),
            window.sharingType().0,
            server_sharing(window)
        );
        pump(ms);
    }
}

/// The window's `kCGWindowSharingState` in WindowServer: 0 is none (out of
/// captures), 1 read-only, 2 read-write.
fn server_sharing(window: &NSWindow) -> i64 {
    let number = window.windowNumber() as u32;
    // SAFETY: a "Copy" call returns a +1 CFArray of CFDictionary, toll-free
    // bridged to `NSArray<NSDictionary>`.
    let list: Retained<NSArray<NSDictionary<NSString, AnyObject>>> = unsafe {
        let raw = CGWindowListCopyWindowInfo(INCLUDING_WINDOW, number);
        Retained::from_raw(raw.cast()).expect("WindowServer listed no windows")
    };
    let info = list
        .firstObject()
        .expect("WindowServer does not know the window");
    let state = info
        .objectForKey(&NSString::from_str("kCGWindowSharingState"))
        .expect("the window has no sharing state");
    state
        .downcast::<NSNumber>()
        .expect("the sharing state is a number")
        .integerValue() as i64
}

fn apply_step(step: u8) {
    STEP.store(step, SeqCst);
    until(&format!("step {step}"), || {
        (APPLIED.load(SeqCst) == step).then_some(())
    });
    // The commit reaches AppKit on the main queue.
    pump(120);
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();

    // SAFETY: the window is created on the main thread.
    let host = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(120.0, 120.0), NSSize::new(200.0, 120.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained until `host.close()` below.
    unsafe { host.setReleasedWhenClosed(false) };
    host.setTitle(&NSString::from_str("NSH window capture host"));
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (200, 120),
            ..Default::default()
        },
    );
    host.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<CaptureApp>()));

    let window: Retained<NSWindow> = until("the app's window", || {
        app.windows()
            .iter()
            .find(|w| w.title().to_string() == TITLE && w.isVisible())
    });
    pump(120);
    assert_eq!(
        window.sharingType(),
        NSWindowSharingType::None,
        "a window opening with `capture: false` is in captures"
    );
    assert_eq!(
        server_sharing(&window),
        0,
        "WindowServer has a window opening with `capture: false` in captures"
    );
    let panel: Retained<NSWindow> = until("the overlay's panel", || {
        app.windows()
            .iter()
            .find(|w| w.isVisible() && w.parentWindow().as_deref() == Some(&*window))
    });
    pump(120);
    assert_eq!(
        server_sharing(&panel),
        0,
        "an overlay of a window with `capture: false` is in captures"
    );
    // The host never asked: it keeps the default.
    assert_eq!(host.sharingType(), NSWindowSharingType::ReadOnly);
    hold(&window, "opened with capture: false");

    apply_step(1);
    assert_eq!(
        server_sharing(&window),
        1,
        "`capture: true` did not put the window back in captures"
    );
    assert_eq!(
        server_sharing(&panel),
        1,
        "`capture: true` did not put the window's overlay back in captures"
    );
    // The getter reading `.none` here is the mark of the macOS behaviour
    // in the module docs; only then may the last step stay in captures.
    let stale_getter = window.sharingType() != NSWindowSharingType::ReadOnly;
    hold(&window, "capture: true");

    apply_step(2);
    match server_sharing(&window) {
        0 => {}
        // macOS 27.2 refuses to take a window out of captures again after
        // it was put back (see the module docs); the website says so.
        1 if stale_getter => println!(
            "window_capture: macOS kept the window in captures after `capture: false` \
             followed `capture: true` (getter {})",
            window.sharingType().0
        ),
        state => panic!("`capture: false` left the window at sharing state {state}"),
    }
    assert_eq!(
        server_sharing(&panel),
        server_sharing(&window),
        "the overlay does not follow its window's `capture: false`"
    );
    hold(&window, "capture: false");

    surface.stop();
    host.close();
    pump(50);
    println!("window_capture: ok");
}
