//! #6252: an input draws its text and placeholder in the `fontSmoothing` it
//! inherits, as `Text` does: under `antialiased`, without the font smoothing
//! that darkens the stems. Single-line fields (idle and edited), their
//! placeholders (masked ones too), multiline text views and their
//! placeholders each draw lighter than under `auto`, and go back when the
//! smoothing changes back. The multiline text view keeps TextKit 2. Read
//! from a real `AppView` in a window, each input drawn into a bitmap that
//! allows font smoothing, as the screen does.
//!
//! `NSH_INPUT_SMOOTHING_CHECK_ONLY=1` runs this check alone.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use nsh_base::input;
use nsh_core::{FontSmoothing, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained, runtime::AnyObject,
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSGraphicsContext, NSTextField,
        NSTextView, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRange, NSRect, NSRunLoop, NSSize},
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetBytesPerRow, CGBitmapContextGetData, CGColorSpace,
    CGContext, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};

/// The inputs' smoothing: `antialiased` when set, `auto` otherwise.
static ANTIALIASED: AtomicBool = AtomicBool::new(false);

const TEXT: &str = "Hamburgefonstiv";
const INPUTS: [&str; 5] = ["line", "line-hint", "masked-hint", "area", "area-hint"];

#[component]
fn Page() -> impl IntoElement {
    let antialiased = signal(false);
    set_interval(Duration::from_millis(5), move || {
        let now = ANTIALIASED.load(Ordering::SeqCst);
        if antialiased.get_untracked() != now {
            antialiased.set(now);
        }
    });
    let field = |id: &'static str| {
        input()
            .test_id(id)
            .w(px(240.0))
            .h(px(32.0))
            .text_size(px(15.0))
            .text_color(rgb(0x111111))
            .placeholder_color(rgb(0x111111))
    };
    view()
        .size_full()
        .p(px(24.0))
        .gap(px(8.0))
        .bg(rgb(0xffffff))
        .style_with(move |s| {
            s.font_smoothing(if antialiased.get() {
                FontSmoothing::Antialiased
            } else {
                FontSmoothing::Auto
            })
        })
        .child(field("line").default_value(TEXT))
        .child(field("line-hint").placeholder(TEXT))
        .child(field("masked-hint").masked(true).placeholder(TEXT))
        .child(
            field("area")
                .multiline(true)
                .h(px(40.0))
                .default_value(TEXT),
        )
        .child(
            field("area-hint")
                .multiline(true)
                .h(px(40.0))
                .placeholder(TEXT),
        )
}

fn find(view: &NSView, matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    if matches(view) {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|child| find(&child, matches))
}

fn input_view(root: &NSView, id: &str) -> Option<Retained<NSView>> {
    find(root, &|v| {
        v.accessibilityIdentifier()
            .is_some_and(|s| s.to_string() == id)
    })
}

fn settle() {
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.05));
}

/// Runs the loop until `done`, failing with `what` after a few seconds.
fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        settle();
    }
}

/// The summed coverage of what `view` and its subviews draw, into a
/// bitmap that allows font smoothing and turns it on, as the screen's
/// contexts do (and NSH's text rasters).
fn ink(view: &NSView) -> u64 {
    let bounds = view.bounds();
    let (w, h) = (
        bounds.size.width.ceil() as usize,
        bounds.size.height.ceil() as usize,
    );
    // SAFETY: a constant of CoreGraphics; CoreGraphics allocates the pixels
    // (null data) and frees them with the context.
    let context = unsafe {
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).unwrap();
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            w,
            h,
            8,
            w * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }
    .unwrap();
    CGContext::set_allows_font_smoothing(Some(&context), true);
    CGContext::set_should_smooth_fonts(Some(&context), true);
    let graphics = NSGraphicsContext::graphicsContextWithCGContext_flipped(&context, false);
    view.displayRectIgnoringOpacity_inContext(bounds, &graphics);
    let stride = CGBitmapContextGetBytesPerRow(Some(&context));
    // SAFETY: the context's `stride * h` bytes, which it keeps.
    let pixels = unsafe {
        std::slice::from_raw_parts(
            CGBitmapContextGetData(Some(&context)).cast::<u8>(),
            stride * h,
        )
    };
    (0..h)
        .flat_map(|y| (0..w).map(move |x| u64::from(pixels[y * stride + x * 4 + 3])))
        .sum()
}

fn inks(root: &NSView) -> Vec<u64> {
    INPUTS
        .iter()
        .map(|id| ink(&input_view(root, id).unwrap()))
        .collect()
}

/// Waits for the inputs to draw in `antialiased` smoothing.
fn smoothing(antialiased: bool) {
    ANTIALIASED.store(antialiased, Ordering::SeqCst);
    for _ in 0..6 {
        settle();
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    // SAFETY: window creation and ownership on the main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(320.0, 320.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained here through close.
    unsafe { window.setReleasedWhenClosed(false) };
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (320, 320),
            ..Default::default()
        },
    );
    let root = surface.view();
    window.setContentView(Some(&root));
    ANTIALIASED.store(false, Ordering::SeqCst);
    surface.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    until("inputs did not mount", || {
        INPUTS.iter().all(|id| input_view(&root, id).is_some())
    });
    for _ in 0..6 {
        settle();
    }

    // The multiline input's text view stays on TextKit 2.
    let area = input_view(&root, "area").unwrap();
    let text_view = find(&area, &|v| v.downcast_ref::<NSTextView>().is_some()).unwrap();
    // SAFETY: NSTextView's TextKit 2 manager (nil under TextKit 1).
    let manager: Option<Retained<AnyObject>> = unsafe { msg_send![&*text_view, textLayoutManager] };
    assert!(
        manager.is_some(),
        "the multiline input fell back to TextKit 1"
    );

    let auto = inks(&root);
    smoothing(true);
    let antialiased = inks(&root);
    println!("input_smoothing: {INPUTS:?} auto {auto:?}, antialiased {antialiased:?}");
    for ((id, auto), antialiased) in INPUTS.iter().zip(&auto).zip(&antialiased) {
        assert!(*auto > 0, "{id} drew nothing");
        assert!(
            (*antialiased as f64) < *auto as f64 * 0.97,
            "{id} under antialiased ({antialiased}) is not lighter than under auto ({auto})"
        );
    }

    // The field being edited: its field editor draws the text.
    let line = input_view(&root, "line").unwrap();
    let field = find(&line, &|v| v.downcast_ref::<NSTextField>().is_some())
        .unwrap()
        .downcast::<NSTextField>()
        .unwrap();
    assert!(window.makeFirstResponder(Some(&field)));
    until("the field is not edited", || {
        field.currentEditor().is_some()
    });
    let editor = field
        .currentEditor()
        .unwrap()
        .downcast::<NSTextView>()
        .unwrap();
    // No selection highlight under the glyphs: the caret at the end.
    editor.setSelectedRange(NSRange::new(editor.string().length(), 0));
    settle();
    let edited_antialiased = ink(&editor);
    smoothing(false);
    let edited_auto = ink(&editor);
    println!("input_smoothing: edited auto {edited_auto}, antialiased {edited_antialiased}");
    assert!(edited_auto > 0, "the field editor drew nothing");
    assert!(
        (edited_antialiased as f64) < edited_auto as f64 * 0.97,
        "the edited field under antialiased ({edited_antialiased}) is not lighter than under auto ({edited_auto})"
    );

    // Back to `auto`: as at first.
    assert!(window.makeFirstResponder(None));
    for _ in 0..4 {
        settle();
    }
    assert_eq!(inks(&root), auto, "the inputs did not go back to auto");

    surface.stop();
    window.close();
}
