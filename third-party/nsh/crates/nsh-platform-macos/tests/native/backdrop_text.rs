//! A box with a backdrop (glass, or a blur where AppKit has no glass) whose
//! only child is a text draws the text over the backdrop: the text is not a
//! leaf layer in the box's own layer, which AppKit draws below the backdrop
//! view in process (the scripts' screenshots), where glass hid it and a
//! blur veiled it.
use std::time::{Duration, Instant};

use nsh_core::{GlassEffect, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
};

fn pill(id: &'static str, glass: bool, label: &'static str) -> AnyElement {
    let v = view()
        .test_id(id)
        .flex_row()
        .items_center()
        .h(px(32.0))
        .px(px(14.0))
        .rounded(px(16.0))
        .bg(rgba(0xffffff40))
        .backdrop_blur(20.0);
    let v = if glass {
        v.glass_effect(GlassEffect::Regular)
    } else {
        v
    };
    // No `testID` on the text: it would keep the text a view anyway.
    v.child(text(label).text_size(px(13.0)).text_color(rgb(0x000000)))
        .into_element()
}

#[component]
fn Pills() -> impl IntoElement {
    view()
        .flex_1()
        .p(px(24.0))
        .gap(px(16.0))
        .items_start()
        .bg(rgb(0x8ab4f8))
        .child(pill("glass", true, "Only text"))
        .child(pill("blur", false, "Blurred text"))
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

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.001));
    }
}

/// Pixels in `pill` (drawn in process with the rest of `root`) dark enough
/// to be the black text: none where a backdrop covers it.
fn dark_pixels(root: &NSView, pill: &NSView) -> usize {
    root.displayIfNeeded();
    let bounds = root.bounds();
    let rep = root
        .bitmapImageRepForCachingDisplayInRect(bounds)
        .expect("bitmap");
    root.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    let scale = rep.pixelsWide() as f64 / bounds.size.width;
    let r = pill.convertRect_toView(pill.bounds(), Some(root));
    let top = if root.isFlipped() {
        r.origin.y
    } else {
        bounds.size.height - r.origin.y - r.size.height
    };
    let (x0, x1) = (
        (r.origin.x * scale) as isize,
        ((r.origin.x + r.size.width) * scale) as isize,
    );
    let (y0, y1) = (
        (top * scale) as isize,
        ((top + r.size.height) * scale) as isize,
    );
    let mut dark = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let Some(c) = rep.colorAtX_y(x, y) else {
                continue;
            };
            let luma =
                0.299 * c.redComponent() + 0.587 * c.greenComponent() + 0.114 * c.blueComponent();
            if luma < 0.25 {
                dark += 1;
            }
        }
    }
    dark
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    // SAFETY: created on the main thread and retained until after close.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(320.0, 200.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (320, 200),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Pills>()));
    window.orderFront(None);
    let root = app.view();
    until("pills mounted", || {
        find(&root, "glass").is_some() && find(&root, "blur").is_some()
    });
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.5));
    for id in ["glass", "blur"] {
        let pill = find(&root, id).unwrap();
        let subviews = pill.subviews();
        assert!(
            subviews.count() >= 2,
            "{id}: the text is a view beside the backdrop ({} subviews)",
            subviews.count()
        );
        // Text shows up as dark pixels once its raster is in.
        until(&format!("{id}: text drawn over the backdrop"), || {
            dark_pixels(&root, &pill) > 20
        });
    }
    app.stop();
    window.close();
    println!("backdrop_text: a lone text draws over glass and blur");
}
