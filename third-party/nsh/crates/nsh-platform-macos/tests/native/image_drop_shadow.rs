//! A `drop-shadow()` filter on an image keeps its shadow's color and opacity
//! when AppKit changes the appearance: `-[NSView _viewDidChangeAppearance:]`
//! (from a `setAppearance:` on the window or `NSApplication`, as a color-scheme
//! change does) resets a view layer's `shadowOpacity` to 0. The shadow must be
//! re-applied instead of staying lost until an unrelated shape change.
//!
//! `NSH_IMAGE_DROP_SHADOW_CHECK_ONLY=1` runs this check alone (`--features dev`).

use std::{
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use nsh_core::{
    Color, Filter, Points, PropertyValue, StyleDecl, StyleKey,
    element::{ImageSrc, Style as ElementStyle},
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua,
        NSAppearanceNameDarkAqua, NSApplication, NSBackingStoreType, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
};

fn shadow_style(alpha_byte: u8) -> ElementStyle {
    let color = Color(0xdd33_3300 | u32::from(alpha_byte));
    let filter = Filter::DropShadow {
        offset_x: Points(3.0),
        offset_y: Points(3.0),
        blur: Points(0.0),
        color,
    };
    ElementStyle::from_decls([StyleDecl::Set(
        StyleKey::parse("filter").expect("filter style key"),
        PropertyValue::Filters(Rc::from(vec![(filter, true)])),
    )])
}

#[component]
fn Scene() -> impl IntoElement {
    let src = ImageSrc::rgba(16, 16, Arc::from(vec![0xff_u8; 16 * 16 * 4]));
    view()
        .size_full()
        .items_start()
        .gap(px(20.0))
        .p(px(12.0))
        .bg(rgb(0xffffff))
        .child(
            image(src.clone())
                .test_id("opaque")
                .w(px(50.0))
                .h(px(50.0))
                .inline_style(shadow_style(0xff)),
        )
        .child(
            image(src)
                .test_id("half")
                .w(px(50.0))
                .h(px(50.0))
                .inline_style(shadow_style(0x80)),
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

fn shadow_rgba(view: &NSView) -> Vec<f64> {
    unsafe extern "C" {
        fn CGColorGetComponents(c: *const core::ffi::c_void) -> *const f64;
        fn CGColorGetNumberOfComponents(c: *const core::ffi::c_void) -> usize;
    }
    unsafe {
        let layer = view.layer().expect("layer");
        let Some(cg) = layer.shadowColor() else {
            return Vec::new();
        };
        let p = &*cg as *const _ as *const core::ffi::c_void;
        let n = CGColorGetNumberOfComponents(p).min(4);
        let cp = CGColorGetComponents(p);
        (0..n).map(|i| *cp.add(i)).collect()
    }
}

fn assert_shadow(view: &NSView, want_alpha: f32, what: &str) {
    let layer = view.layer().expect("layer");
    let op = layer.shadowOpacity();
    assert!(
        (op - want_alpha).abs() < 0.02,
        "{what}: expected shadowOpacity {want_alpha}, got {op}"
    );
    let rgba = shadow_rgba(view);
    assert!(rgba.len() >= 3, "{what}: shadow color components {rgba:?}");
    assert!(
        (rgba[0] - 221.0 / 255.0).abs() < 0.02 && rgba[1] < 0.25 && rgba[2] < 0.25,
        "{what}: expected red shadow color, got {rgba:?}"
    );
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let app_ns = NSApplication::sharedApplication(mtm);
    app_ns.finishLaunching();
    app_ns.setAppearance(None);
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(140.0, 140.0), NSSize::new(220.0, 220.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.orderFront(None);
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (220, 220),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Scene>()));

    let mounted = pump_until(5.0, || {
        find(&app.view(), "opaque").is_some() && find(&app.view(), "half").is_some()
    });
    assert!(mounted, "the image views were never mounted");
    pump_until(0.5, || false);

    let opaque = find(&app.view(), "opaque").unwrap();
    let half = find(&app.view(), "half").unwrap();
    assert_shadow(&opaque, 1.0, "before appearance change (opaque)");
    assert_shadow(
        &half,
        0x80 as f32 / 255.0,
        "before appearance change (half)",
    );

    // Two real appearance switches, as a color scheme change performs them.
    let dark = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua });
    window.setAppearance(dark.as_deref());
    app_ns.setAppearance(dark.as_deref());
    pump_until(0.25, || false);
    let light = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua });
    window.setAppearance(light.as_deref());
    app_ns.setAppearance(light.as_deref());
    pump_until(0.25, || false);

    assert_shadow(&opaque, 1.0, "after appearance changes (opaque)");
    assert_shadow(
        &half,
        0x80 as f32 / 255.0,
        "after appearance changes (half)",
    );
    println!("image_drop_shadow: drop-shadow color and opacity survive appearance changes");

    app.stop();
    window.close();
    app_ns.setAppearance(None);
}
