//! An out-of-sight stale text whose container widens (shrinking the text's
//! wrapped height completely above a scroll viewport) must not leave its old
//! narrow-tall `CALayer.contents` hanging down into the visible viewport.
//!
//! Text content layers use `kCAGravityBottomLeft` (unscaled 1:1 pinned to the
//! visual top left) and leave `masksToBounds` off unless the view clips (#5341).
//! Checked in a real AppKit window:
//! 1. Render a narrow column inside a scroll view with a long red paragraph
//!    above a white spacer, scrolled so the bottom of the red paragraph shows
//!    at the top of the viewport.
//! 2. Widen the column so the red paragraph reflows shorter completely above
//!    the scroll offset, while keeping the scroll view stationary.
//! 3. Assert zero red pixels leak into the scroll viewport and `masksToBounds`
//!    stays off on the non-clipping text view (#5341).
//! 4. Scroll back to the top and assert the red paragraph immediately paints
//!    in its new wide layout with no old tall pixels below its wide box.

use std::{
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    time::{Duration, Instant},
};

use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
};
use objc2_quartz_core::CATransaction;

static WIDE: AtomicBool = AtomicBool::new(false);
static SCROLL_Y: AtomicU32 = AtomicU32::new(0);

const NARROW_W: f32 = 120.0;
const WIDE_W: f32 = 420.0;
const VIEWPORT_H: f32 = 240.0;
const COPY: &str = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega";

