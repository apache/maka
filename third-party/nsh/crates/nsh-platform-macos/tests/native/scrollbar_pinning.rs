//! #3499: a scroll view's built-in `<Scrollbar>` stays pinned to the
//! view's viewport: it does not ride the rubber band of a top or bottom
//! overscroll, it is not pushed down or sideways by a leading
//! `contentInset` — set at mount or changed while mounted — and it still
//! takes real presses. Read from a real `AppView` in a window.
//!
//! `NSH_SCROLLBAR_PINNING_CHECK_ONLY=1` runs this check alone. The
//! display's frames run the bounce: the screen must be unlocked.

use std::{
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use nsh_base::{ScrollbarLook, ScrollbarMode, ScrollbarTheme, set_scrollbar_theme};
use nsh_core::prelude::*;
use nsh_platform_macos as platform;
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{CGEvent, CGEventField, CGScrollEventUnit};
use platform::{
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSEventMask, NSEventModifierFlags, NSEventType, NSScreen, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSPoint, NSProcessInfo, NSRect, NSSize, NSString,
    },
};

/// The scroll offset the scroll view last reported (f32 bits).
static OFFSET_Y: AtomicU32 = AtomicU32::new(0);

/// Where the scroll events land, in the window's content (AppKit's, y up).
const AT: (f64, f64) = (210.0, 120.0);

fn offset() -> f32 {
    f32::from_bits(OFFSET_Y.load(Ordering::SeqCst))
}

/// Every scroll view a bar: 10 wide over its right edge, labelled `Bar`.
fn theme() -> ScrollbarTheme {
    let mut look = ScrollbarLook::default();
    look.class = Some("absolute top-0 right-0 bottom-0 w-[10px]".into());
    look.thumb_class = Some("w-full".into());
    look.accessibility_label = Some("Bar".into());
    let mut theme = ScrollbarTheme::default();
    theme.mode = ScrollbarMode::Always;
    theme.min_thumb_length = px(24.0);
    theme.vertical = Some(look);
    theme
}

fn report(e: &ScrollEvent) {
    OFFSET_Y.store(e.offset.y.0.to_bits(), Ordering::SeqCst);
}

/// A 300 by 200 scroll view of 2000 points of content, with the app's
/// built-in bar.
#[component]
fn Bounce() -> impl IntoElement {
    set_scrollbar_theme(Some(theme()));
    scroll()
        .test_id("list")
        .w(px(300.0))
        .h(px(200.0))
        .on_scroll(report)
        .child(view().test_id("content").w_full().h(px(2000.0)))
}

/// The same scroll view with a leading `contentInset` that a press
/// changes.
#[component]
fn Inset() -> impl IntoElement {
    set_scrollbar_theme(Some(theme()));
    let deep = signal(true);
    let inset = move || {
        if deep.get() {
            EdgeInsets {
                top: px(60.0),
                left: px(24.0),
                ..EdgeInsets::default()
            }
        } else {
            EdgeInsets::default()
        }
    };
    view().children([
        scroll()
            .test_id("list")
            .w(px(300.0))
            .h(px(200.0))
            .content_inset(inset)
            .on_scroll(report)
            .child(view().test_id("content").w_full().h(px(2000.0)))
            .into_element(),
        view()
            .test_id("shift")
            .w(px(80.0))
            .h(px(30.0))
            .on_press(move || deep.update(|d| *d = !*d))
            .into_element(),
    ])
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

/// A trackpad scroll of `dy` points (content up) in gesture `phase`
/// (`CGScrollPhase`; 0: none), stamped now, as the system stamps them.
fn wheel(window: &NSWindow, dy: i32, phase: i64) -> Retained<NSEvent> {
    let event =
        CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, -dy, 0, 0).unwrap();
    // A window-less event's `locationInWindow` is its screen point (y up
    // from the primary display's bottom): place it at the window point.
    let main_height = NSScreen::screens(MainThreadMarker::from(window))
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height);
    CGEvent::set_location(Some(&event), CGPoint::new(AT.0, main_height - AT.1));
    if phase != 0 {
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::ScrollWheelEventScrollPhase,
            phase,
        );
    }
    let at = NSProcessInfo::processInfo().systemUptime();
    CGEvent::set_timestamp(Some(&event), (at * 1e9) as u64);
    NSEvent::eventWithCGEvent(&event).unwrap()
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

/// The view under `view` whose accessibility identifier is `id`.
fn find(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|s| s.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|child| find(&child, id))
}

/// The view under `view` whose accessibility label is `label`.
fn find_label(view: &NSView, label: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityLabel()
        .is_some_and(|s| s.to_string() == label)
    {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|child| find_label(&child, label))
}

