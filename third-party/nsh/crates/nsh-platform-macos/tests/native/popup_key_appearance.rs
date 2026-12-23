//! A window keeps its active look while a view in one of its overlays'
//! panels has the keyboard focus (#5958). A desktop menu focuses the item
//! under the pointer, which makes the overlay's panel the key window
//! (`popup.rs`, `make_first_responder`); moving off the item blurs it.
//! The window stayed the main window but lost its key appearance each
//! time the panel took the key, so its title bar buttons flickered between
//! their colors and grey as the pointer crossed the items. The panel shares
//! its parent's key state, as AppKit's own popover windows do: the window
//! keeps `_hasKeyAppearance` while the keyboard is in its panel.
//!
//! The blur gave the key back to the window, and a panel that is not key
//! draws its glass (`NSGlassEffectView`) as an inactive window's: a flat
//! grey card between two items (#6943). A view of the overlay that lets
//! the focus go leaves it to the panel itself, which stays key and hands
//! its keys to the root view (Tab is checked).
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
    objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained, sel},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSEventModifierFlags, NSEventType, NSResponder, NSView, NSWindow, NSWindowStyleMask,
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
            .trigger(
                view()
                    .test_id("trigger")
                    .w(px(80.0))
                    .h(px(24.0))
                    .child(text("Menu")),
            )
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

/// Whether `responder` is the view with test id `id`.
fn responds(responder: Option<&NSResponder>, id: &str) -> bool {
    responder
        .and_then(|r| r.downcast_ref::<NSView>())
        .and_then(|v| v.accessibilityIdentifier())
        .is_some_and(|value| value.to_string() == id)
}

/// Whether `responder` is `window` itself: no view of it has the focus.
fn is_window(responder: Option<&NSResponder>, window: &NSWindow) -> bool {
    responder.is_some_and(|r| {
        std::ptr::eq(
            std::ptr::from_ref(r).cast::<u8>(),
            std::ptr::from_ref(window).cast(),
        )
    })
}

/// Presses Tab in `window`, the key window, as the keyboard does.
fn send_tab(window: &NSWindow) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let tab = NSString::from_str("\t");
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            &tab,
            &tab,
            false,
            48,
        )
        .expect("a key event");
        app.sendEvent(&event);
    }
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
    // `activate()` only asks since macOS 14: a test started from a
    // terminal would stay inactive.
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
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
    // As the pointer crosses the items: each takes the focus, and leaving
    // one gives it back. The panel stays the key window throughout: its
    // glass draws as an inactive window's while it is not (#6943).
    for step in [1, 2, 3, 1, 3] {
        FOCUS.store(step, Ordering::SeqCst);
        let case = match step {
            1 => "first item focused",
            2 => "second item focused",
            _ => "item blurred",
        };
        let moved = until("the focus moving", || {
            let responder = panel.firstResponder();
            match step {
                1 => responds(responder.as_deref(), "first"),
                2 => responds(responder.as_deref(), "second"),
                _ => is_window(responder.as_deref(), &panel),
            }
        });
        if !moved {
            failures.push(format!(
                "{case}: the panel's first responder did not follow"
            ));
            continue;
        }
        pump(30);
        if !panel.isKeyWindow() {
            failures.push(format!(
                "{case}: the panel is not the key window (the window is{} key)",
                if window.isKeyWindow() { "" } else { " not" }
            ));
        }
        if !window.isMainWindow() {
            failures.push(format!("{case}: the window is no longer the main window"));
        }
        if !has_key_appearance(&window) {
            failures.push(format!(
                "{case}: the window lost its key appearance (its title bar buttons turn grey)"
            ));
        }
    }
    // The Edit menu's actions reach the root view (in the window), as when
    // it is the window's first responder.
    // SAFETY: AppKit's responder chain lookup, on the main thread.
    let target = unsafe { app.targetForAction(sel!(copy:)) };
    let to_root = target
        .as_deref()
        .and_then(|t| t.downcast_ref::<NSView>())
        .is_some_and(|v| v.window().as_deref() == Some(&*window));
    if !to_root {
        failures.push("Copy after a blur: the root view does not take the action".into());
    }
    // With no view of the overlay focused, the panel hands its keys to the
    // root view, as the window would with the root its first responder:
    // Tab goes to the window's first stop, the trigger, where AppKit's own
    // key view loop of the panel would go to the first item.
    if let Some(key) = app.keyWindow() {
        send_tab(&key);
    }
    if !until("Tab focusing the trigger", || {
        responds(window.firstResponder().as_deref(), "trigger")
    }) {
        failures.push("Tab after a blur: the trigger did not take the focus".into());
    }

    surface.stop();
    window.close();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!(
        "popup_key_appearance: the window keeps its key appearance while its overlay's panel has the keyboard"
    );
}
