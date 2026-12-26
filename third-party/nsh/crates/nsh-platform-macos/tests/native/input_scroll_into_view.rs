//! Regression check for nsh#7123: a field of a scroll view outside the
//! viewport at the last bounds commit has its text drawn already, so it
//! shows its text on the first frame a scroll brings it into view (the
//! offset rides the container layer's transform until the scroll rests),
//! both ways. AppKit draws a field's text into a content layer of its own
//! only while the field has a visible part: such a field showed blank until
//! the bounds committed, ~140 ms after the scroll rested.

use std::time::{Duration, Instant};

use nsh_base::input;
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained, runtime::AnyObject,
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSTextField, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSSize, NSString},
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGEvent, CGEventField,
    CGImageAlphaInfo, CGImageByteOrderInfo, CGScrollEventUnit,
};

const SIZE: (f64, f64) = (400.0, 300.0);

const IDS: [&str; 3] = ["top", "url", "key"];

/// A bordered, rounded, clipping card holding fields, as the issue's.
fn card(ids: &[&'static str]) -> impl IntoElement {
    let mut card = view()
        .border_1()
        .rounded(px(10.0))
        .overflow_hidden()
        .p(px(14.0))
        .gap(px(12.0));
    for &id in ids {
        card = card.child(
            input()
                .test_id(id)
                .value("████████".to_string())
                .text_size(px(20.0))
                .text_color(rgb(0xff0000))
                .h(px(32.0)),
        );
    }
    card
}

/// The issue's page, with the gap between the cards short enough that the
/// fields below are made at once (out of view, within culling's reach).
#[component]
fn Page() -> impl IntoElement {
    scroll().flex_1().child(
        view()
            .p(px(22.0))
            .gap(px(24.0))
            .child(card(&["top"]))
            .child(view().h(px(300.0)))
            .child(card(&["url", "key"])),
    )
}

/// Runs the app's events for `ms`.
fn pump(ms: u64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let deadline = Instant::now() + Duration::from_millis(ms);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { objc2_foundation::NSDefaultRunLoopMode };
    while Instant::now() < deadline {
        if let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            objc2_app_kit::NSEventMask::Any,
            Some(&NSDate::dateWithTimeIntervalSinceNow(0.005)),
            mode,
            true,
        ) {
            app.sendEvent(&e);
        }
        app.updateWindows();
    }
}

/// Runs the app until `done` holds, for at most five seconds.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        pump(10);
    }
}

fn find(view: &NSView, matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    if matches(view) {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|c| find(&c, matches))
}

fn view_with_id(root: &NSView, id: &str) -> Option<Retained<NSView>> {
    find(root, &|v| {
        v.accessibilityIdentifier()
            .is_some_and(|value| value.to_string() == id)
    })
}

/// The largest sublayer translation (y) of the layers under `view`: how
/// far the scroll offset is ahead of the committed bounds.
fn layer_shift(view: &NSView) -> f64 {
    let own = view
        .layer()
        .map_or(0.0, |l| l.sublayerTransform().m42.abs());
    view.subviews()
        .iter()
        .map(|c| layer_shift(&c))
        .fold(own, f64::max)
}

/// Where `view` is drawn in the window's content, from its top left,
/// through the layer tree (AppKit's conversions do not see layer
/// transforms).
fn drawn(window: &NSWindow, view: &NSView) -> NSRect {
    let content = window.contentView().unwrap();
    let layer = view.layer().expect("a layer-backed view");
    let r = layer.convertRect_toLayer(view.bounds(), content.layer().as_deref());
    if content.isFlipped() {
        r
    } else {
        let h = content.frame().size.height;
        NSRect::new(
            NSPoint::new(r.origin.x, h - r.origin.y - r.size.height),
            r.size,
        )
    }
}

/// A trackpad scroll event of `dy` points in `phase` at the window's
/// middle, handed to the window directly.
fn wheel(dy: i32, phase: i64, at: f64) -> Retained<NSEvent> {
    let event =
        CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, -dy, 0, 0).unwrap();
    let main_height = objc2_app_kit::NSScreen::screens(MainThreadMarker::new().unwrap())
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height);
    // Handed to the window, the event's screen point is its window point.
    CGEvent::set_location(
        Some(&event),
        objc2_core_foundation::CGPoint::new(SIZE.0 / 2.0, main_height - SIZE.1 / 2.0),
    );
    CGEvent::set_integer_value_field(
        Some(&event),
        CGEventField::ScrollWheelEventScrollPhase,
        phase,
    );
    CGEvent::set_timestamp(Some(&event), (at * 1e9) as u64);
    NSEvent::eventWithCGEvent(&event).unwrap()
}

/// How many red pixels each row of the window's content shows (from the
/// top).
fn red_rows(window: &NSWindow) -> Vec<usize> {
    let layer = window.contentView().unwrap().layer().unwrap();
    let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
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
        data.chunks(w * 4)
            .map(|row| {
                row.chunks(4)
                    .filter(|p| p[0] > 200 && p[1] < 60 && p[2] < 60)
                    .count()
            })
            .collect()
    }
}

/// The runs of red rows (lines of text) within `rect`'s rows on screen,
/// and how many of its rows show.
fn lines_in(rows: &[usize], rect: NSRect) -> (usize, usize) {
    let top = rect.origin.y.max(0.0) as usize;
    let bottom = ((rect.origin.y + rect.size.height).min(SIZE.1)).max(0.0) as usize;
    let mut runs = 0;
    let mut inside = false;
    for &n in rows.get(top..bottom).unwrap_or(&[]) {
        if n > 0 && !inside {
            runs += 1;
        }
        inside = n > 0;
    }
    (runs, bottom.saturating_sub(top))
}

