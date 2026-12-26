//! A scroll view's display link pauses during the indicator's 800 ms hold
//! instead of ticking empty frames, then wakes to fade the indicator out and
//! pauses again.
//!
//! `NSH_SCROLL_INDICATOR_HOLD_CHECK_ONLY=1` runs this check alone (needs
//! `--features dev`).

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{geometry::point, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};
use objc2_quartz_core::CALayer;

static SCROLL_NOW: AtomicBool = AtomicBool::new(false);

#[component]
fn Scene() -> impl IntoElement {
    let list = element_ref();
    let scrolled = std::cell::Cell::new(false);
    set_interval(Duration::from_millis(5), move || {
        if SCROLL_NOW.load(Ordering::SeqCst) && !scrolled.replace(true) {
            list.scroll_to(point(px(0.0), px(120.0)), false);
        }
    });
    view().size_full().bg(rgb(0xffffff)).child(
        scroll()
            .element_ref(&list)
            .test_id("list")
            .h(px(180.0))
            .child(
                view()
                    .children((0..30).map(|i| text(format!("Row {i}")).h(px(32.0)).into_element())),
            ),
    )
}

fn find(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|v| v.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|v| find(&v, id))
}

fn indicator(list: &NSView) -> Option<Retained<CALayer>> {
    let overlay = list
        .subviews()
        .iter()
        .find(|v| v.class().name().to_str() == Ok("NshScrollOverlay"))?;
    let layer = overlay.layer()?;
    // SAFETY: reading the sublayers on the main thread.
    let sublayers = unsafe { layer.sublayers() }?;
    sublayers.firstObject()
}

fn indicator_opacity(list: &NSView) -> f32 {
    indicator(list)
        .filter(|l| !l.isHidden())
        .map_or(0.0, |l| l.opacity())
}

fn pump(seconds: f64) {
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds));
}

fn until(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + timeout;
    while !done() {
        assert!(Instant::now() < end, "{what} never happened");
        pump(0.005);
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    NSApplication::sharedApplication(mtm).finishLaunching();
    SCROLL_NOW.store(false, Ordering::SeqCst);

    // SAFETY: created on the process main thread and retained until closed.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(320.0, 200.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained until closed below.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH scroll indicator hold"));
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (320, 200),
            ..Default::default()
        },
    );
    // Explicitly disable the FPS monitor so an inherited NSH_FPS env var
    // cannot keep the display link running during the hold window.
    app.set_fps_monitor(false);
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Scene>()));
    crate::test_window::show_invisible(&window);

    let root = app.view();
    until("list mount", Duration::from_secs(5), || {
        find(&root, "list").is_some()
    });
    let list = find(&root, "list").unwrap();
    until("initial frames settle", Duration::from_secs(2), || {
        !app.display_link_running()
    });

    // Programmatic non-animated scroll reveals the indicator and immediately
    // enters the 800 ms hold period.
    SCROLL_NOW.store(true, Ordering::SeqCst);
    until("scroll indicator appears", Duration::from_secs(2), || {
        indicator_opacity(&list) > 0.9
    });

    // Display link must pause while the indicator is still holding at full opacity.
    until(
        "display link pauses during indicator hold",
        Duration::from_millis(300),
        || !app.display_link_running(),
    );
    assert!(
        indicator_opacity(&list) > 0.9,
        "indicator should still be holding at full opacity when display link paused, got {}",
        indicator_opacity(&list)
    );

    // Stay paused in the middle of the hold window.
    let mid_end = Instant::now() + Duration::from_millis(300);
    while Instant::now() < mid_end {
        pump(0.01);
        assert!(
            !app.display_link_running(),
            "display link unexpectedly woke during indicator hold"
        );
    }
    assert!(
        indicator_opacity(&list) > 0.9,
        "indicator faded too early during hold"
    );

    // After the hold expires, the timer wakes the frame clock to fade the
    // indicator out and pause the display link again.
    until("indicator fades out", Duration::from_secs(3), || {
        indicator_opacity(&list) == 0.0
    });
    until(
        "display link pauses after fade",
        Duration::from_secs(1),
        || !app.display_link_running(),
    );

    app.stop();
    window.close();
    println!("scroll_indicator_hold: display link paused during hold and faded indicator out");
}
