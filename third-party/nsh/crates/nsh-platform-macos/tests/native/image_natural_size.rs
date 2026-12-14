//! An image whose bytes are in its source (a `data:` URI) and whose style
//! gives no size lays out at the size in its bytes, as an asset does: the
//! core reads the header when the source is set. It had laid out at
//! nothing, so the view was 0 × 0 and drew nothing (Omamail #545, a
//! `TextView`'s `renderImage` showing a mail's `cid:` picture). One side set
//! keeps the aspect ratio, also when a maximum width narrows it.
use std::time::{Duration, Instant};

use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSBitmapImageFileType,
        NSBitmapImageRepPropertyKey, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSDictionary, NSPoint, NSRect, NSRunLoop, NSSize},
};

/// A 60 × 30 red PNG.
const PNG: [u8; 116] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00, 0x1e, 0x08, 0x06, 0x00, 0x00, 0x00, 0x70, 0x98, 0x7d,
    0x4f, 0x00, 0x00, 0x00, 0x3b, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0xed, 0xcf, 0xc1, 0x00, 0x00,
    0x00, 0x08, 0x04, 0xb0, 0x90, 0xce, 0x9f, 0x22, 0xa3, 0x12, 0xc8, 0xa0, 0x3d, 0x06, 0xb0, 0xea,
    0x64, 0x3e, 0x29, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61,
    0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0x61, 0xe1, 0xdb, 0x02,
    0x65, 0xc9, 0x5b, 0x5a, 0x37, 0x6c, 0xa9, 0xef, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44,
    0xae, 0x42, 0x60, 0x82,
];

/// The PNG as a `data:` URI (percent-encoded).
fn uri() -> String {
    std::iter::once("data:image/png,".to_owned())
        .chain(PNG.iter().map(|b| format!("%{b:02X}")))
        .collect()
}

#[component]
fn Scene() -> impl IntoElement {
    view()
        .size_full()
        .items_start()
        .gap(px(8.0))
        .p(px(8.0))
        .bg(rgb(0xffffff))
        .child(image(uri()).test_id("unsized"))
        .child(image(uri()).test_id("wide").w(px(120.0)))
        .child(image(uri()).test_id("narrowed").max_w(px(40.0)))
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

/// Saves the window's content as `image_natural_size.png` in the
/// directory `NSH_IMAGE_SCREENSHOTS` names, when it names one.
fn screenshot(root: &NSView) {
    let Some(directory) = std::env::var_os("NSH_IMAGE_SCREENSHOTS") else {
        return;
    };
    root.displayIfNeeded();
    let bounds = root.bounds();
    let bitmap = root
        .bitmapImageRepForCachingDisplayInRect(bounds)
        .expect("bitmap");
    root.cacheDisplayInRect_toBitmapImageRep(bounds, &bitmap);
    let properties =
        NSDictionary::<NSBitmapImageRepPropertyKey, platform::objc2::runtime::AnyObject>::new();
    // SAFETY: an empty dictionary is valid for PNG.
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
    }
    .expect("PNG");
    let directory = std::path::PathBuf::from(directory);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("image_natural_size.png"), png.to_vec()).unwrap();
}

/// Runs the main run loop until `done` holds or `seconds` pass.
fn pump_until(seconds: f64, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        if done() {
            return true;
        }
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
    done()
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    // SAFETY: main-thread creation; retained until after close.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(120.0, 120.0), NSSize::new(200.0, 200.0)),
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
            size: (200, 200),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    window.orderFront(None);
    app.load(platform::App::Rust(platform::Root::of::<Scene>()));

    let size = |id: &str| {
        find(&app.view(), id).map(|v| {
            let s = v.frame().size;
            (s.width, s.height)
        })
    };
    let laid_out = pump_until(5.0, || {
        ["unsized", "wide", "narrowed"]
            .iter()
            .all(|id| size(id).is_some())
    });
    assert!(laid_out, "the image views were never mounted");
    // Let the images decode and draw before a screenshot.
    pump_until(0.5, || false);
    screenshot(&app.view());
    assert_eq!(
        size("unsized"),
        Some((60.0, 30.0)),
        "an unsized data: image lays out at its own size"
    );
    assert_eq!(
        size("wide"),
        Some((120.0, 60.0)),
        "a width keeps the aspect ratio"
    );
    assert_eq!(
        size("narrowed"),
        Some((40.0, 20.0)),
        "a maximum width keeps the aspect ratio"
    );
    println!("image_natural_size: an unsized data: image lays out at the size in its bytes");

    app.stop();
    window.close();
}
