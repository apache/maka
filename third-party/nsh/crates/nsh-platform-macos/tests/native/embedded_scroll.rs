//! An app embedded in a host's view passes on the scrolls it cannot use:
//! over a view with nothing to scroll, or a scroll view switched off, the
//! scroll goes up the responder chain to the host's view (as to a page
//! scrolling under the app); over a scroll view whose content overflows,
//! the app scrolls it and the host gets nothing. The host is a view that
//! counts the scrolls it gets: an `NSScrollView` would wait for the
//! system's own events once a synthesized gesture reached it. The window
//! is ordered in without activating the app, and the events go to the
//! window directly, so the check takes the focus from no one.
use std::{
    sync::atomic::{AtomicU32, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_base::input;
use nsh_core::prelude::*;
use nsh_platform_macos as platform;
use objc2::{define_class, msg_send};
use objc2_core_graphics::{CGEvent, CGEventField, CGScrollEventUnit};
use platform::{
    objc2::{MainThreadMarker, MainThreadOnly, rc::Retained},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent, NSScreen,
        NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString},
};

/// The app's scroll view's content offset (`f32` bits), as its
/// `on_scroll` last told.
static OFFSET: AtomicU32 = AtomicU32::new(0);
/// The scroll events the host's view got.
static HOST_SCROLLS: AtomicUsize = AtomicUsize::new(0);

/// The window's content size.
const SIZE: (f64, f64) = (420.0, 240.0);
/// Where the events land, in the window's content (AppKit's, y up).
const AT: (f64, f64) = (200.0, 120.0);
/// The events of the gesture each check sends.
const GESTURE: usize = 8;

define_class!(
    /// The host's view the app is in: counts the scrolls it gets.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshTestScrollHost"]
    struct Host;

    unsafe impl NSObjectProtocol for Host {}

    impl Host {
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, _event: &NSEvent) {
            HOST_SCROLLS.fetch_add(1, Ordering::SeqCst);
        }
    }
);

fn rows() -> impl IntoElement {
    view().children((0..200).map(|i| text(format!("Row {i}")).h(px(40.0)).into_element()))
}

/// A view with nothing to scroll.
#[component]
fn Fixed() -> impl IntoElement {
    view().flex_1().child(text("A card"))
}

/// A scroll view switched off, however long its content.
#[component]
fn Off() -> impl IntoElement {
    scroll().flex_1().scrollable(false).child(rows())
}

/// A scroll view whose content overflows.
#[component]
fn Long() -> impl IntoElement {
    scroll()
        .flex_1()
        .on_scroll(|e: &ScrollEvent| OFFSET.store(e.offset.y.0.to_bits(), Ordering::SeqCst))
        .child(rows())
}

/// An embedded app with both an overflowing NSH scroll view (top half) and a
/// non-overflowing multiline input (bottom half), so a prior NSH scroll leaves
/// `input.forward_scroll == false` right before a `Began(0) -> Changed -> Ended`
/// gesture hands off from the multiline input to the native host.
#[component]
fn ScrollAndInput() -> impl IntoElement {
    view()
        .flex_1()
        .child(
            scroll()
                .h(px(120.0))
                .on_scroll(|e: &ScrollEvent| OFFSET.store(e.offset.y.0.to_bits(), Ordering::SeqCst))
                .child(
                    input()
                        .multiline(true)
                        .default_value("nested short")
                        .h(px(120.0)),
                )
                .child(rows()),
        )
        .child(
            input()
                .multiline(true)
                .default_value("short line")
                .h(px(120.0)),
        )
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        platform::objc2_foundation::NSRunLoop::currentRunLoop()
            .runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

/// A trackpad scroll of `dy` points (content up) in gesture `phase`
/// (`CGScrollPhase`), stamped `at` seconds, over the window point `AT`.
fn wheel_at(
    window: &NSWindow,
    at: (f64, f64),
    dy: i32,
    phase: Option<i64>,
    at_time: f64,
) -> Retained<NSEvent> {
    let unit = if phase.is_some() {
        CGScrollEventUnit::Pixel
    } else {
        CGScrollEventUnit::Line
    };
    let event = CGEvent::new_scroll_wheel_event2(None, unit, 2, -dy, 0, 0).unwrap();
    // A window-less event's `locationInWindow` is its screen point (y up
    // from the primary display's bottom): place it at the window point.
    let main_height = NSScreen::screens(MainThreadMarker::from(window))
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height);
    CGEvent::set_location(
        Some(&event),
        objc2_core_foundation::CGPoint::new(at.0, main_height - at.1),
    );
    if let Some(phase) = phase {
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::ScrollWheelEventScrollPhase,
            phase,
        );
    }
    CGEvent::set_timestamp(Some(&event), (at_time * 1e9) as u64);
    NSEvent::eventWithCGEvent(&event).unwrap()
}

