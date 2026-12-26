//! A scroll view with fading edges shows its content while it moves, not
//! only once the trailing bounds commit lands (#6626). A moving offset is
//! the container layer's `sublayerTransform`, which Core Animation applies
//! to the container's mask as well: the fading-edge mask has to be put back
//! by it, or it leaves the viewport with the content it first covered and
//! everything scrolled in stays blank. Read back by rendering the scroll
//! view's layer while the transform is live.
//!
//! `NSH_FADING_SCROLL_CHECK_ONLY=1` runs this check alone.

use std::{
    sync::atomic::{AtomicI32, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{FadingEdge, geometry::point, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message,
        rc::{Retained, autoreleasepool},
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_quartz_core::CALayer;

const SIZE: usize = 200;

static SCROLL_Y: AtomicI32 = AtomicI32::new(0);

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
            .w(px(SIZE as f32))
            .h(px(SIZE as f32))
            .fading_edge_length(|| FadingEdge::both(px(12.0)))
            .child(view().children((0..60).map(|_| view().h(px(40.0)).bg(rgb(0xff0000))))),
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

/// The scroll view's container layer: the one its mask fades.
fn container(list: &NSView) -> Option<Retained<CALayer>> {
    list.subviews()
        .iter()
        .find(|v| v.class().name().to_str() != Ok("NshScrollOverlay"))
        .and_then(|c| c.layer())
}

/// The red and alpha of the scroll view's center, rendered from its layer.
fn center(layer: &CALayer) -> (u8, u8) {
    let space = CGColorSpace::new_device_rgb().unwrap();
    // SAFETY: a bitmap context over memory it owns, read before it goes.
    unsafe {
        let context = CGBitmapContextCreate(
            std::ptr::null_mut(),
            SIZE,
            SIZE,
            8,
            SIZE * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
        .unwrap();
        layer.renderInContext(&context);
        let data = std::slice::from_raw_parts(
            CGBitmapContextGetData(Some(&context)).cast::<u8>(),
            SIZE * SIZE * 4,
        );
        let at = (SIZE / 2 * SIZE + SIZE / 2) * 4;
        (data[at], data[at + 3])
    }
}

fn pump(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        autoreleasepool(|_| {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.002));
        });
    }
}

/// Runs the main run loop until `done` holds, for at most 5 s.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !autoreleasepool(|_| done()) {
        assert!(Instant::now() < end, "{what}");
        pump(2);
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    SCROLL_Y.store(0, Ordering::SeqCst);
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(760.0, 260.0), NSSize::new(240.0, 240.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    window.setTitle(&NSString::from_str("NSH fading scroll"));
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (240, 240),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Scene>()));
    crate::test_window::show_invisible(&window);
    let root = app.view();
    until("the scroll view is laid out with its mask", || {
        find(&root, "list")
            .and_then(|l| container(&l))
            .is_some_and(|c| c.mask().is_some() && c.bounds().size.height as usize == SIZE)
    });
    pump(300);
    let list = find(&root, "list").unwrap();
    let layer = list.layer().expect("the scroll view's layer");
    let (red, alpha) = center(&layer);
    assert!(
        red > 200 && alpha > 200,
        "at rest the rows show: red {red}, alpha {alpha}"
    );

    // Scroll on in steps faster than the bounds commit (140 ms), so the
    // offset stays the sublayers' transform, and look at each step.
    let mut seen = 0;
    for step in 1..=12 {
        let y = step * 120;
        SCROLL_Y.store(y, Ordering::SeqCst);
        until("the scroll view moves", || {
            container(&list).is_some_and(|c| {
                let t = c.sublayerTransform();
                (c.bounds().origin.y - t.m42 - y as f64).abs() < 0.5
            })
        });
        let c = container(&list).unwrap();
        if c.sublayerTransform().m42 == 0.0 {
            // The bounds were committed: nothing moves under the mask.
            continue;
        }
        seen += 1;
        let (red, alpha) = center(&layer);
        assert!(
            red > 200 && alpha > 200,
            "scrolled to {y} with the offset still the sublayers' transform \
             ({}), the rows must show: red {red}, alpha {alpha}",
            c.sublayerTransform().m42
        );
    }
    assert!(seen > 0, "no step was caught before its bounds commit");
    println!("fading_scroll: {seen} moving steps show their rows through the fading-edge mask");
    app.stop();
    window.close();
}
