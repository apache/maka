//! An overlay under a button at the top of a window flush with the menu bar
//! stays its offset below the button (#6657). Its panel holds room around
//! the overlay for its shadow and for motion; that clear room crossed the
//! menu bar, and AppKit's frame constraint moved the whole panel, the
//! overlay with it, down below the menu bar: a card with a `0 12px 32px`
//! shadow opened 34 points too low. The panel now keeps its frame
//! (`popup.rs`, `PopupPanel`'s `constrainFrameRect:toScreen:`), and its room
//! on each side only fits what draws past that side.
//!
//! The window's top is its screen's visible frame's top, right under the
//! menu bar; the check measures the overlay's view on screen against the
//! button's bottom edge.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{element::overlay, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, rc::Retained},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSScreen, NSView,
        NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSSize},
};

const WIDTH: f64 = 320.0;
const HEIGHT: f64 = 240.0;

/// The button's top and height in the window, and the overlay's offset
/// below it.
const BUTTON_TOP: f32 = 8.0;
const BUTTON: f32 = 24.0;
const OFFSET: f32 = 6.0;

/// Set once the core placed the overlay.
static PLACED: AtomicBool = AtomicBool::new(false);

/// A button at the top of the window and a card below it, with a shadow
/// reaching far below it and less far above.
#[component]
fn Header() -> impl IntoElement {
    let button = element_ref();
    view()
        .size_full()
        .child(
            view()
                .element_ref(&button)
                .absolute()
                .left(px(40.0))
                .top(px(BUTTON_TOP))
                .w(px(80.0))
                .h(px(BUTTON))
                .bg(rgb(0xdbeafe))
                .child(text("Button")),
        )
        .child(
            overlay()
                .anchor(&button)
                .placement(Placement::Bottom)
                .offset(px(OFFSET))
                .on_position(|_: &OverlayPosition| PLACED.store(true, Ordering::SeqCst))
                .child(
                    view()
                        .w(px(160.0))
                        .h(px(80.0))
                        .bg(rgb(0xfde68a))
                        .shadow([BoxShadow {
                            offset_x: px(0.0),
                            offset_y: px(12.0),
                            blur: px(32.0),
                            spread: px(0.0),
                            color: rgba(0x00000029).into(),
                            inset: false,
                        }])
                        .child(text("Popover")),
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
fn until(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        pump(10);
    }
    true
}

/// The visible overlay panel above `window`, if any.
fn panel_of(window: &NSWindow) -> Option<Retained<NSWindow>> {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .find(|w| w.isVisible() && w.parentWindow().as_deref() == Some(window))
}

/// The overlay's view on screen: the one view its panel's content view
/// holds.
fn overlay_on_screen(panel: &NSWindow) -> NSRect {
    let host = panel.contentView().expect("the panel's content view");
    let views = host.subviews();
    let view: Retained<NSView> = views.firstObject().expect("the overlay's view");
    panel.convertRectToScreen(view.convertRect_toView(view.bounds(), None))
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    if app.activationPolicy() == NSApplicationActivationPolicy::Prohibited {
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
    app.finishLaunching();
    let screen = NSScreen::mainScreen(mtm).expect("a screen");
    let (frame, visible) = (screen.frame(), screen.visibleFrame());
    let menu_bar = frame.origin.y + frame.size.height - (visible.origin.y + visible.size.height);
    if menu_bar < 1.0 {
        println!("overlay_menu_bar: skipped, the main screen shows no menu bar");
        return;
    }
    let top = visible.origin.y + visible.size.height;
    PLACED.store(false, Ordering::SeqCst);
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(
                NSPoint::new(visible.origin.x + 200.0, top - HEIGHT),
                NSSize::new(WIDTH, HEIGHT),
            ),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { window.setReleasedWhenClosed(false) };
    let options = platform::AppOptions {
        size: (WIDTH as i32, HEIGHT as i32),
        ..Default::default()
    };
    let surface = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Header>()));
    crate::test_window::show_background(&window);
    let shown = until(|| PLACED.load(Ordering::SeqCst) && panel_of(&window).is_some());
    assert!(shown, "the overlay never showed in a panel");
    pump(200);
    let panel = panel_of(&window).expect("the overlay's panel");
    let window_top = window.frame().origin.y + window.frame().size.height;
    let button_bottom = window_top - f64::from(BUTTON_TOP + BUTTON);
    let overlay = overlay_on_screen(&panel);
    let gap = button_bottom - (overlay.origin.y + overlay.size.height);
    let panel_frame = panel.frame();
    println!(
        "overlay_menu_bar: menu bar {menu_bar}, window top {window_top}, panel top {} (over the visible top by {}), overlay {} points below its button",
        panel_frame.origin.y + panel_frame.size.height,
        panel_frame.origin.y + panel_frame.size.height - top,
        gap
    );
    surface.stop();
    window.close();
    pump(50);
    assert!(
        (gap - f64::from(OFFSET)).abs() < 0.5,
        "the overlay under a button at the top of a window flush with the menu bar is {gap} points below the button, not {OFFSET}"
    );
    println!("overlay_menu_bar: ok");
}
