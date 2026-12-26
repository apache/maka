//! The tooltip of a button over the Dock, in a window above the Dock, stays
//! next to the button (`popup.rs`, `overlay_area`). A window's anchored
//! overlays are placed in the part of its screen that nothing of the
//! system's covers at the window's level. That part used to be the screen's
//! visible frame (the menu bar and the Dock left out) whatever the level, so
//! in a screenshot tool's full-screen window above the Dock, the tooltip of
//! a toolbar button over the Dock was pushed up past the Dock's top edge,
//! away from the button. Its overlays now reach the screen's edge there; a
//! window at the normal level, which the Dock covers, keeps them clear of
//! it.
//!
//! The window covers the bottom of a screen whose Dock is at its bottom, the
//! button inside the Dock's strip and its overlay above it: in the window
//! above the Dock the overlay is its offset above the button, over the Dock,
//! in a panel at the window's level; in a normal window it is moved up clear
//! of the Dock. The check says so and does nothing when no screen has the
//! Dock at its bottom (hidden, or on a side).
//!
//! The Dock's strip is read as each overlay is placed: a full Dock shrinks
//! as an app's icon joins it, so the check keeps the process out of the Dock
//! when nothing has put it there.

use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{element::overlay, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, rc::Retained},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSNormalWindowLevel,
        NSScreen, NSStatusWindowLevel, NSWindow, NSWindowLevel, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSSize},
};

/// The window's width, and its height above the Dock's strip.
const WIDTH: f64 = 240.0;
const ABOVE_STRIP: f64 = 80.0;

/// The button's height and its bottom's distance from the screen's bottom:
/// inside the Dock's strip, which [`run`] makes sure of.
const BUTTON: f32 = 24.0;
const BUTTON_BOTTOM: f32 = 8.0;

/// The overlay's gap to the button and the distance it keeps from the
/// screen's edges.
const GAP: f32 = 4.0;
const MARGIN: f32 = 4.0;

/// The overlay's bottom edge in the root view (`onPosition`), as `f32`
/// bits; `u32::MAX` until it is placed.
static OVERLAY_BOTTOM: AtomicU32 = AtomicU32::new(u32::MAX);

/// A button near the bottom of the window and its overlay above it.
#[component]
fn Toolbar() -> impl IntoElement {
    let button = element_ref();
    view()
        .size_full()
        .child(
            view()
                .element_ref(&button)
                .absolute()
                .left(px(40.0))
                .bottom(px(BUTTON_BOTTOM))
                .w(px(80.0))
                .h(px(BUTTON))
                .bg(rgb(0xdbeafe))
                .child(text("Button")),
        )
        .child(
            overlay()
                .anchor(&button)
                .placement(Placement::Top)
                .offset(px(GAP))
                .margin(px(MARGIN))
                .on_position(move |p: &OverlayPosition| {
                    let bottom = p.bounds.origin.y.0 + p.bounds.size.height.0;
                    OVERLAY_BOTTOM.store(bottom.to_bits(), Ordering::SeqCst);
                })
                .child(
                    view()
                        .w(px(120.0))
                        .h(px(28.0))
                        .bg(rgb(0xfde68a))
                        .child(text("Tooltip")),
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

/// Where the overlay of a window went.
struct Placed {
    /// Its gap to the button.
    gap: f32,
    /// How far its bottom edge is above the Dock's top edge, as the screen's
    /// visible frame had it then: negative over the Dock.
    above_dock: f64,
    /// Its panel's level.
    panel_level: NSWindowLevel,
}

/// Where the overlay of a window at `level`, `height` tall from the bottom
/// of the screen at `x`, goes.
fn place_at(level: NSWindowLevel, x: f64, bottom: f64, height: f64) -> Placed {
    let mtm = MainThreadMarker::new().unwrap();
    OVERLAY_BOTTOM.store(u32::MAX, Ordering::SeqCst);
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(x, bottom), NSSize::new(WIDTH, height)),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { window.setReleasedWhenClosed(false) };
    // The level before the content: the first batch tells the core the area.
    window.setLevel(level);
    let options = platform::AppOptions {
        size: (WIDTH as i32, height as i32),
        ..Default::default()
    };
    let surface = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Toolbar>()));
    crate::test_window::show_background(&window);
    // The panel opens once the core has the area and places the overlay in it.
    let placed =
        until(|| OVERLAY_BOTTOM.load(Ordering::SeqCst) != u32::MAX && panel_of(&window).is_some());
    assert!(placed, "level {level}: the overlay never showed in a panel");
    pump(200);
    let panel = panel_of(&window).expect("the overlay's panel");
    let overlay_bottom = f32::from_bits(OVERLAY_BOTTOM.load(Ordering::SeqCst));
    let button_top = height as f32 - BUTTON_BOTTOM - BUTTON;
    let frame = window.frame();
    let dock_top = window
        .screen()
        .expect("the window's screen")
        .visibleFrame()
        .origin
        .y;
    let found = Placed {
        gap: button_top - overlay_bottom,
        above_dock: frame.origin.y + frame.size.height - f64::from(overlay_bottom) - dock_top,
        panel_level: panel.level(),
    };
    surface.stop();
    window.close();
    pump(50);
    found
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    // An app prohibited from showing windows (a bare test binary) becomes an
    // accessory: one with no Dock icon. A process the other checks made a
    // regular app keeps its icon, which joined the Dock before.
    if app.activationPolicy() == NSApplicationActivationPolicy::Prohibited {
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
    app.finishLaunching();
    // A screen with the Dock at its bottom, its strip taller than the button
    // and its overlay's distance to the screen's edge.
    let needed = f64::from(BUTTON_BOTTOM + BUTTON + MARGIN) + 8.0;
    let screens = NSScreen::screens(mtm);
    let Some((frame, visible)) = screens.iter().find_map(|s| {
        let (frame, visible) = (s.frame(), s.visibleFrame());
        (visible.origin.y - frame.origin.y >= needed).then_some((frame, visible))
    }) else {
        println!(
            "overlay_above_dock: skipped, no screen has the Dock at its bottom (hidden, or on a side)"
        );
        return;
    };
    let x = visible.origin.x + 200.0;
    let strip = visible.origin.y - frame.origin.y;
    let height = strip + ABOVE_STRIP;

    let above = place_at(NSStatusWindowLevel, x, frame.origin.y, height);
    let gap = above.gap;
    assert!(
        (gap - GAP).abs() < 0.5,
        "the overlay of a window above the Dock is {gap} points above its button, not {GAP}: kept clear of the Dock it covers"
    );
    assert!(
        above.above_dock < 0.0,
        "the overlay of a window above the Dock is not over the Dock ({} points above it)",
        above.above_dock
    );
    assert_eq!(
        above.panel_level, NSStatusWindowLevel,
        "the overlay's panel is not at its window's level, so the Dock may cover it"
    );

    // Clear of the Dock by its margin.
    let normal = place_at(NSNormalWindowLevel, x, frame.origin.y, height);
    assert!(
        normal.above_dock >= f64::from(MARGIN) - 0.5,
        "the overlay of a normal window is {} points above the Dock's top edge, not clear of it by its margin ({MARGIN}); {} points above its button",
        normal.above_dock,
        normal.gap
    );
    println!("overlay_above_dock: ok");
}
