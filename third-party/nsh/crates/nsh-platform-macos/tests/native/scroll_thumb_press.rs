//! A press on a control in a short horizontal `Scroll` reaches the control
//! instead of grabbing the scroll bar's thumb (#5209): the thumb's grab band
//! is no deeper than a third of the strip (never less than the drawn
//! indicator and its gap), and with overlay scrollers a thumb that is not
//! showing takes no press at all. Read from a real `AppView` in a window.
//!
//! `NSH_SCROLL_THUMB_PRESS_CHECK_ONLY=1` runs this check alone. The system's
//! scroller style decides which side of the last check runs; pass
//! `-AppleShowScrollBars WhenScrolling` (overlay) or `-AppleShowScrollBars
//! Always` (legacy) after `--ignored` to pick one.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventMask,
        NSEventModifierFlags, NSEventType, NSScroller, NSScrollerStyle, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSProcessInfo, NSRect, NSSize},
};

/// The chips pressed, in order.
static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn events() -> Vec<String> {
    EVENTS.lock().unwrap().clone()
}

/// The strip's height, as #5209's row of chips.
const STRIP: f64 = 24.0;

#[component]
fn Page() -> impl IntoElement {
    view().size_full().p(px(16.0)).child(
        scroll()
            .test_id("strip")
            .horizontal()
            .w(px(360.0))
            .h(px(STRIP as f32))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(STRIP as f32))
                    .children((0..20).map(|i| {
                        view()
                            .test_id(&format!("chip{i}"))
                            .w(px(60.0))
                            .h(px(20.0))
                            .rounded(px(10.0))
                            .bg(rgb(0xdde3ea))
                            .on_press(move || EVENTS.lock().unwrap().push(format!("chip{i}")))
                            .into_element()
                    })),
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

fn mouse_event(kind: NSEventType, point: NSPoint, window: isize, ts: f64) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        point,
        NSEventModifierFlags::empty(),
        ts,
        window,
        None,
        0,
        1,
        1.0,
    )
    .unwrap()
}

fn pump(app: &NSApplication, ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { NSDefaultRunLoopMode };
    while Instant::now() < deadline {
        if let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&NSDate::dateWithTimeIntervalSinceNow(0.002)),
            mode,
            true,
        ) {
            app.sendEvent(&e);
        }
        app.updateWindows();
    }
}

/// Clicks `view` at `(x, y)` (its coordinates) and returns the chips the
/// click pressed.
fn click(app: &NSApplication, window: &NSWindow, view: &NSView, x: f64, y: f64) -> Vec<String> {
    EVENTS.lock().unwrap().clear();
    let at = view.convertPoint_toView(NSPoint::new(x, y), None);
    let number = window.windowNumber();
    let ts = NSProcessInfo::processInfo().systemUptime();
    window.sendEvent(&mouse_event(NSEventType::LeftMouseDown, at, number, ts));
    pump(app, 40);
    window.sendEvent(&mouse_event(
        NSEventType::LeftMouseUp,
        at,
        number,
        ts + 0.04,
    ));
    // Nothing here moves the pointer or scrolls, so no click reveals the
    // indicator for the next one.
    pump(app, 200);
    events()
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    let overlay = NSScroller::preferredScrollerStyle(mtm) == NSScrollerStyle::Overlay;
    // SAFETY: window creation and ownership on the main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(240.0, 220.0), NSSize::new(400.0, 120.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained here through close.
    unsafe { window.setReleasedWhenClosed(false) };
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (400, 120),
            ..Default::default()
        },
    );
    let root = surface.view();
    window.setContentView(Some(&root));
    surface.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    let deadline = Instant::now() + Duration::from_secs(5);
    while find(&root, "chip3").is_none_or(|v| v.frame().size.width == 0.0) {
        assert!(Instant::now() < deadline, "the strip did not mount");
        pump(&app, 10);
    }
    pump(&app, 100);
    let strip = find(&root, "strip").unwrap();
    assert!(strip.isFlipped(), "NSH views count y from the top");
    assert_eq!(strip.frame().size.height, STRIP);

    // Chip 0 (x 0..60) is under the thumb, which starts at the left edge.
    // The middle of the strip, 12 pt above its bottom edge: the 12 pt band
    // took it, so no chip heard the click.
    assert_eq!(
        click(&app, &window, &strip, 30.0, 14.0),
        ["chip0"],
        "a click on the middle of a chip under the hidden thumb of a 24 pt strip"
    );
    // Near the chip's top edge, outside any band.
    assert_eq!(
        click(&app, &window, &strip, 30.0, 4.0),
        ["chip0"],
        "a click near the top of a chip under the thumb"
    );
    // Chip 3 (x 198..258) is past the thumb's end (about 100 pt long).
    assert_eq!(
        click(&app, &window, &strip, 228.0, STRIP - 4.0),
        ["chip3"],
        "a click on the bottom of a chip past the thumb"
    );
    // Within the drawn indicator (the bottom 8 pt): legacy scrollers are
    // always there and take it; a hidden overlay one passes it through.
    let low = click(&app, &window, &strip, 30.0, STRIP - 4.0);
    if overlay {
        assert_eq!(
            low,
            ["chip0"],
            "a click on the hidden overlay thumb goes to the chip under it"
        );
    } else {
        assert!(
            low.is_empty(),
            "a click on a legacy scroll bar's thumb drags it: {low:?}"
        );
    }

    surface.stop();
    window.close();
    println!(
        "scroll_thumb_press: chips in a 24 pt strip take their presses ({} scrollers)",
        if overlay { "overlay" } else { "legacy" }
    );
}
