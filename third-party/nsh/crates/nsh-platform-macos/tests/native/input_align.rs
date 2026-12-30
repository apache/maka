//! #4165: a single-line input keeps its `text-center` / `text-right`
//! alignment when it is not focused. AppKit draws an idle field from its
//! attributed value, whose paragraph style (left when it has none) wins over
//! the field's own alignment; the focused field editor took the alignment,
//! so the text jumped on every focus change. Draws each input off screen,
//! idle, focused, blurred again and while its text color animates, and
//! compares where its text's ink lies across the line. Then clicks right after
//! the first character of aligned text: the click that focuses the input puts
//! the caret there and selects nothing.
//!
//! `NSH_INPUT_ALIGN_CHECK_ONLY=1` runs this check alone.
//! `NSH_INPUT_ALIGN_SHOTS=<prefix>` (outside the repository) also writes the
//! window's content as `<prefix>-<state>.png`.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use nsh_base::{input, number_input};
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{AnyThread, MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSBitmapImageRep, NSColor,
        NSDeviceRGBColorSpace, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType,
        NSTextField, NSTextView, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSPoint, NSProcessInfo, NSRange, NSRect, NSRunLoop, NSSize,
    },
};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Align {
    Left,
    Center,
    Right,
}

/// The inputs: id and alignment. Ids name what else each one has.
const INPUTS: [(&str, Align); 7] = [
    ("left", Align::Left),
    ("center", Align::Center),
    ("right", Align::Right),
    ("center-spaced", Align::Center),
    ("right-placeholder", Align::Right),
    ("center-animated", Align::Center),
    ("number-right", Align::Right),
];

/// The secure inputs exercised for focusing clicks (not focused beforehand,
/// so the first click covers the window's initial `NSSecureTextView`).
const SECURE_INPUTS: [&str; 2] = ["secure-left", "secure-right"];

/// Width of every input, in points.
const WIDTH: f32 = 240.0;
/// Horizontal padding of every input.
const PADDING: f32 = 8.0;
/// Pixels per point of the off-screen drawing.
const SCALE: f64 = 4.0;
/// How far the ink may sit from where its alignment puts it: a few points
/// for the glyphs' own side bearings.
const TOLERANCE: f64 = 4.0;

/// Flips the animated input's color, which runs its color transition.
static RECOLOR: AtomicBool = AtomicBool::new(false);

#[component]
fn Page() -> impl IntoElement {
    let recolor = signal(false);
    set_interval(Duration::from_millis(5), move || {
        let now = RECOLOR.load(Ordering::SeqCst);
        if recolor.get_untracked() != now {
            recolor.set(now);
        }
    });
    let field = |id: &'static str, align: Align| {
        let field = input()
            .test_id(id)
            .w(px(WIDTH))
            .h(px(28.0))
            .px(px(PADDING))
            .text_size(px(16.0))
            .text_color(rgb(0x000000));
        match align {
            Align::Left => field.text_left(),
            Align::Center => field.text_center(),
            Align::Right => field.text_right(),
        }
    };
    view()
        .size_full()
        .p(px(16.0))
        .gap(px(8.0))
        .child(field("left", Align::Left).default_value("123"))
        .child(field("center", Align::Center).default_value("123"))
        .child(field("right", Align::Right).default_value("456"))
        .child(
            field("center-spaced", Align::Center)
                .letter_spacing(px(3.0))
                .default_value("123"),
        )
        .child(field("right-placeholder", Align::Right).placeholder("Hint"))
        .child(
            field("center-animated", Align::Center)
                .default_value("123")
                .transition_colors()
                .duration(600.0)
                .text_color(move || {
                    if recolor.get() {
                        AdaptiveColor::from(rgb(0x2563eb))
                    } else {
                        AdaptiveColor::from(rgb(0x000000))
                    }
                }),
        )
        .child(
            view().test_id("number-right").child(
                number_input()
                    .value(Some(42.0))
                    .increment_button(text("+"))
                    .decrement_button(text("-"))
                    .input_style(|s| {
                        s.w(px(WIDTH))
                            .h(px(28.0))
                            .px(px(PADDING))
                            .text_size(px(16.0))
                            .text_color(rgb(0x000000))
                            .text_right()
                    }),
            ),
        )
        .child(
            field("secure-left", Align::Left)
                .masked(true)
                .default_value("iiiiiiiiiiiiiiii"),
        )
        .child(
            field("secure-right", Align::Right)
                .masked(true)
                .default_value("0123456789abcdef"),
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

/// The field of input `id` (or of the number input inside the view `id`).
fn field(root: &NSView, id: &str) -> Option<Retained<NSTextField>> {
    let input = find(root, &|v| {
        v.accessibilityIdentifier()
            .is_some_and(|s| s.to_string() == id)
    })?;
    find(&input, &|v| {
        v.downcast_ref::<NSTextField>().is_some() && !v.isHiddenOrHasHiddenAncestor()
    })?
    .downcast::<NSTextField>()
    .ok()
}

fn settle() {
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.05));
}