#[component]
fn Demo() -> impl IntoElement {
    let scroller = element_ref();
    let wide = signal(WIDE.load(Ordering::SeqCst));
    let at = signal(SCROLL_Y.load(Ordering::SeqCst));
    set_interval(Duration::from_millis(2), move || {
        let want_wide = WIDE.load(Ordering::SeqCst);
        if want_wide != wide.get_untracked() {
            wide.set(want_wide);
        }
        let want_y = SCROLL_Y.load(Ordering::SeqCst);
        if want_y != at.get_untracked() {
            at.set(want_y);
            scroller.scroll_to(Point::new(px(0.0), px(want_y as f32)), false);
        }
    });

    view().size_full().bg(rgb(0xffffff)).child(
        scroll()
            .test_id("scroller")
            .element_ref(&scroller)
            .w(px(WIDE_W))
            .h(px(VIEWPORT_H))
            .bg(rgb(0xffffff))
            .child(
                view()
                    .flex_col()
                    .w(move || px(if wide.get() { WIDE_W } else { NARROW_W }))
                    .child(
                        text(COPY)
                            .test_id("above")
                            .text_size(px(16.0))
                            .line_height(px(22.0))
                            .text_color(rgb(0xdc2626))
                            .on_press(|| {}),
                    )
                    // Transparent filler below the paragraph (matching sibling text rows)
                    // so the scroll view can stay scrolled past the widened paragraph's height
                    // without masking any leaked bitmap hanging below `"above"`.
                    .child(view().w_full().h(px(600.0))),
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

fn pump(secs: f64) {
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(secs));
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        pump(0.005);
    }
}

struct Capture {
    w: usize,
    h: usize,
    bpr: usize,
    scale_x: f64,
    scale_y: f64,
    bytes: Vec<u8>,
}

impl Capture {
    /// Whether any pixel in point rect `[x0, x1) × [y0, y1)` is clearly red
    /// (from the `#dc2626` paragraph over the `#ffffff` background).
    fn has_red_in(&self, x0: f64, y0: f64, x1: f64, y1: f64) -> bool {
        let px0 = ((x0 * self.scale_x).floor().max(0.0) as usize).min(self.w);
        let px1 = ((x1 * self.scale_x).ceil().max(0.0) as usize).min(self.w);
        let py0 = ((y0 * self.scale_y).floor().max(0.0) as usize).min(self.h);
        let py1 = ((y1 * self.scale_y).ceil().max(0.0) as usize).min(self.h);
        for y in py0..py1 {
            let row = y * self.bpr;
            for x in px0..px1 {
                let i = row + x * 4;
                let (r, g, b) = (self.bytes[i], self.bytes[i + 1], self.bytes[i + 2]);
                if r > 180 && g < 120 && b < 120 {
                    return true;
                }
            }
        }
        false
    }
}

/// Captures `view`'s current rendered appearance into an RGBA bitmap.
fn capture_layer_tree(view: &NSView) -> Capture {
    CATransaction::flush();
    let bounds = view.bounds();
    let rep = view
        .bitmapImageRepForCachingDisplayInRect(bounds)
        .expect("a bitmap image rep");
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    let w = rep.pixelsWide() as usize;
    let h = rep.pixelsHigh() as usize;
    let bpr = rep.bytesPerRow() as usize;
    // SAFETY: `rep` owns its contiguous `bpr * h` byte pixel buffer.
    let bytes = unsafe { std::slice::from_raw_parts(rep.bitmapData(), bpr * h) }.to_vec();
    Capture {
        w,
        h,
        bpr,
        scale_x: w as f64 / bounds.size.width.max(1.0),
        scale_y: h as f64 / bounds.size.height.max(1.0),
        bytes,
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();

    WIDE.store(false, Ordering::SeqCst);
    SCROLL_Y.store(0, Ordering::SeqCst);

    // SAFETY: main-thread creation; retained until explicitly closed below.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(
                NSPoint::new(80.0, 80.0),
                NSSize::new(f64::from(WIDE_W), f64::from(VIEWPORT_H)),
            ),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained window is closed explicitly.
    unsafe { window.setReleasedWhenClosed(false) };
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (WIDE_W as i32, VIEWPORT_H as i32),
            ..Default::default()
        },
    );
    let root = app.view();
    window.setContentView(Some(&root));
    window.orderFront(None);
    app.load(platform::App::Rust(platform::Root::of::<Demo>()));

    until("narrow paragraph mounts", || {
        find(&root, "above").is_some_and(|v| v.frame().size.width as f32 == NARROW_W)
    });
    pump(0.05);

    let scroller = find(&root, "scroller").expect("scroller");
    let above = find(&root, "above").expect("above paragraph");
    let narrow_h = above.frame().size.height;
    assert!(
        narrow_h > 180.0,
        "narrow paragraph should wrap tall, got {narrow_h}"
    );
    assert!(
        !above.layer().expect("above layer").masksToBounds(),
        "non-clipping text view keeps masksToBounds off (#5341)"
    );

    // Scroll so the bottom of the narrow paragraph sits inside the viewport
    // (above where the widened paragraph will end).
    let scroll_y: u32 = 120;
    assert!(
        narrow_h > f64::from(scroll_y) + 40.0,
        "narrow paragraph ({narrow_h}) must extend into viewport past y={scroll_y}"
    );
    SCROLL_Y.store(scroll_y, Ordering::SeqCst);
    until("narrow paragraph reaches into scrolled viewport", || {
        let cap = capture_layer_tree(&scroller);
        cap.has_red_in(
            0.0,
            0.0,
            f64::from(NARROW_W),
            narrow_h - f64::from(scroll_y),
        )
    });

    // Widen the column: the paragraph reflows much shorter (completely above y=120).
    WIDE.store(true, Ordering::SeqCst);
    until("paragraph widens and shrinks above viewport", || {
        find(&root, "above").is_some_and(|v| {
            let s = v.frame().size;
            s.width as f32 == WIDE_W && s.height < f64::from(scroll_y) - 20.0
        })
    });
    pump(0.05);

    let above = find(&root, "above").expect("above paragraph after widen");
    let wide_h = above.frame().size.height;
    assert!(
        !above.layer().expect("above layer").masksToBounds(),
        "fix must not re-enable masksToBounds on non-clipping text views (#5341)"
    );
    let after_widen = capture_layer_tree(&scroller);
    assert!(
        !after_widen.has_red_in(0.0, 0.0, f64::from(WIDE_W), f64::from(VIEWPORT_H)),
        "stale narrow-tall text bitmap must not leak red pixels into the viewport after widening (narrow_h={narrow_h}, wide_h={wide_h}, scroll_y={scroll_y})"
    );

    // Scroll back to top: the widened paragraph must render immediately across the wide box.
    SCROLL_Y.store(0, Ordering::SeqCst);
    until("widened paragraph draws on scroll back to top", || {
        let cap = capture_layer_tree(&scroller);
        cap.has_red_in(f64::from(NARROW_W) + 40.0, 0.0, f64::from(WIDE_W), wide_h)
    });
    let scrolled_back = capture_layer_tree(&scroller);
    assert!(
        !scrolled_back.has_red_in(0.0, wide_h + 10.0, f64::from(WIDE_W), f64::from(VIEWPORT_H)),
        "no stale pixels may remain below the widened paragraph (wide_h={wide_h})"
    );

    app.stop();
    window.close();
    println!(
        "stale_text_overflow: ok (narrow_h={narrow_h:.1} -> wide_h={wide_h:.1} at scroll_y={scroll_y})"
    );
}
