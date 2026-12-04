//! A fixed-size `<Image>` on macOS bakes `filter: blur()` into its decoded
//! pixels rather than compositing it per frame. When `transitionProperty`
//! includes `filter`, clearing `blur(18px)` to `none` must still invalidate
//! the image and re-decode sharp pixels instead of getting stuck blurred.
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_core::{element::ImageSrc, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSColorSpace, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
};

static BLURRED: AtomicBool = AtomicBool::new(true);

fn split_rgba() -> Arc<[u8]> {
    let mut pixels = vec![0u8; 64 * 64 * 4];
    for y in 0..64 {
        for x in 0..64 {
            let i = (y * 64 + x) * 4;
            if x < 32 {
                pixels[i] = 255;
            }
            pixels[i + 3] = 255;
        }
    }
    Arc::from(pixels)
}

#[component]
fn Scene() -> impl IntoElement {
    let blurred = signal(true);
    set_interval(Duration::from_millis(5), move || {
        let next = BLURRED.load(Ordering::SeqCst);
        if blurred.get_untracked() != next {
            blurred.set(next);
        }
    });
    let src = ImageSrc::rgba(64, 64, split_rgba());
    view().size_full().bg(rgb(0x000000)).child(
        image(src)
            .test_id("pic")
            .w(px(64.0))
            .h(px(64.0))
            .transition_filter()
            .duration(200.0)
            .style_when(blurred, |s| s.blur(px(18.0))),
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

/// Samples the red channel (0..=255) of `pic` at fractional `(fx, fy)` in sRGB.
fn red_at(pic: &NSView, fx: f64, fy: f64) -> u8 {
    pic.displayIfNeeded();
    let bounds = pic.bounds();
    let bitmap = pic
        .bitmapImageRepForCachingDisplayInRect(bounds)
        .expect("bitmap");
    pic.cacheDisplayInRect_toBitmapImageRep(bounds, &bitmap);
    let x = ((bitmap.pixelsWide() as f64) * fx).round() as isize;
    let y = ((bitmap.pixelsHigh() as f64) * fy).round() as isize;
    let color = bitmap
        .colorAtX_y(x, y)
        .expect("pixel")
        .colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())
        .expect("sRGB");
    (color.redComponent() * 255.0).round() as u8
}

fn pump_until(seconds: f64, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        if done() {
            return true;
        }
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.01));
    }
    done()
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    BLURRED.store(true, Ordering::SeqCst);
    // SAFETY: main-thread creation; retained until after close.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(120.0, 120.0), NSSize::new(160.0, 160.0)),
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
            size: (160, 160),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    window.orderFront(None);
    app.load(platform::App::Rust(platform::Root::of::<Scene>()));

    let mut pic = None;
    assert!(
        pump_until(2.0, || {
            pic = find(&app.view(), "pic");
            pic.as_ref().is_some_and(|v| red_at(v, 0.72, 0.5) >= 20)
        }),
        "initial blurred image did not bleed red into the right half"
    );
    let pic = pic.unwrap();
    assert!(
        red_at(&pic, 0.25, 0.5) > 100,
        "left half should show red pixels"
    );

    BLURRED.store(false, Ordering::SeqCst);

    assert!(
        pump_until(2.0, || red_at(&pic, 0.72, 0.5) <= 5
            && red_at(&pic, 0.25, 0.5) >= 235),
        "image stayed blurred after clearing blur(18px) to none with transitionProperty: filter (left={}, right={})",
        red_at(&pic, 0.25, 0.5),
        red_at(&pic, 0.72, 0.5),
    );
    println!(
        "image_filter_transition: clearing blur(18px) to none with transitionProperty: filter re-decodes sharp pixels"
    );

    app.stop();
    window.close();
}
