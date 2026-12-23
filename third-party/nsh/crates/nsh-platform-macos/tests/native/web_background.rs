//! A web view whose node has an opaque `backgroundColor` lets its
//! `WKWebView` draw its own background (`drawsBackground`), as on Linux and
//! Windows; a transparent one keeps it off, so the views behind show
//! through. Changing the background at run time switches between the two
//! (#6196). Read from the `WKWebView`s of a real `AppView`.
//!
//! `NSH_WEB_BACKGROUND_CHECK_ONLY=1` runs it alone.
use std::sync::atomic::{AtomicBool, Ordering};

use nsh_core::{element::web_view, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained, runtime::AnyObject},
    objc2_app_kit::{NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask},
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};

static OPAQUE: AtomicBool = AtomicBool::new(true);

/// Nothing answers there: the web views stay before their first paint.
const URL: &str = "http://127.0.0.1:9/page";

#[component]
fn Page() -> impl IntoElement {
    let opaque = signal(true);
    set_interval(std::time::Duration::from_millis(2), move || {
        opaque.set(OPAQUE.load(Ordering::SeqCst))
    });
    view()
        .flex_1()
        .flex_row()
        .bg(rgb(0xff0000))
        .child(
            web_view(URL)
                .w(px(300.0))
                .h(px(160.0))
                .style_when(move || opaque.get(), |s| s.bg(rgb(0xffffff)))
                .style_when(move || !opaque.get(), |s| s.bg(rgba(0x00000000))),
        )
        .child(web_view(URL).w(px(200.0)).h(px(160.0)))
}

fn web_views(view: Retained<NSView>, out: &mut Vec<Retained<NSView>>) {
    if view.class().name().to_bytes().ends_with(b"WKWebView") {
        out.push(view);
        return;
    }
    for child in view.subviews().iter() {
        web_views(child, out);
    }
}

/// `drawsBackground` of the `WKWebView` `width` points wide under `root`.
fn draws(root: &Retained<NSView>, width: f64) -> Option<bool> {
    let mut found = Vec::new();
    web_views(root.clone(), &mut found);
    let web = found
        .iter()
        .find(|v| (v.frame().size.width - width).abs() < 0.5)?;
    // SAFETY: WebKit's key, read on the main thread.
    unsafe {
        let v: Retained<AnyObject> =
            msg_send![&**web, valueForKey: &*NSString::from_str("drawsBackground")];
        Some(msg_send![&v, boolValue])
    }
}

#[repr(C)]
struct CGColor([u8; 0]);
// SAFETY: Core Graphics' opaque `CGColorRef`, as AppKit encodes it.
unsafe impl nsh_platform_macos::objc2::RefEncode for CGColor {
    const ENCODING_REF: nsh_platform_macos::objc2::Encoding =
        nsh_platform_macos::objc2::Encoding::Pointer(&nsh_platform_macos::objc2::Encoding::Struct(
            "CGColor",
            &[],
        ));
}
unsafe extern "C" {
    fn CGColorGetAlpha(color: *const CGColor) -> f64;
}

/// The layers of the `WKWebView` `width` points wide (its own, not the web
/// content process's) with a visible background color, as `depth:class
/// alpha` lines.
fn painted_layers(root: &Retained<NSView>, width: f64) -> Vec<String> {
    fn walk(layer: &AnyObject, depth: usize, out: &mut Vec<String>) {
        // SAFETY: CALayer's API on the main thread.
        unsafe {
            let bg: *const CGColor = msg_send![layer, backgroundColor];
            let hidden: bool = msg_send![layer, isHidden];
            if !bg.is_null() && !hidden && CGColorGetAlpha(bg) > 0.0 {
                out.push(format!(
                    "{depth}:{} alpha={:.2}",
                    layer.class().name().to_string_lossy(),
                    CGColorGetAlpha(bg)
                ));
            }
            let subs: Option<Retained<nsh_platform_macos::objc2_foundation::NSArray<AnyObject>>> =
                msg_send![layer, sublayers];
            if let Some(subs) = subs {
                for sub in subs.iter() {
                    walk(&sub, depth + 1, out);
                }
            }
        }
    }
    let mut found = Vec::new();
    web_views(root.clone(), &mut found);
    let mut out = Vec::new();
    if let Some(web) = found
        .iter()
        .find(|v| (v.frame().size.width - width).abs() < 0.5)
    {
        // SAFETY: NSView's layer on the main thread.
        let layer: Option<Retained<AnyObject>> = unsafe { msg_send![&**web, layer] };
        if let Some(layer) = layer {
            walk(&layer, 0, &mut out);
        }
    }
    out
}

fn pump(seconds: f64) {
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds));
}

/// Pumps until `draws(root, width)` is `want`, or panics after 3 s.
fn wait(root: &Retained<NSView>, width: f64, want: bool, what: &str) {
    for _ in 0..300 {
        if draws(root, width) == Some(want) {
            return;
        }
        pump(0.01);
    }
    panic!(
        "{what}: drawsBackground is {:?}, not {want}",
        draws(root, width)
    );
}

/// Pumps until no layer of the web view `width` points wide paints a
/// background, or panics after 3 s.
fn settle(root: &Retained<NSView>, width: f64, what: &str) {
    for _ in 0..300 {
        if painted_layers(root, width).is_empty() {
            return;
        }
        pump(0.01);
    }
    panic!("{what}: still painted {:?}", painted_layers(root, width));
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    OPAQUE.store(true, Ordering::SeqCst);
    // SAFETY: created on the main thread and retained until after close.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(520.0, 200.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (520, 200),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.orderFront(None);
    let root = app.view();
    wait(&root, 300.0, true, "opaque white at mount");
    wait(&root, 200.0, false, "transparent at mount");
    OPAQUE.store(false, Ordering::SeqCst);
    wait(&root, 300.0, false, "opaque → transparent");
    // WebKit drops the background it painted in its own layers, so the
    // view behind shows again.
    settle(&root, 300.0, "opaque → transparent");
    settle(&root, 200.0, "the transparent one");
    OPAQUE.store(true, Ordering::SeqCst);
    wait(&root, 300.0, true, "transparent → opaque");
    assert_eq!(
        draws(&root, 200.0),
        Some(false),
        "the transparent one stays off"
    );
    println!("web_background: opaque draws, transparent does not, run-time switch follows");
    app.stop();
    window.close();
    pump(0.2);
}