fn mouse_event(kind: NSEventType, point: NSPoint, window: isize) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        point,
        NSEventModifierFlags::empty(),
        NSProcessInfo::processInfo().systemUptime(),
        window,
        None,
        0,
        1,
        1.0,
    )
    .unwrap()
}

/// Clicks `host` at `x` through the application's queue (events of the
/// test's own window), and gives the selection of `field`'s editor after it.
fn click(window: &NSWindow, field: &NSTextField, host: &NSView, x: f64) -> NSRange {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let y = host.bounds().size.height / 2.0;
    let point = host.convertPoint_toView(NSPoint::new(x, y), None);
    let number = window.windowNumber();
    app.postEvent_atStart(
        &mouse_event(NSEventType::LeftMouseDown, point, number),
        true,
    );
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { NSDefaultRunLoopMode };
    let down = app
        .nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::LeftMouseDown,
            None,
            mode,
            true,
        )
        .unwrap();
    // The release waits in the queue for the editor's tracking loop.
    app.postEvent_atStart(&mouse_event(NSEventType::LeftMouseUp, point, number), false);
    app.sendEvent(&down);
    settle();
    field
        .currentEditor()
        .expect("the click focused the input")
        .downcast::<NSTextView>()
        .unwrap()
        .selectedRange()
}

/// Where the text's ink lies across `host`, in points from its left: the
/// first and last inked columns. The host (with the field editor in the
/// field while editing) is drawn off screen.
fn ink(host: &NSView) -> Ink {
    let bounds = host.bounds();
    let (w, h) = (
        (bounds.size.width * SCALE) as isize,
        (bounds.size.height * SCALE) as isize,
    );
    // SAFETY: AppKit allocates the planes for a null pointer; 8-bit RGBA.
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            w,
            h,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            32,
        )
    }
    .unwrap();
    rep.setSize(bounds.size);
    host.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    let row = rep.bytesPerRow() as usize;
    // SAFETY: the rep's own planes, `row` bytes for each of its `h` rows.
    let data = unsafe { std::slice::from_raw_parts(rep.bitmapData(), row * h as usize) };
    let inked = |x: usize| (0..h as usize).any(|y| data[y * row + x * 4 + 3] > 32);
    let left = (0..w as usize).find(|&x| inked(x)).expect("no text drawn");
    let right = (0..w as usize).rev().find(|&x| inked(x)).unwrap() + 1;
    Ink {
        left: left as f64 / SCALE,
        right: right as f64 / SCALE,
        width: bounds.size.width,
    }
}

#[derive(Debug, Clone, Copy)]
struct Ink {
    left: f64,
    right: f64,
    /// The host's width.
    width: f64,
}

impl Ink {
    /// How far the ink sits from where `align` puts it in a box of the
    /// host's width less the padding.
    fn off(&self, align: Align) -> f64 {
        let padding = f64::from(PADDING);
        match align {
            Align::Left => self.left - padding,
            Align::Center => (self.left + self.right) / 2.0 - self.width / 2.0,
            Align::Right => self.right - (self.width - padding),
        }
    }
}

