//! A mouse wheel on a `wheelMomentum` scroll view, with AppKit's own
//! events: one notch moves by the view's line and no farther, a fast run
//! goes farther than its lines and coasts on once it stops, and turning
//! back stops the coast. The window is ordered in without activating the
//! app, and the events go to the window directly.
use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use nsh_core::prelude::*;
use nsh_platform_macos as platform;
use objc2_core_graphics::{CGEvent, CGScrollEventUnit};
use platform::{
    objc2::{MainThreadMarker, MainThreadOnly, rc::autoreleasepool},
    objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSEvent, NSScreen, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSSize, NSString},
};

/// The scroll view's offset (`f32` bits), as its `on_scroll` last told.
static OFFSET: AtomicU32 = AtomicU32::new(0);

/// The view's `wheelLineHeight`, and the notches of a run.
const LINE: f32 = 20.0;
const RUN: usize = 10;

#[component]
fn Long() -> impl IntoElement {
    scroll()
        .flex_1()
        .wheel_momentum(true)
        .wheel_line_height(px(LINE))
        .on_scroll(|e: &ScrollEvent| OFFSET.store(e.offset.y.0.to_bits(), Ordering::SeqCst))
        .child(view().h(px(20_000.0)))
}

fn offset() -> f32 {
    f32::from_bits(OFFSET.load(Ordering::SeqCst))
}

fn pump(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        autoreleasepool(|_| {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.002));
        });
    }
}

/// One notch of a mouse wheel, `lines` down (negative: up), over the view.
fn notch(window: &NSWindow, lines: i32) {
    let event = CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Line, 1, -lines, 0, 0)
        .expect("a wheel event");
    // A window-less event's `locationInWindow` is its screen point (from
    // the main screen's top), which `sendEvent:` takes as a window point.
    let top = NSScreen::screens(MainThreadMarker::from(window))
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height);
    CGEvent::set_location(
        Some(&event),
        objc2_core_foundation::CGPoint::new(160.0, top - 150.0),
    );
    let uptime = NSProcessInfo::processInfo().systemUptime();
    CGEvent::set_timestamp(Some(&event), (uptime * 1e9) as u64);
    window.sendEvent(&NSEvent::eventWithCGEvent(&event).expect("an NSEvent"));
}

/// A fast run of notches down: how far it went.
fn turn(window: &NSWindow) -> f32 {
    let from = offset();
    for _ in 0..RUN {
        notch(window, 1);
        pump(20);
    }
    offset() - from
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(760.0, 260.0), NSSize::new(320.0, 300.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    window.setTitle(&NSString::from_str("NSH wheel momentum"));
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (320, 300),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Long>()));
    crate::test_window::show_invisible(&window);
    pump(800);

    notch(&window, 1);
    pump(600);
    let one = offset();
    assert!((one - LINE).abs() < 1.0, "a notch is a line: {one}");

    let ran = turn(&window);
    let stopped = offset();
    pump(1200);
    let coasted = offset() - stopped;
    assert!(
        ran + coasted > LINE * RUN as f32 * 1.3,
        "a fast run goes farther than its lines: {ran} + {coasted}"
    );
    assert!(coasted > LINE * 2.0, "and coasts on: {coasted}");

    turn(&window);
    let turned = offset();
    notch(&window, -1);
    pump(1200);
    let back = offset() - turned;
    assert!(
        (-LINE - 1.0..=LINE).contains(&back),
        "turning back stops the coast: {back}"
    );
    println!("wheel_momentum: notch {one}, run {ran} + {coasted}, turned back {back}");
    app.stop();
    window.close();
}