/// The text field under `input`.
fn field_in(input: &NSView) -> Retained<NSTextField> {
    find(input, &|v| v.downcast_ref::<NSTextField>().is_some())
        .map(|v| v.downcast::<NSTextField>().unwrap())
        .expect("the input's text field")
}

/// Whether AppKit has drawn `field`'s text: a sublayer of its backing layer
/// with contents (AppKit's content layer, which it makes and fills only
/// while the field has a visible part).
fn text_drawn(field: &NSTextField) -> bool {
    let Some(layer) = field.layer() else {
        return false;
    };
    // SAFETY: Core Animation's getters, on the main thread.
    let Some(subs) = (unsafe { layer.sublayers() }) else {
        return false;
    };
    subs.iter().any(|l| {
        // SAFETY: as above.
        let contents: *mut AnyObject = unsafe { msg_send![&*l, contents] };
        !contents.is_null()
    })
}

/// The fields of [`IDS`] whose text AppKit has not drawn, with where they
/// show and what AppKit sees of them.
fn undrawn(window: &NSWindow, root: &NSView) -> Vec<String> {
    IDS.iter()
        .filter_map(|id| {
            let input = view_with_id(root, id)?;
            let field = field_in(&input);
            (!text_drawn(&field)).then(|| {
                format!(
                    "{id} at y {:.0} (visible {:?})",
                    drawn(window, &input).origin.y,
                    field.visibleRect().size
                )
            })
        })
        .collect()
}

/// The fields of [`IDS`] wholly in the viewport that show no text.
fn blank_in_view(window: &NSWindow, root: &NSView) -> (usize, Vec<String>) {
    let rows = red_rows(window);
    let mut seen = 0;
    let mut blank = Vec::new();
    for id in IDS {
        let Some(input) = view_with_id(root, id) else {
            continue;
        };
        let at = drawn(window, &input);
        if at.origin.y < 0.0 || at.origin.y + at.size.height > SIZE.1 {
            continue;
        }
        seen += 1;
        if lines_in(&rows, at).0 == 0 {
            blank.push(format!("{id} at y {:.0}", at.origin.y));
        }
    }
    (seen, blank)
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(SIZE.0, SIZE.1)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str(
        "NSH input scrolled into view regression",
    ));
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (SIZE.0 as i32, SIZE.1 as i32),
            ..Default::default()
        },
    );
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    let root = surface.view();
    until("the inputs", || {
        IDS.iter().all(|id| view_with_id(&root, id).is_some())
    });
    pump(300);
    let mut failures = Vec::new();

    // 1. The fields below the fold, outside every visible rectangle AppKit
    //    has, have their text drawn already.
    let missing = undrawn(&window, &root);
    if !missing.is_empty() {
        failures.push(format!(
            "text not drawn at the start: {}",
            missing.join(", ")
        ));
    }

    // 2. Down and back up, mid-gesture (the offset in the layer transform):
    //    every field in view shows its text.
    let mut t = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    let mut send = |dy: i32, phase: i64| {
        t += 0.016;
        window.sendEvent(&wheel(dy, phase, t));
        pump(16);
    };
    let mut shift: f64 = 0.0;
    let mut seen = 0;
    for (dir, way) in [(1, "down"), (-1, "up")] {
        send(0, 1);
        for step in 0..16 {
            send(dir * 40, 2);
            shift = shift.max(layer_shift(&root));
            let (n, blank) = blank_in_view(&window, &root);
            seen += n;
            if !blank.is_empty() {
                failures.push(format!("{way}, step {step}: blank {}", blank.join(", ")));
            }
        }
        pump(200);
        send(0, 4);
        // The bounds commit waits for the display link to rest, which a
        // locked session's never runs: the frames above are what this
        // checks, the commit only when it comes.
        let deadline = Instant::now() + Duration::from_secs(3);
        while layer_shift(&root) >= 0.5 && Instant::now() < deadline {
            pump(10);
        }
        let missing = undrawn(&window, &root);
        if !missing.is_empty() {
            failures.push(format!(
                "text not drawn after {way}: {}",
                missing.join(", ")
            ));
        }
    }
    // 3. A field edited, scrolled away while edited (its bounds move live)
    //    and left while out of view still has its text drawn.
    let url = field_in(&view_with_id(&root, "url").unwrap());
    window.makeFirstResponder(Some(&url));
    until("the field's focus", || url.currentEditor().is_some());
    pump(200);
    let mut t = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    let mut send = |dy: i32, phase: i64| {
        t += 0.016;
        window.sendEvent(&wheel(dy, phase, t));
        pump(16);
    };
    send(0, 1);
    for _ in 0..16 {
        send(-40, 2);
    }
    send(0, 4);
    pump(300);
    let away = drawn(&window, &view_with_id(&root, "url").unwrap())
        .origin
        .y;
    window.makeFirstResponder(None);
    pump(300);
    if url.currentEditor().is_some() {
        failures.push("the field kept its editor after the focus left".into());
    } else if away < SIZE.1 && away > -32.0 {
        failures.push(format!(
            "the edited field did not scroll away (y {away:.0})"
        ));
    } else if !text_drawn(&url) {
        failures.push(format!(
            "the field left while out of view (y {away:.0}) has no text drawn"
        ));
    }
    println!(
        "input scroll into view: largest layer shift {shift:.0}, {seen} sightings, edited field left at y {away:.0}"
    );
    if shift < 1.0 {
        failures.push("the scroll never rode the layer transform".into());
    }
    if seen == 0 {
        failures.push("no field was in view while scrolling".into());
    }
    window.close();
    if !failures.is_empty() {
        for f in &failures {
            eprintln!("input scroll into view: {f}");
        }
        panic!("input scroll into view check failed: {}", failures[0]);
    }
    println!("input scroll into view check passed");
}
