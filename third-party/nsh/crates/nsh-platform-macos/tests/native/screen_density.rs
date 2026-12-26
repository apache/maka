//! A window that moves to a screen of another density without changing its
//! size: `pixel_ratio()` follows, and an image decodes again at the new
//! screen's density, not only once something else resizes or restyles it.
//!
//! One screen is enough: the check answers AppKit's questions about the
//! density itself, then tells the window's views it changed, as AppKit
//! does after such a move.
//!
//! `NSH_SCREEN_DENSITY_CHECK_ONLY=1` runs this check alone.
use std::{
    cell::Cell,
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{element::desktop::window, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{
        ClassType, MainThreadMarker, MainThreadOnly, Message, msg_send,
        rc::Retained,
        runtime::{AnyObject, Imp, Sel},
        sel,
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
};
use objc2_quartz_core::CALayer;

/// The icon's side in points.
const SIDE: f32 = 24.0;
const ICON: &str = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' \
                    width='24' height='24'%3E%3Ccircle cx='12' cy='12' r='9'/%3E%3C/svg%3E";

thread_local! {
    /// The density of the screen the windows are on.
    static DENSITY: Cell<f64> = const { Cell::new(1.0) };
}

/// `pixel_ratio()` as the app, on its own thread, last read it (its bits).
static RATIO: AtomicU32 = AtomicU32::new(0);

fn ratio() -> f32 {
    f32::from_bits(RATIO.load(Ordering::SeqCst))
}

extern "C-unwind" fn backing_scale_factor(_: &NSWindow, _: Sel) -> f64 {
    DENSITY.get()
}

extern "C-unwind" fn convert_size_to_backing(_: &NSView, _: Sel, size: NSSize) -> NSSize {
    NSSize::new(size.width * DENSITY.get(), size.height * DENSITY.get())
}

/// Gives AppKit's two methods back when the check ends.
struct Densities([(&'static platform::objc2::runtime::Method, Imp); 2]);

impl Densities {
    fn answer() -> Self {
        let window = NSWindow::class()
            .instance_method(sel!(backingScaleFactor))
            .expect("-[NSWindow backingScaleFactor]");
        let view = NSView::class()
            .instance_method(sel!(convertSizeToBacking:))
            .expect("-[NSView convertSizeToBacking:]");
        // SAFETY: each function has its method's signature, and the main
        // thread, the only one here to use AppKit, is not in either.
        unsafe {
            let window_imp: Imp = std::mem::transmute(
                backing_scale_factor as extern "C-unwind" fn(&NSWindow, Sel) -> f64,
            );
            let view_imp: Imp = std::mem::transmute(
                convert_size_to_backing as extern "C-unwind" fn(&NSView, Sel, NSSize) -> NSSize,
            );
            Self([
                (window, window.set_implementation(window_imp)),
                (view, view.set_implementation(view_imp)),
            ])
        }
    }
}

impl Drop for Densities {
    fn drop(&mut self) {
        for (method, imp) in self.0 {
            // SAFETY: the method's own implementation.
            unsafe { method.set_implementation(imp) };
        }
    }
}

#[component]
fn Scene() -> impl IntoElement {
    window()
        .id("density")
        .title("NSH screen density")
        .default_size(size(px(200.0), px(120.0)))
        .content(|| {
            effect(|| RATIO.store(pixel_ratio().to_bits(), Ordering::SeqCst));
            view()
                .flex_1()
                .p(px(8.0))
                .bg(rgb(0xffffff))
                .child(image(ICON).test_id("icon").w(px(SIDE)).h(px(SIDE)))
        })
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

/// The width in pixels of the picture `layer` or a layer below it shows.
fn picture_width(layer: &CALayer) -> Option<isize> {
    // SAFETY: the main thread owns the layer tree, and an SVG's picture is
    // an `IOSurface`, whose `width` is an `NSInteger`.
    unsafe {
        if let Some(contents) = layer.contents() {
            let contents: &AnyObject = &contents;
            if contents.class().name() == c"IOSurface" {
                return Some(msg_send![contents, width]);
            }
        }
        layer
            .sublayers()
            .and_then(|l| l.iter().find_map(|l| picture_width(&l)))
    }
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

/// Tells `view` and the views in it that the density changed.
fn tell(view: &NSView) {
    view.viewDidChangeBackingProperties();
    for child in view.subviews() {
        tell(&child);
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let app_ns = NSApplication::sharedApplication(mtm);
    app_ns.finishLaunching();
    DENSITY.set(1.0);
    let _densities = Densities::answer();
    // The hidden host window; `Scene` opens the one under test.
    // SAFETY: main-thread creation; retained until after close.
    let host = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(120.0, 120.0), NSSize::new(480.0, 300.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the retained window is closed explicitly below.
    unsafe { host.setReleasedWhenClosed(false) };
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (480, 300),
            ..Default::default()
        },
    );
    host.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Scene>()));

    let content = || {
        app_ns
            .windows()
            .iter()
            .find(|w| w.title().to_string() == "NSH screen density")
            .and_then(|w| w.contentView())
    };
    let seen = || {
        let width = content()
            .and_then(|v| find(&v, "icon"))
            .and_then(|v| v.layer())
            .and_then(|l| picture_width(&l));
        (ratio(), width)
    };
    let at = |density: f64| {
        (
            density as f32,
            Some((f64::from(SIDE) * density).round() as isize),
        )
    };
    pump_until(5.0, || seen() == at(1.0));
    assert_eq!(seen(), at(1.0), "pixel_ratio() and the icon's pixels at 1x");

    let size = content().unwrap().frame().size;
    DENSITY.set(2.0);
    tell(&content().unwrap());
    pump_until(5.0, || seen() == at(2.0));
    assert_eq!(
        seen(),
        at(2.0),
        "pixel_ratio() and the icon's pixels after a move to a 2x screen"
    );
    // Back again: the larger picture may stay.
    DENSITY.set(1.0);
    tell(&content().unwrap());
    pump_until(5.0, || ratio() == 1.0);
    assert_eq!(ratio(), 1.0, "pixel_ratio() back on a 1x screen");
    assert_eq!(content().unwrap().frame().size, size, "no resize");
    println!("screen_density: pixel_ratio() and images follow a move to a 2x screen");

    app.stop();
    host.close();
}