fn wheel(window: &NSWindow, dy: i32, phase: i64, at: f64) -> Retained<NSEvent> {
    wheel_at(window, AT, dy, Some(phase), at)
}

/// Scrolls with two fingers over `app`, in a host's view: the scrolls the
/// host got and how far the app's scroll view moved.
fn check(app: fn() -> platform::Root, name: &str) -> (usize, f32) {
    OFFSET.store(0f32.to_bits(), Ordering::SeqCst);
    HOST_SCROLLS.store(0, Ordering::SeqCst);
    let mtm = MainThreadMarker::new().unwrap();
    let frame = NSRect::new(NSPoint::new(800.0, 300.0), NSSize::new(SIZE.0, SIZE.1));
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    window.setTitle(&NSString::from_str("NSH embedded scroll"));
    let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SIZE.0, SIZE.1));
    // SAFETY: NSView's designated initializer.
    let host: Retained<Host> = unsafe { msg_send![Host::alloc(mtm), initWithFrame: bounds] };
    let host: Retained<NSView> = Retained::into_super(host);
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (SIZE.0 as i32, SIZE.1 as i32),
            ..Default::default()
        },
    );
    // The app is in the host's view, not the window's content view.
    let card = surface.view();
    card.setFrame(bounds);
    host.addSubview(&card);
    window.setContentView(Some(&host));
    surface.load(platform::App::Rust(app()));
    // In front, but neither key nor active: the user's app keeps the focus.
    window.orderFrontRegardless();
    pump(1500);

    // Stamped as the system stamps events: seconds since it started.
    let mut t = platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    let send = |e: Retained<NSEvent>| {
        window.sendEvent(&e);
        pump(16);
    };
    // The fingers: began, changed, ended.
    send(wheel(&window, 0, 1, t));
    for _ in 0..GESTURE - 2 {
        t += 0.016;
        send(wheel(&window, 20, 2, t));
    }
    t += 0.016;
    send(wheel(&window, 0, 4, t));
    pump(300);
    let host_scrolls = HOST_SCROLLS.load(Ordering::SeqCst);
    let app_moved = f32::from_bits(OFFSET.load(Ordering::SeqCst));
    println!("embedded scroll {name}: host got {host_scrolls}, app moved {app_moved}");
    surface.stop();
    window.close();
    (host_scrolls, app_moved)
}

pub(super) fn run() {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    let (host, _) = check(platform::Root::of::<Fixed>, "fixed");
    assert_eq!(
        host, GESTURE,
        "over a view with nothing to scroll the host gets the scroll"
    );
    let (host, _) = check(platform::Root::of::<Off>, "off");
    assert_eq!(
        host, GESTURE,
        "over a scroll view switched off the host gets the scroll"
    );
    let (host, app) = check(platform::Root::of::<Long>, "long");
    assert!(
        app > 1.0,
        "over an overflowing scroll view the app scrolls (moved {app})"
    );
    assert_eq!(host, 0, "and the host gets nothing");
    check_multiline_handoff();
    println!("embedded scroll: ok");
}