/// Where the bar's top-left shows in the list's view (points), through
/// the layers: what the frames show, the scroll's transforms included.
fn bar_at(list: &NSView, bar: &NSView) -> CGPoint {
    bar.layer()
        .unwrap()
        .convertPoint_toLayer(CGPoint::new(0.0, 0.0), list.layer().as_deref())
}

fn open(
    root: fn() -> platform::Root,
    title: &str,
) -> (
    Retained<NSApplication>,
    Retained<NSWindow>,
    Rc<platform::AppView>,
) {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(800.0, 300.0), NSSize::new(420.0, 240.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained here through close.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str(title));
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (420, 240),
            ..Default::default()
        },
    );
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(root()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    let list_deadline = Instant::now() + Duration::from_secs(5);
    while find(&surface.view(), "list").is_none() {
        assert!(
            Instant::now() < list_deadline,
            "the scroll view did not mount"
        );
        pump(&app, 10);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while find_label(&surface.view(), "Bar").is_none() {
        assert!(Instant::now() < deadline, "the built-in bar did not mount");
        pump(&app, 10);
    }
    pump(&app, 100);
    (app, window, surface)
}

/// Top and bottom overscroll, sampled: the bar never leaves the viewport.
fn check_bounce() {
    let (app, window, surface) = open(platform::Root::of::<Bounce>, "NSH scrollbar pinning");
    let root = surface.view();
    let list = find(&root, "list").unwrap();
    let bar = find_label(&root, "Bar").unwrap();
    let rest = bar_at(&list, &bar);
    println!("bounce: bar rests at ({}, {})", rest.x, rest.y);

    // Pulled past the top with the fingers, held, let go: through the
    // stretch and the spring back the bar stays at the viewport's top.
    let drift = std::cell::Cell::new(0f64);
    let sample = || {
        pump(&app, 8);
        let at = bar_at(&list, &bar);
        drift.set(
            drift
                .get()
                .max((at.x - rest.x).abs())
                .max((at.y - rest.y).abs()),
        );
    };
    let content = find(&root, "content").unwrap();
    let shown = || {
        content
            .layer()
            .unwrap()
            .convertPoint_toLayer(CGPoint::new(0.0, 0.0), list.layer().as_deref())
    };
    let rest_content = shown();
    window.sendEvent(&wheel(&window, 0, 1));
    for _ in 0..30 {
        window.sendEvent(&wheel(&window, -20, 2));
        sample();
    }
    assert!(
        shown().y - rest_content.y > 1.0,
        "the fingers must pull the content past the top (content at {})",
        shown().y - rest_content.y
    );
    for _ in 0..10 {
        window.sendEvent(&wheel(&window, 0, 2));
        sample();
    }
    window.sendEvent(&wheel(&window, 0, 4));
    let let_go = Instant::now();
    while let_go.elapsed() < Duration::from_millis(900) {
        sample();
    }
    assert!(
        drift.get() <= 0.5,
        "the bar rode the top rubber band by {} points",
        drift.get()
    );

    // Scrolled to the bottom and pulled past it: the bar stays at the
    // viewport's bottom edge too.
    window.sendEvent(&wheel(&window, 0, 1));
    for _ in 0..95 {
        window.sendEvent(&wheel(&window, 20, 2));
        sample();
    }
    assert!(
        offset() > 1750.0,
        "the fingers must reach the bottom (offset {})",
        offset()
    );
    for _ in 0..30 {
        window.sendEvent(&wheel(&window, 20, 2));
        sample();
    }
    assert!(
        rest_content.y - shown().y > 1801.0,
        "the fingers must pull the content past the bottom (content at {})",
        rest_content.y - shown().y
    );
    window.sendEvent(&wheel(&window, 0, 4));
    let let_go = Instant::now();
    while let_go.elapsed() < Duration::from_millis(900) {
        sample();
    }
    assert!(
        drift.get() <= 0.5,
        "the bar rode the bottom rubber band by {} points",
        drift.get()
    );
    // The bounds committed well after the wheel ended: the layers and the
    // views agree on where the bar is.
    pump(&app, 200);
    let by_layer = bar_at(&list, &bar);
    let by_view = bar.convertPoint_toView(NSPoint::new(0.0, 0.0), Some(&list));
    assert!(
        (by_layer.x - rest.x).abs() <= 0.5 && (by_layer.y - rest.y).abs() <= 0.5,
        "settled, the bar's layer left the viewport: ({}, {}) vs ({}, {})",
        by_layer.x,
        by_layer.y,
        rest.x,
        rest.y
    );
    assert!(
        (by_view.x - by_layer.x).abs() <= 0.5 && (by_view.y - by_layer.y).abs() <= 0.5,
        "the bar's view and its layer disagree: ({}, {}) vs ({}, {})",
        by_view.x,
        by_view.y,
        by_layer.x,
        by_layer.y
    );
    println!(
        "bounce: the bar never left the viewport (worst drift {})",
        drift.get()
    );
    surface.stop();
    window.close();
}

/// A `contentInset`, mounted or changed while mounted, keeps the bar at
/// the viewport's edge, and the bar still takes a real press.
fn check_inset() {
    let (app, window, surface) = open(platform::Root::of::<Inset>, "NSH scrollbar pinning");
    let root = surface.view();
    let list = find(&root, "list").unwrap();
    let bar = find_label(&root, "Bar").unwrap();
    let rest = bar_at(&list, &bar);
    assert!(
        (rest.x - 290.0).abs() <= 0.5 && rest.y.abs() <= 0.5,
        "mounted with a leading contentInset, the bar hugs the viewport's \
         top-right, not the content's edge: ({}, {})",
        rest.x,
        rest.y
    );
    // Scrolled with the inset on, it is still there.
    window.sendEvent(&wheel(&window, 0, 1));
    for _ in 0..15 {
        window.sendEvent(&wheel(&window, 20, 2));
        pump(&app, 8);
    }
    window.sendEvent(&wheel(&window, 0, 4));
    pump(&app, 200);
    let at = bar_at(&list, &bar);
    assert!(
        (at.x - rest.x).abs() <= 0.5 && (at.y - rest.y).abs() <= 0.5,
        "scrolled with a leading contentInset, the bar moved to ({}, {})",
        at.x,
        at.y
    );

    // The inset changed while mounted: the bar is re-pinned at the same
    // place (no scroll needed for it).
    let shift = find(&root, "shift").unwrap();
    let at_view = shift.convertPoint_toView(NSPoint::new(40.0, 15.0), None);
    let number = window.windowNumber();
    let ts = NSProcessInfo::processInfo().systemUptime();
    window.sendEvent(&mouse_event(
        NSEventType::LeftMouseDown,
        at_view,
        number,
        ts,
    ));
    window.sendEvent(&mouse_event(
        NSEventType::LeftMouseUp,
        at_view,
        number,
        ts + 0.05,
    ));
    pump(&app, 300);
    let at = bar_at(&list, &bar);
    assert!(
        (at.x - rest.x).abs() <= 0.5 && (at.y - rest.y).abs() <= 0.5,
        "the inset gone, the bar moved to ({}, {})",
        at.x,
        at.y
    );
    // …and back on: the bar is re-pinned just the same.
    let ts = NSProcessInfo::processInfo().systemUptime();
    window.sendEvent(&mouse_event(
        NSEventType::LeftMouseDown,
        at_view,
        number,
        ts,
    ));
    window.sendEvent(&mouse_event(
        NSEventType::LeftMouseUp,
        at_view,
        number,
        ts + 0.05,
    ));
    pump(&app, 300);
    let at = bar_at(&list, &bar);
    assert!(
        (at.x - rest.x).abs() <= 0.5 && (at.y - rest.y).abs() <= 0.5,
        "the inset back on, the bar moved to ({}, {})",
        at.x,
        at.y
    );

    // A real press on the bar's track scrolls the view: low on the track
    // centers the thumb there, and back near the top it comes home.
    let low = bar.convertPoint_toView(NSPoint::new(5.0, 190.0), None);
    let ts = NSProcessInfo::processInfo().systemUptime();
    window.sendEvent(&mouse_event(NSEventType::LeftMouseDown, low, number, ts));
    window.sendEvent(&mouse_event(
        NSEventType::LeftMouseUp,
        low,
        number,
        ts + 0.05,
    ));
    pump(&app, 300);
    assert!(
        offset() > 400.0,
        "a press low on the bar's track must scroll the view (offset {})",
        offset()
    );
    let high = bar.convertPoint_toView(NSPoint::new(5.0, 20.0), None);
    let ts = NSProcessInfo::processInfo().systemUptime();
    window.sendEvent(&mouse_event(NSEventType::LeftMouseDown, high, number, ts));
    window.sendEvent(&mouse_event(
        NSEventType::LeftMouseUp,
        high,
        number,
        ts + 0.05,
    ));
    pump(&app, 300);
    assert!(
        offset() < 400.0,
        "a press high on the bar's track must scroll it back (offset {})",
        offset()
    );
    println!("inset: the bar kept its edge and took its presses");
    surface.stop();
    window.close();
}

pub(super) fn run() {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    check_bounce();
    check_inset();
}
