//! A window keeps its active look while a view in one of its overlays'
//! panels has the keyboard focus (#5958). A desktop menu focuses the item
//! under the pointer, which makes the overlay's panel the key window
//! (`popup.rs`, `make_first_responder`); moving off the item gives the key
//! back to the window. The window stayed the main window but lost its key
//! appearance each time, so its title bar buttons flickered between their
//! colors and grey as the pointer crossed the items. The panel shares its
//! parent's key state, as AppKit's own popover windows do: the window
//! keeps `_hasKeyAppearance` while the keyboard is in its panel.
//!
//! A process started from a terminal may never be the active app
//! (activation is cooperative); no window has the key appearance then, so
//! the window's appearance is checked only while the app is active (the
//! check says so when it is not). The panel's answer to AppKit is checked
//! either way.

use std::{
    sync::atomic::{AtomicU8, Ordering},
    time::{Duration, Instant},
};

use nsh_base::popover;
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSSize, NSString},
};

/// The window's content, 420 × 320 points.
const VIEWPORT: (f64, f64) = (420.0, 320.0);

/// Which item the page focuses next: 1 or 2, 3 blurs the focused one, 0
/// leaves the focus as it is.
static FOCUS: AtomicU8 = AtomicU8::new(0);

/// A popover open at first with two focusable items, as a menu's list.
#[component]
fn Items() -> impl IntoElement {
    let first = element_ref();
    let second = element_ref();
    set_interval(Duration::from_millis(5), move || {
        match FOCUS.swap(0, Ordering::SeqCst) {
            1 => first.focus(),
            2 => second.focus(),
            3 => {
                first.blur();
                second.blur();
            }
            _ => {}
        }
    });
    let item = |id: &'static str, node: &ElementRef| {
        view()
            .element_ref(node)
            .test_id(id)
            .focusable(true)
            .w(px(160.0))
            .h(px(24.0))
            .child(text(id))
    };
    view().size_full().p(px(20.0)).child(
        popover()
            .default_open(true)
            .placement(Placement::Bottom)
            .trigger(view().w(px(80.0)).h(px(24.0)).child(text("Menu")))
            .child(
                view()
                    .p(px(6.0))
                    .bg(rgb(0xffffff))
                    .child(item("first", &first))
                    .child(item("second", &second)),
            ),
    )
}

/// Runs the app's events for `ms`.
fn pump(ms: u64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let deadline = Instant::now() + Duration::from_millis(ms);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { platform::objc2_foundation::NSDefaultRunLoopMode };
    while Instant::now() < deadline {
        if let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            platform::objc2_app_kit::NSEventMask::Any,
            Some(&NSDate::dateWithTimeIntervalSinceNow(0.005)),
            mode,
            true,
        ) {
            app.sendEvent(&e);
        }
        app.updateWindows();
    }
}

/// Runs the app until `done` holds, for at most five seconds.
fn until(what: &str, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        if Instant::now() >= deadline {
            eprintln!("popup_key_appearance: {what} never happened");
            return false;
        }
        pump(10);
    }
    true
}

/// The visible overlay panel above `main`, if any.
fn panel_of(main: &NSWindow) -> Option<Retained<NSWindow>> {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .find(|w| w.isVisible() && w.parentWindow().as_deref() == Some(main))
}

/// AppKit's own answer to whether `window` draws as the active window (its
/// title bar buttons colored): `-[NSWindow _hasKeyAppearance]`. Private,
/// read by this check only.
fn has_key_appearance(window: &NSWindow) -> bool {
    // SAFETY: a BOOL getter every NSWindow answers since macOS 10.6.
    unsafe { msg_send![window, _hasKeyAppearance] }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    // A bare test binary is no regular app until told so, and never
    // becomes the active app.
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    app.finishLaunching();
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(
                NSPoint::new(240.0, 240.0),
                NSSize::new(VIEWPORT.0, VIEWPORT.1),
            ),
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH popup key appearance"));
    let options = platform::AppOptions {
        size: (VIEWPORT.0 as i32, VIEWPORT.1 as i32),
        ..Default::default()
    };
    let surface: std::rc::Rc<platform::AppView> = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Items>()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    let shown = until("the popover's panel", || panel_of(&window).is_some());
    assert!(shown, "the popover never showed in a panel");
    let panel = panel_of(&window).unwrap();
    // What AppKit asks the panel for its parent's appearance, active or
    // not: the panel's key state is its window's.
    // SAFETY: a BOOL getter every NSWindow answers since macOS 10.6.
    let shares: bool = unsafe { msg_send![&*panel, _sharesParentKeyState] };
    assert!(
        shares,
        "the popover's panel does not share its window's key state"
    );
    if !until("the app becoming active", || {
        app.isActive() && window.isKeyWindow()
    }) {
        println!(
            "popup_key_appearance: skipped, the app is not active (start it from a desktop session)"
        );
        surface.stop();
        window.close();
        return;
    }

    let mut failures = Vec::new();
    // As the pointer crosses the items: each takes the focus, the last
    // gives it back.
    for (step, expect_panel_key) in [(1, true), (2, true), (3, false), (1, true), (3, false)] {
        FOCUS.store(step, Ordering::SeqCst);
        let moved = until("the keyboard moving", || {
            panel.isKeyWindow() == expect_panel_key
        });
        let case = match step {
            1 => "first item focused",
            2 => "second item focused",
            _ => "item blurred",
        };
        if !moved {
            failures.push(format!(
                "{case}: the panel is {}the key window",
                if expect_panel_key { "not " } else { "still " }
            ));
            continue;
        }
        pump(30);
        if !window.isMainWindow() {
            failures.push(format!("{case}: the window is no longer the main window"));
        }
        if !has_key_appearance(&window) {
            failures.push(format!(
                "{case}: the window lost its key appearance (its title bar buttons turn grey)"
            ));
        }
    }

    surface.stop();
    window.close();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!(
        "popup_key_appearance: the window keeps its key appearance while its overlay's panel has the keyboard"
    );
}