fn check_multiline_handoff() {
    OFFSET.store(0f32.to_bits(), Ordering::SeqCst);
    HOST_SCROLLS.store(0, Ordering::SeqCst);
    let mtm = MainThreadMarker::new().unwrap();
    let frame = NSRect::new(NSPoint::new(800.0, 300.0), NSSize::new(SIZE.0, SIZE.1));
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    window.setTitle(&NSString::from_str("NSH embedded multiline handoff"));
    let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SIZE.0, SIZE.1));
    // SAFETY: NSView's designated initializer.
    let host: Retained<Host> = unsafe { msg_send![Host::alloc(mtm), initWithFrame: bounds] };
    let host: Retained<NSView> = Retained::into_super(host);
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (SIZE.0 as i32, SIZE.1 as i32),
            ..Default::default()
        },
    );
    let card = surface.view();
    card.setFrame(bounds);
    host.addSubview(&card);
    window.setContentView(Some(&host));
    surface.load(platform::App::Rust(platform::Root::of::<ScrollAndInput>()));
    window.orderFrontRegardless();
    pump(1000);

    // Top half (scroll view, AppKit y up -> y = 180) and bottom half (multiline input -> y = 60).
    let at_scroll = (200.0, 180.0);
    let at_input = (200.0, 60.0);
    let send_gesture = |at: (f64, f64)| {
        let mut t = platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime();
        let send = |e: Retained<NSEvent>| {
            window.sendEvent(&e);
            pump(16);
        };
        send(wheel_at(&window, at, 0, Some(1), t));
        for _ in 0..GESTURE - 2 {
            t += 0.016;
            send(wheel_at(&window, at, 20, Some(2), t));
        }
        t += 0.016;
        send(wheel_at(&window, at, 0, Some(4), t));
        pump(250);
    };

    // 1. Scroll the NSH scroll view first so `input.forward_scroll` is left `false`.
    send_gesture(at_scroll);
    let moved_before = f32::from_bits(OFFSET.load(Ordering::SeqCst));
    assert!(
        moved_before > 1.0,
        "top NSH scroll view should scroll first (moved {moved_before})"
    );
    assert_eq!(HOST_SCROLLS.load(Ordering::SeqCst), 0);

    // 2. Now run Began(0) -> Changed -> Ended over the non-overflowing multiline input:
    //    the first Changed must recompute embedded handoff and deliver directly to Host
    //    without creating a stray NSH Wheel on the surface.
    send_gesture(at_input);
    let host_got = HOST_SCROLLS.load(Ordering::SeqCst);
    println!("embedded scroll multiline handoff: host got {host_got}");
    assert_eq!(
        host_got,
        GESTURE - 1,
        "multiline input Changed..Ended must reach the embedding host even after a prior NSH scroll"
    );

    // 3. Subsequent gesture on the top NSH scroll view must still work (no leaked NSH Wheel).
    send_gesture(at_scroll);
    let moved_after = f32::from_bits(OFFSET.load(Ordering::SeqCst));
    assert!(
        moved_after > moved_before + 1.0,
        "NSH scroll view must still scroll after embedded handoff ({moved_before} -> {moved_after})"
    );

    // 4. Discrete (phaseless, Line-unit) mouse wheel regression:
    //    top NSH scroll (creates mouse latch) -> pause >200 ms (latch expires) ->
    //    bottom short multiline input (hands off to Host, sets forward_scroll = true) ->
    //    back to top NSH scroll (must re-evaluate expired latch and reclaim scrolling).
    let send_mouse_notches = |at: (f64, f64)| {
        for _ in 0..4 {
            let now = platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime();
            window.sendEvent(&wheel_at(&window, at, 3, None, now));
            pump(20);
        }
        pump(120);
    };
    let host_before_mouse = HOST_SCROLLS.load(Ordering::SeqCst);
    let offset_before_mouse = f32::from_bits(OFFSET.load(Ordering::SeqCst));
    send_mouse_notches(at_scroll);
    let offset_after_top1 = f32::from_bits(OFFSET.load(Ordering::SeqCst));
    assert!(
        offset_after_top1 > offset_before_mouse + 1.0,
        "discrete mouse wheel on top NSH scroll should move ({offset_before_mouse} -> {offset_after_top1})"
    );
    assert_eq!(HOST_SCROLLS.load(Ordering::SeqCst), host_before_mouse);

    // Pause > 200 ms so the mouse wheel latch expires.
    pump(300);

    // Scroll over bottom short multiline input: hands off to embedding Host.
    send_mouse_notches(at_input);
    let host_after_input = HOST_SCROLLS.load(Ordering::SeqCst);
    assert_eq!(
        host_after_input,
        host_before_mouse + 4,
        "discrete mouse wheel over short multiline input must reach Host ({host_before_mouse} -> {host_after_input})"
    );

    // Move back to top NSH scroll: expired latch must not keep forward_scroll = true.
    send_mouse_notches(at_scroll);
    let offset_after_top2 = f32::from_bits(OFFSET.load(Ordering::SeqCst));
    let host_after_top2 = HOST_SCROLLS.load(Ordering::SeqCst);
    println!(
        "embedded scroll discrete mouse recovery: offset {offset_after_top1} -> {offset_after_top2}, host {host_after_input} -> {host_after_top2}"
    );
    assert!(
        offset_after_top2 > offset_after_top1 + 1.0,
        "NSH scroll view must reclaim discrete mouse wheel after expired latch ({offset_after_top1} -> {offset_after_top2})"
    );
    assert_eq!(
        host_after_top2, host_after_input,
        "embedding Host must not steal discrete wheel back over NSH scroll ({host_after_input} -> {host_after_top2})"
    );

    // 5. Reverse path: after Host took a discrete wheel (forward_scroll = true),
    //    moving over a short multiline input nested inside the top NSH <Scroll> and
    //    sending consecutive notches within 200 ms must keep all notches on NSH <Scroll>
    //    (notch 1 creates the NSH latch via forward_scroll(); notch 2 hits forwards_scroll()
    //    with that active latch and must return false instead of reusing stale true).
    pump(300);
    send_mouse_notches(at_input);
    let host_after_bottom2 = HOST_SCROLLS.load(Ordering::SeqCst);
    assert_eq!(host_after_bottom2, host_after_top2 + 4);

    // Top half starts with the nested short multiline input (scroll offset can be reset
    // by scrolling back up or checking at y = 180 over the scrollable top half): scroll
    // back to 0 first so the nested short input is directly under at_scroll.
    for _ in 0..20 {
        let now = platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime();
        window.sendEvent(&wheel_at(&window, at_scroll, -3, None, now));
        pump(10);
    }
    pump(300);
    // Re-trigger Host handoff so forward_scroll is definitely true right before testing
    // consecutive notches on the nested short multiline input at y = 0 of the top scroll.
    let host_pre_reverse = HOST_SCROLLS.load(Ordering::SeqCst);
    send_mouse_notches(at_input);
    assert_eq!(HOST_SCROLLS.load(Ordering::SeqCst), host_pre_reverse + 4);
    let host_armed = HOST_SCROLLS.load(Ordering::SeqCst);
    let offset_pre_reverse = f32::from_bits(OFFSET.load(Ordering::SeqCst));

    // Send 4 notches within 200 ms over the nested short multiline input inside NSH <Scroll>.
    send_mouse_notches(at_scroll);
    let offset_post_reverse = f32::from_bits(OFFSET.load(Ordering::SeqCst));
    let host_post_reverse = HOST_SCROLLS.load(Ordering::SeqCst);
    println!(
        "embedded scroll reverse latch recovery: offset {offset_pre_reverse} -> {offset_post_reverse}, host {host_armed} -> {host_post_reverse}"
    );
    assert!(
        offset_post_reverse > offset_pre_reverse + 1.0,
        "nested short multiline input inside NSH <Scroll> must keep consecutive discrete notches on NSH ({offset_pre_reverse} -> {offset_post_reverse})"
    );
    assert_eq!(
        host_post_reverse, host_armed,
        "Host must not steal subsequent latched notches ({host_armed} -> {host_post_reverse})"
    );

    surface.stop();
    window.close();
}
