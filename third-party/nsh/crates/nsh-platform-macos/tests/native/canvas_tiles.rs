//! A long canvas drawing panned as a whole by animated values is shown as
//! tiles (`canvas/tiles.rs`): layers holding rasterized pictures under a
//! container the pan moves, with no content layer replaying it.

use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{element::Painter, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_quartz_core::CALayer;

/// The horizontal pan the test sets.
static PAN: AtomicU32 = AtomicU32::new(0);

#[component]
fn Scene() -> impl IntoElement {
    let x = animated_value(0.0);
    let y = animated_value(0.0);
    set_interval(Duration::from_millis(5), move || {
        x.set(PAN.load(Ordering::SeqCst) as f32);
    });
    view().size_full().child(
        canvas(move || {
            let mut p = Painter::new()
                .save()
                .translate(&x, &y)
                .fill_color(rgb(0xff0000))
                .fill_rect(10.0, 10.0, 40.0, 40.0)
                .fill_color(rgb(0x808080));
            // Enough operations to be tiled, far from the red square.
            for i in 0..600 {
                p = p.fill_rect(
                    1000.0 + (i % 40) as f32 * 30.0,
                    (i / 40) as f32 * 30.0,
                    8.0,
                    8.0,
                );
            }
            p.restore()
        })
        .test_id("tiled")
        .w(px(320.0))
        .h(px(240.0)),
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

fn sublayers(layer: &CALayer) -> Vec<Retained<CALayer>> {
    // SAFETY: the main thread owns the layer tree.
    unsafe { layer.sublayers() }.map_or_else(Vec::new, |s| s.iter().collect())
}

/// The canvas's content layers (drawn by a delegate) and the container of
/// its tiles (in a layer clipping to the view).
fn layers(view: &NSView) -> (usize, Option<Retained<CALayer>>) {
    let Some(layer) = view.layer() else {
        return (0, None);
    };
    let all = sublayers(&layer);
    let content = all.iter().filter(|l| l.delegate().is_some()).count();
    let container = all
        .iter()
        .filter(|l| l.delegate().is_none() && l.masksToBounds())
        .find_map(|clip| sublayers(clip).into_iter().next());
    (content, container)
}

/// Whether some tile shows a picture.
fn tiles_shown(container: &CALayer) -> bool {
    sublayers(container)
        .iter()
        // SAFETY: reading the contents object, not using it.
        .any(|t| !t.isHidden() && unsafe { t.contents() }.is_some())
}

/// The red of the pixel at `(x, y)` points of `layer` rendered, top down
/// or bottom up (as the layer's geometry is flipped or not).
fn red_at(layer: &CALayer, x: usize, y: usize) -> bool {
    let (w, h) = (320, 240);
    let space = CGColorSpace::new_device_rgb().unwrap();
    // SAFETY: Core Graphics allocates and owns the pixel buffer while read.
    unsafe {
        let cx = CGBitmapContextCreate(
            std::ptr::null_mut(),
            w,
            h,
            8,
            w * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
        .unwrap();
        layer.renderInContext(&cx);
        let data =
            std::slice::from_raw_parts(CGBitmapContextGetData(Some(&cx)).cast::<u8>(), w * h * 4);
        let red = |y: usize| {
            let at = (y * w + x) * 4;
            data[at] > 200 && data[at + 1] < 60
        };
        red(y) || red(h - 1 - y)
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    // SAFETY: main-thread creation; retained until after close.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(120.0, 120.0), NSSize::new(320.0, 240.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the retained window is closed explicitly below.
    unsafe { window.setReleasedWhenClosed(false) };
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (320, 240),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    window.orderFront(None);
    PAN.store(0, Ordering::SeqCst);
    app.load(platform::App::Rust(platform::Root::of::<Scene>()));

    until("the canvas shows tiles", || {
        find(&app.view(), "tiled").is_some_and(|v| layers(&v).1.is_some_and(|c| tiles_shown(&c)))
    });
    let canvas = find(&app.view(), "tiled").unwrap();
    assert_eq!(layers(&canvas).0, 0, "a tiled canvas has no content layer");
    let host = canvas.layer().unwrap();
    until("the red square is drawn", || red_at(&host, 30, 30));

    // A pan moves the tiles' container, nothing else.
    PAN.store(100, Ordering::SeqCst);
    until("the pan moves the tiles", || {
        layers(&canvas)
            .1
            .is_some_and(|c| c.transform().m41 == 100.0)
    });
    assert_eq!(layers(&canvas).0, 0, "panning makes no content layer");
    assert!(red_at(&host, 130, 30), "the square moved with the pan");
    assert!(!red_at(&host, 30, 30), "and left where it was");
    println!("canvas_tiles: tiled, no content layer, panned by moving the tiles");

    app.stop();
    window.close();
}