/// With `NSH_INPUT_ALIGN_SHOTS` set to a path prefix outside the repository,
/// writes the window's content as `<prefix>-<name>.png`.
fn shot(root: &NSView, name: &str) {
    let Some(prefix) = std::env::var_os("NSH_INPUT_ALIGN_SHOTS") else {
        return;
    };
    use platform::{
        objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRepPropertyKey},
        objc2_foundation::NSDictionary,
    };
    let rep = root
        .bitmapImageRepForCachingDisplayInRect(root.bounds())
        .unwrap();
    root.cacheDisplayInRect_toBitmapImageRep(root.bounds(), &rep);
    let properties =
        NSDictionary::<NSBitmapImageRepPropertyKey, platform::objc2::runtime::AnyObject>::new();
    // SAFETY: an empty property dictionary is valid for PNG.
    let bytes =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties) }
            .unwrap();
    std::fs::write(
        format!("{}-{name}.png", std::path::Path::new(&prefix).display()),
        bytes.to_vec(),
    )
    .unwrap();
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    // SAFETY: window creation and ownership on the main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(200.0, 100.0), NSSize::new(360.0, 400.0)),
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
            size: (360, 400),
            ..Default::default()
        },
    );
    let root = surface.view();
    window.setContentView(Some(&root));
    RECOLOR.store(false, Ordering::SeqCst);
    surface.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    let deadline = Instant::now() + Duration::from_secs(10);
    while INPUTS.iter().any(|(id, _)| field(&root, id).is_none())
        || SECURE_INPUTS.iter().any(|id| field(&root, id).is_none())
    {
        assert!(Instant::now() < deadline, "inputs did not mount");
        settle();
    }
    settle();
    shot(&root, "idle");
    let mut failures = Vec::new();
    let mut check = |id: &str, state: &str, align: Align, ink: Ink| {
        let off = ink.off(align);
        println!(
            "input_align: {id}: {state} ink {:.2}..{:.2} of {:.2}, {align:?} off {off:+.2}",
            ink.left, ink.right, ink.width
        );
        if off.abs() > TOLERANCE {
            failures.push(format!("{id}: {state}: {off:+.2} points from {align:?}"));
        }
    };
    for (id, align) in INPUTS {
        let field = field(&root, id).unwrap();
        // SAFETY: an AppKit getter on the main thread.
        let host = unsafe { field.superview() }.unwrap();
        check(id, "idle", align, ink(&host));
        assert!(window.makeFirstResponder(Some(&field)));
        let editor = field
            .currentEditor()
            .unwrap()
            .downcast::<NSTextView>()
            .unwrap();
        // Neither the caret nor a selection: only the text's ink.
        editor.setSelectedRange(NSRange::new(editor.string().length(), 0));
        editor.setInsertionPointColor(Some(&NSColor::clearColor()));
        settle();
        check(id, "focused", align, ink(&host));
        if id == "center" {
            shot(&root, "focused");
        }
        assert!(window.makeFirstResponder(None));
        settle();
        check(id, "blurred", align, ink(&host));
    }
    for id in ["right", "center"] {
        let field = field(&root, id).unwrap();
        // SAFETY: an AppKit getter on the main thread.
        let host = unsafe { field.superview() }.unwrap();
        let ink = ink(&host);
        // A third into the three digits: between the first and the second.
        let x = ink.left + (ink.right - ink.left) / 3.0;
        let got = click(&window, &field, &host, x);
        println!("input_align: {id}: a focusing click selects {got:?}");
        assert_eq!(got, NSRange::new(1, 0), "{id}: a focusing click");
        assert!(window.makeFirstResponder(None));
        settle();
    }
    for id in SECURE_INPUTS {
        let field = field(&root, id).unwrap();
        // SAFETY: an AppKit getter on the main thread.
        let host = unsafe { field.superview() }.unwrap();
        let ink = ink(&host);
        let x = (ink.left + ink.right) / 2.0;
        let got = click(&window, &field, &host, x);
        println!("input_align: {id}: a focusing click selects {got:?}");
        // Midpoint of 16 uniform bullets lies right after the 8th.
        assert_eq!(got, NSRange::new(8, 0), "{id}: a focusing click");
        assert!(window.makeFirstResponder(None));
        settle();
    }
    // The color transition restyles the idle field on every frame.
    RECOLOR.store(true, Ordering::SeqCst);
    let field = field(&root, "center-animated").unwrap();
    // SAFETY: an AppKit getter on the main thread.
    let host = unsafe { field.superview() }.unwrap();
    for frame in 0..4 {
        settle();
        check(
            "center-animated",
            &format!("animating {frame}"),
            Align::Center,
            ink(&host),
        );
    }
    shot(&root, "blurred");
    surface.stop();
    window.close();
    assert!(
        failures.is_empty(),
        "input text off its alignment:\n{}",
        failures.join("\n")
    );
}
