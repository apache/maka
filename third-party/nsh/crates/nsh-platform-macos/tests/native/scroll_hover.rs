//! Scrolling clears hover only for scrolled descendants that actually moved
//! out from under the pointer (preserving micro-scrolls still inside the row
//! and pinned sticky headers), while leaving discovery of newly entered views
//! to the trailing repick after the scroll burst settles.
//!
//! `NSH_SCROLL_HOVER_CHECK_ONLY=1` runs this check alone.

use std::{
    sync::atomic::{AtomicI32, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{geometry::point, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags,
        NSEventType, NSTrackingAreaOptions, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSSize, NSString},
};

static SCROLL_Y: AtomicI32 = AtomicI32::new(0);
static SCROLL_ENTERS: AtomicUsize = AtomicUsize::new(0);
static SCROLL_LEAVES: AtomicUsize = AtomicUsize::new(0);
static STICKY_ENTERS: AtomicUsize = AtomicUsize::new(0);
static STICKY_LEAVES: AtomicUsize = AtomicUsize::new(0);
static ROW1_ENTERS: AtomicUsize = AtomicUsize::new(0);
static ROW1_LEAVES: AtomicUsize = AtomicUsize::new(0);
static ROW5_ENTERS: AtomicUsize = AtomicUsize::new(0);
static OVERFLOW_ENTERS: AtomicUsize = AtomicUsize::new(0);
static OVERFLOW_LEAVES: AtomicUsize = AtomicUsize::new(0);

#[component]
fn Scene() -> impl IntoElement {
    let list = element_ref();
    let applied = std::cell::Cell::new(0i32);
    set_interval(Duration::from_millis(5), move || {
        let y = SCROLL_Y.load(Ordering::SeqCst);
        if y != applied.get() {
            applied.set(y);
            list.scroll_to(point(px(0.0), px(y as f32)), false);
        }
    });
    view().size_full().bg(rgb(0xffffff)).child(
        scroll()
            .element_ref(&list)
            .test_id("list")
            .w(px(280.0))
            .h(px(200.0))
            .on_mouse_enter(|_: &MouseEvent| {
                SCROLL_ENTERS.fetch_add(1, Ordering::SeqCst);
            })
            .on_mouse_leave(|_: &MouseEvent| {
                SCROLL_LEAVES.fetch_add(1, Ordering::SeqCst);
            })
            .child(
                view()
                    .child(
                        view()
                            .sticky()
                            .top(px(0.0))
                            .h(px(40.0))
                            .bg(rgb(0xdbeafe))
                            .hover(|s| s.bg(rgb(0x93c5fd)))
                            .on_mouse_enter(|_: &MouseEvent| {
                                STICKY_ENTERS.fetch_add(1, Ordering::SeqCst);
                            })
                            .on_mouse_leave(|_: &MouseEvent| {
                                STICKY_LEAVES.fetch_add(1, Ordering::SeqCst);
                            }),
                    )
                    .children((1..20).map(|i| {
                        let row = if i == 1 {
                            // BoxNone hover wrapper whose actual hit target is a
                            // plain non-hoverable child: micro-scrolls must keep
                            // it hovered while scrolling the whole row away must
                            // emit MouseLeave immediately.
                            view()
                                .h(px(40.0))
                                .pointer_events(PointerEvents::BoxNone)
                                .on_mouse_enter(|_: &MouseEvent| {
                                    ROW1_ENTERS.fetch_add(1, Ordering::SeqCst);
                                })
                                .on_mouse_leave(|_: &MouseEvent| {
                                    ROW1_LEAVES.fetch_add(1, Ordering::SeqCst);
                                })
                                .child(view().size_full().bg(rgb(0xe2e8f0)))
                        } else {
                            let row = view()
                                .h(px(40.0))
                                .bg(if i % 2 == 0 {
                                    rgb(0xf1f5f9)
                                } else {
                                    rgb(0xe2e8f0)
                                })
                                .hover(|s| s.bg(rgb(0xbfdbfe)));
                            if i == 5 {
                                row.on_mouse_enter(|_: &MouseEvent| {
                                    ROW5_ENTERS.fetch_add(1, Ordering::SeqCst);
                                })
                            } else if i == 2 {
                                // Hover wrapper with two vertically stacked
                                // overflow children extending outside its own
                                // 100pt width (x=120..160): scrolling from A
                                // onto B must keep the wrapper hovered; once
                                // both leave, it must emit MouseLeave at once.
                                view()
                                    .relative()
                                    .w(px(100.0))
                                    .h(px(40.0))
                                    .bg(rgb(0xf1f5f9))
                                    .on_mouse_enter(|_: &MouseEvent| {
                                        OVERFLOW_ENTERS.fetch_add(1, Ordering::SeqCst);
                                    })
                                    .on_mouse_leave(|_: &MouseEvent| {
                                        OVERFLOW_LEAVES.fetch_add(1, Ordering::SeqCst);
                                    })
                                    .child(
                                        view()
                                            .absolute()
                                            .left(px(120.0))
                                            .top(px(0.0))
                                            .w(px(40.0))
                                            .h(px(20.0))
                                            .hit_slop(EdgeInsets::all(px(1.0)))
                                            .bg(rgb(0xfde68a)),
                                    )
                                    .child(
                                        view()
                                            .absolute()
                                            .left(px(120.0))
                                            .top(px(20.0))
                                            .w(px(40.0))
                                            .h(px(20.0))
                                            .bg(rgb(0xfca5a5)),
                                    )
                            } else {
                                row
                            }
                        };
                        row.into_element()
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

fn tracking_root(view: &NSView) -> Retained<NSView> {
    let mut cur = view.retain();
    loop {
        if cur.trackingAreas().iter().any(|area| {
            area.options()
                .contains(NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::MouseMoved)
        }) {
            return cur;
        }
        // SAFETY: mounted view's superview is alive on the main thread.
        cur = unsafe { cur.superview() }.expect("NSH root owns a tracking area");
    }
}

fn mouse_move(window: &NSWindow, at: NSPoint) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::MouseMoved,
        at,
        NSEventModifierFlags::empty(),
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        0,
        1,
        0.0,
    )
    .expect("synthetic mouse event")
}

fn pump(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.002));
    }
}

fn until(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + timeout;
    while !done() {
        assert!(Instant::now() < end, "{what} never happened");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.002));
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    NSApplication::sharedApplication(mtm).finishLaunching();
    SCROLL_Y.store(0, Ordering::SeqCst);
    SCROLL_ENTERS.store(0, Ordering::SeqCst);
    SCROLL_LEAVES.store(0, Ordering::SeqCst);
    STICKY_ENTERS.store(0, Ordering::SeqCst);
    STICKY_LEAVES.store(0, Ordering::SeqCst);
    ROW1_ENTERS.store(0, Ordering::SeqCst);
    ROW1_LEAVES.store(0, Ordering::SeqCst);
    ROW5_ENTERS.store(0, Ordering::SeqCst);
    OVERFLOW_ENTERS.store(0, Ordering::SeqCst);
    OVERFLOW_LEAVES.store(0, Ordering::SeqCst);

    // SAFETY: created on the main thread and retained until closed.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(220.0, 220.0), NSSize::new(320.0, 240.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained until closed below.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH scroll hover"));
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (320, 240),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Scene>()));
    crate::test_window::show_invisible_interactive(&window);

    let content = app.view();
    until("list mount", Duration::from_secs(5), || {
        find(&content, "list").is_some()
    });
    let list = find(&content, "list").unwrap();
    let root = tracking_root(&list);

    // 0. Hover overflow child A (row-2 at y=80..120, overflow children at
    // x=120..160 outside wrapper width 100). Scroll from A onto sibling
    // overflow child B (y=20): wrapper must stay hovered. Scroll past B
    // (y=60): wrapper must leave immediately.
    let overflow_pt = list.convertPoint_toView(NSPoint::new(140.0, 90.0), None);
    root.mouseMoved(&mouse_move(&window, overflow_pt));
    until(
        "overflow wrapper hovered via child A",
        Duration::from_secs(2),
        || OVERFLOW_ENTERS.load(Ordering::SeqCst) == 1,
    );
    SCROLL_Y.store(20, Ordering::SeqCst);
    pump(40);
    assert_eq!(
        OVERFLOW_LEAVES.load(Ordering::SeqCst),
        0,
        "scrolling between sibling overflow children must not emit MouseLeave on wrapper"
    );
    SCROLL_Y.store(60, Ordering::SeqCst);
    pump(40);
    assert_eq!(
        OVERFLOW_LEAVES.load(Ordering::SeqCst),
        1,
        "scrolling past all overflow children must emit MouseLeave on wrapper immediately"
    );
    SCROLL_Y.store(0, Ordering::SeqCst);
    pump(200);

    // 1. Hover row-1 (y=40..80, pointer at y=60) and scroll by just 1 pt:
    // the pointer is still inside row-1, so it must NOT emit a false leave.
    let row1_pt = list.convertPoint_toView(NSPoint::new(40.0, 60.0), None);
    root.mouseMoved(&mouse_move(&window, row1_pt));
    until("row-1 hovered", Duration::from_secs(2), || {
        ROW1_ENTERS.load(Ordering::SeqCst) == 1 && SCROLL_ENTERS.load(Ordering::SeqCst) == 1
    });
    SCROLL_Y.store(1, Ordering::SeqCst);
    pump(40);
    assert_eq!(
        ROW1_LEAVES.load(Ordering::SeqCst),
        0,
        "micro-scroll keeping pointer inside row-1 must not emit MouseLeave"
    );

    // 2. Scroll across row-1's boundary in a burst (< 120 ms between steps):
    // row-1 must leave immediately once it moves out from under the pointer,
    // while the scroll container stays hovered, and trailing repick picks row-5.
    for y in [40, 80, 120, 160] {
        SCROLL_Y.store(y, Ordering::SeqCst);
        pump(40);
        if y == 40 {
            assert_eq!(
                ROW1_LEAVES.load(Ordering::SeqCst),
                1,
                "row-1 must leave immediately once scrolled out from under pointer"
            );
            assert_eq!(
                SCROLL_LEAVES.load(Ordering::SeqCst),
                0,
                "scroll container itself must stay hovered during scroll"
            );
        }
    }
    until(
        "trailing repick hovered row-5",
        Duration::from_secs(2),
        || ROW5_ENTERS.load(Ordering::SeqCst) == 1,
    );
    assert_eq!(ROW1_LEAVES.load(Ordering::SeqCst), 1);
    assert_eq!(SCROLL_LEAVES.load(Ordering::SeqCst), 0);

    // 3. Hover the pinned sticky header (y=0..40, pointer at y=20) and scroll
    // further: the header stays pinned under the pointer, so it must NOT leave.
    let sticky_pt = list.convertPoint_toView(NSPoint::new(40.0, 20.0), None);
    root.mouseMoved(&mouse_move(&window, sticky_pt));
    until("sticky header hovered", Duration::from_secs(2), || {
        STICKY_ENTERS.load(Ordering::SeqCst) == 1
    });
    for y in [200, 240, 280] {
        SCROLL_Y.store(y, Ordering::SeqCst);
        pump(40);
        assert_eq!(
            STICKY_LEAVES.load(Ordering::SeqCst),
            0,
            "pinned sticky header under pointer must not emit MouseLeave at scroll y={y}"
        );
    }
    pump(200);
    assert_eq!(
        STICKY_LEAVES.load(Ordering::SeqCst),
        0,
        "pinned sticky header must remain hovered after trailing repick"
    );
    assert_eq!(STICKY_ENTERS.load(Ordering::SeqCst), 1);

    app.stop();
    window.close();
    println!(
        "scroll_hover: micro-scroll, sticky header & overflow sibling kept hover; exited rows left immediately; trailing repick picked row-5"
    );
}
