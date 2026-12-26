//! Content that shrinks while its scroll view still moves leaves the view
//! at the content's new end once the motion is over, not past it, where
//! nothing shows: a flick's glide that runs out by itself, and a spring
//! back from past the old end. The view hides its scroll indicator, whose
//! fade would run the frames that take the offset back. The window is
//! ordered in without activating the app, and the momentum goes to the
//! surface's view directly, so the check takes the focus from no one. The
//! display's frames run the motion: the screen must be unlocked.
use std::{
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{ScrollbarSetting, prelude::*};
use nsh_platform_macos as platform;
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{CGEvent, CGEventField, CGScrollEventUnit};
use platform::{
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSScreen, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSSize},
};

/// The test sets it to shrink the content from [`TALL`] to [`SHORT`].
static SHRINK: AtomicBool = AtomicBool::new(false);
/// The view's `on_scroll_end` calls.
static SCROLL_ENDS: AtomicUsize = AtomicUsize::new(0);

const VIEWPORT: f64 = 240.0;
const TALL: f64 = 8000.0;
const SHORT: f64 = 1000.0;

/// Where the events land, in the window's content (AppKit's, y up).
const AT: (f64, f64) = (200.0, 120.0);

#[component]
fn Shrinking() -> impl IntoElement {
    let short = signal(false);
    set_interval(Duration::from_millis(5), move || {
        if SHRINK.load(Ordering::SeqCst) && !short.get_untracked() {
            short.set(true);
        }
    });
    scroll()
        .test_id("list")
        .flex_1()
        .scrollbar(ScrollbarSetting::Hidden)
        .on_scroll_end(|_: &Point<Points>| {
            SCROLL_ENDS.fetch_add(1, Ordering::SeqCst);
        })
        .child(
            view()
                .test_id("content")
                .flex_shrink_0()
                .h(move || px(if short.get() { SHORT } else { TALL } as f32)),
        )
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.002));
    }
}

/// A trackpad scroll of `dy` points (content up) in gesture `phase` and
/// momentum `momentum` (`CGScrollPhase` / `CGMomentumScrollPhase`; 0:
/// none), stamped now, as the system stamps its events.
fn wheel(window: &NSWindow, dy: i32, phase: i64, momentum: i64) -> Retained<NSEvent> {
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
    if momentum != 0 {
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::ScrollWheelEventMomentumPhase,
            momentum,
        );
    }
    let at = NSProcessInfo::processInfo().systemUptime();
    CGEvent::set_timestamp(Some(&event), (at * 1e9) as u64);
    NSEvent::eventWithCGEvent(&event).unwrap()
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

/// Scrolls down by `drags` moves of 80 points and lets go, with the
/// system's momentum after it when `momentum`, and shrinks the content
/// while the view still moves: the offset it rests at.
fn check(name: &str, drags: usize, momentum: bool) -> f64 {
    SHRINK.store(false, Ordering::SeqCst);
    SCROLL_ENDS.store(0, Ordering::SeqCst);
    let mtm = MainThreadMarker::new().unwrap();
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(800.0, 300.0), NSSize::new(420.0, VIEWPORT)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { window.setReleasedWhenClosed(false) };
    let options = platform::AppOptions {
        size: (420, VIEWPORT as i32),
        ..Default::default()
    };
    let surface = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Shrinking>()));
    // In front, but neither key nor active: the user's app keeps the focus.
    crate::test_window::show_invisible(&window);
    pump(1000);
    // The view AppKit hands the pointer's events to there: NSH's root,
    // whose `hitTest:` takes every mouse event inside it.
    let root: Retained<NSView> = {
        let content = window.contentView().unwrap();
        let p = NSPoint::new(AT.0, AT.1);
        // SAFETY: a superview's point, as hitTest: takes.
        let outer = unsafe { content.superview() };
        let p = outer.map_or(p, |o| o.convertPoint_fromView(p, None));
        content.hitTest(p).unwrap()
    };
    let list = find(&surface.view(), "list").expect("the list");
    let content = find(&surface.view(), "content").expect("its content");
    // The fingers' events go through the window, as AppKit sends them;
    // the momentum's to the view (AppKit drops synthesized momentum events
    // at the window and hands the system's to the view the gesture took).
    let send = |e: Retained<NSEvent>| {
        if e.momentumPhase().is_empty() {
            window.sendEvent(&e);
        } else {
            root.scrollWheel(&e);
        }
        pump(8);
    };
    send(wheel(&window, 0, 1, 0));
    for _ in 0..drags {
        send(wheel(&window, 80, 2, 0));
    }
    send(wheel(&window, 0, 4, 0));
    if momentum {
        send(wheel(&window, 40, 0, 1));
    }
    SHRINK.store(true, Ordering::SeqCst);
    let end = Instant::now() + Duration::from_secs(5);
    while content.frame().size.height > SHORT {
        assert!(Instant::now() < end, "{name}: the content must shrink");
        pump(2);
    }
    assert_eq!(
        SCROLL_ENDS.load(Ordering::SeqCst),
        0,
        "{name}: the content must shrink while the view still moves"
    );
    // The system's momentum goes on past the glide, which ends by itself.
    while SCROLL_ENDS.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < end, "{name}: the motion must end");
        if momentum {
            send(wheel(&window, 20, 0, 2));
        } else {
            pump(8);
        }
    }
    // Past the bounds commit's rest wait: AppKit's bounds hold the offset.
    pump(600);
    let rest = list
        .subviews()
        .iter()
        .find(|v| v.class().name().to_str() != Ok("NshScrollOverlay"))
        .expect("the list's container")
        .bounds()
        .origin
        .y;
    println!("shrunk scroll {name}: rests at {rest}");
    surface.stop();
    window.close();
    rest
}

pub(super) fn run() {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    // 3,200 points down, then a glide; and past the end, then a spring back.
    let rests = [("glide", 40, true), ("spring", 110, false)]
        .map(|(name, drags, momentum)| (name, check(name, drags, momentum)));
    for (name, rest) in rests {
        assert!(
            (rest - (SHORT - VIEWPORT)).abs() < 0.5,
            "{name}: the view must rest at the shrunk content's end, {}, not at {rest}",
            SHORT - VIEWPORT
        );
    }
}
