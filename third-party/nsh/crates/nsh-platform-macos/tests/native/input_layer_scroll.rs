//! Regression check for scroll views holding inputs (T-H0198): at rest the
//! inputs ride the container layer's transform while the offset moves, as
//! any other view does, and one scrolled into view mid-gesture is drawn;
//! on release the bounds catch up even while an unrelated animation runs.
//! Once an input is being edited the offset moves the bounds on every step
//! instead, so typing and an input method's composition during a scroll
//! keep the text, the caret and the candidate window where the field shows.
//! A keyboard sink (a caretless multiline input, as RichEditor and Editor
//! type through) keeps riding the transform while it composes nothing; an
//! input method's query commits the offset first, and its composition
//! scrolls live (nsh#5621).

use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

use nsh_base::input;
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags,
        NSEventType, NSTextField, NSTextInputClient, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRange, NSRect, NSSize, NSString},
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGEvent, CGEventField,
    CGImageAlphaInfo, CGImageByteOrderInfo, CGScrollEventUnit,
};

const SIZE: (f64, f64) = (400.0, 300.0);

#[component]
fn Page() -> impl IntoElement {
    let x = animated_value(0.0);
    x.keyframes(
        [Keyframe::new(0.0), Keyframe::new(40.0)],
        KeyframeTiming::new(800.0).infinite(),
    );
    let fields = scroll()
        .flex_1()
        .child(
            input()
                .test_id("top")
                .placeholder("Top field")
                .text_size(px(28.0))
                .h(px(60.0))
                .mx(px(20.0)),
        )
        // A keyboard sink, as RichEditor and Editor type through: a
        // multiline input that draws no caret (nsh#5621).
        .child(
            input()
                .test_id("sink")
                .multiline(true)
                .caret(false)
                .text_size(px(14.0))
                .h(px(40.0))
                .mx(px(20.0)),
        )
        .child(view().h(px(250.0)))
        .child(
            input()
                .test_id("area")
                .multiline(true)
                .default_value("███████\n███████\n███████\n███████")
                .text_size(px(14.0))
                .text_color(rgb(0xff0000))
                .h(px(60.0))
                .mx(px(20.0)),
        )
        .child(
            input()
                .test_id("below")
                .default_value("████████████")
                .text_size(px(40.0))
                .text_color(rgb(0xff0000))
                .h(px(60.0))
                .mx(px(20.0)),
        )
        .child(view().h(px(2000.0)));
    view().flex_1().child(fields).child(
        view()
            .test_id("motion")
            .absolute()
            .left(px(4.0))
            .top(px(110.0))
            .w(px(16.0))
            .h(px(16.0))
            .bind_translate_x(&x)
            .child(text("●")),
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

/// The text field under `input`.
fn field_in(input: &NSView) -> Retained<NSTextField> {
    find(input, &|v| v.downcast_ref::<NSTextField>().is_some())
        .map(|v| v.downcast::<NSTextField>().unwrap())
        .expect("the input's text field")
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

/// `rect` (window content, from its top left) on the screen.
fn on_screen(window: &NSWindow, rect: NSRect) -> NSRect {
    let h = window.contentView().unwrap().frame().size.height;
    window.convertRectToScreen(NSRect::new(
        NSPoint::new(rect.origin.x, h - rect.origin.y - rect.size.height),
        rect.size,
    ))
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

/// A left click at `(x, y)` of the window's content (from its top left).
fn click(window: &NSWindow, x: f64, y: f64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let at = NSPoint::new(x, window.contentView().unwrap().frame().size.height - y);
    let now = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    let event = |kind, t| {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, at, NSEventModifierFlags::empty(), t, window.windowNumber(), None, 0, 1, 1.0,
        )
        .unwrap()
    };
    // The release must be queued before the press: the field tracks the
    // press inside `sendEvent` until it sees it.
    app.postEvent_atStart(&event(NSEventType::LeftMouseUp, now + 0.05), false);
    window.sendEvent(&event(NSEventType::LeftMouseDown, now));
    pump(120);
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
    window.setTitle(&NSString::from_str("NSH input layer scroll regression"));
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
    let failures = RefCell::new(Vec::new());
    let fail = |what: String| {
        eprintln!("input layer scroll: {what}");
        failures.borrow_mut().push(what);
    };
    until("the inputs", || view_with_id(&root, "below").is_some());
    pump(300);

    let mut t = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    let mut send = |dy: i32, phase: i64| {
        t += 0.016;
        window.sendEvent(&wheel(dy, phase, t));
        pump(16);
    };

    // 1. No input is edited: the offset rides the layer, and the input
    //    below the fold, outside every visible rectangle AppKit had at the
    //    last commit, shows once scrolled into view mid-gesture.
    let before: usize = red_rows(&window).iter().sum();
    send(0, 1);
    for _ in 0..4 {
        send(40, 2);
    }
    pump(60);
    let shift = layer_shift(&root);
    let rows = red_rows(&window);
    let area = drawn(&window, &view_with_id(&root, "area").unwrap());
    let below = drawn(&window, &view_with_id(&root, "below").unwrap());
    let (area_lines, area_shown) = lines_in(&rows, area);
    let (below_lines, below_shown) = lines_in(&rows, below);
    println!(
        "input layer scroll: shift {shift}, red {before} -> {}; area at {:.0} {area_lines} lines in {area_shown} rows; field at {:.0} {below_lines} lines in {below_shown} rows",
        rows.iter().sum::<usize>(),
        area.origin.y,
        below.origin.y,
    );
    if before != 0 {
        fail(format!(
            "the inputs below the fold show at the start ({before})"
        ));
    }
    if shift < 1.0 {
        fail(format!(
            "scrolling with no input edited moved the bounds, not the layer (shift {shift})"
        ));
    }
    // Three lines of 14 point text in 60 points: a fully shown area
    // shows at least two whole lines and starts a third.
    if area_shown >= 58 && area_lines < 3 {
        fail(format!(
            "the text area scrolled into view under the layer transform shows {area_lines} lines"
        ));
    }
    if below_shown >= 38 && below_lines == 0 {
        fail("the field scrolled into view under the layer transform is not drawn".into());
    }
    if area_shown < 58 && below_shown < 38 {
        fail(format!("the scroll revealed neither input (shift {shift})"));
    }
    // The fingers rest before they lift: no glide carries the inputs away.
    pump(200);
    send(0, 4);
    until("the bounds commit", || layer_shift(&root) < 0.5);
    pump(100);
    let rows = red_rows(&window);
    let area = drawn(&window, &view_with_id(&root, "area").unwrap());
    let (lines, shown) = lines_in(&rows, area);
    if shown >= 58 && lines < 3 {
        fail(format!(
            "after the commit the text area shows {lines} lines"
        ));
    }

    // Reverse exactly the four steps above, without bouncing past the top.
    // Observe only the layers: asking the test agent for the field's bounds
    // would itself commit the offset.
    let motion = view_with_id(&root, "motion").unwrap().layer().unwrap();
    send(0, 1);
    for _ in 0..4 {
        send(-40, 2);
    }
    pump(60);
    let shift = layer_shift(&root);
    assert!(shift > 100.0, "no pending scroll back to the top: {shift}");
    let x = motion.transform().m41;
    let released = Instant::now();
    send(0, 4);
    until("the commit at the top", || layer_shift(&root) < 0.5);
    let elapsed = released.elapsed();
    assert_ne!(motion.transform().m41, x, "the animation did not advance");
    assert!(
        elapsed < Duration::from_millis(400),
        "the field's bounds waited {elapsed:?} for an unrelated animation"
    );
    pump(200);

    // 2. Focus the top input and scroll while typing and composing: the
    //    bounds move live, so AppKit's geometry (the caret, the input
    //    method's candidate window) is where the field shows.
    let top = view_with_id(&root, "top").expect("the top input");
    let field = field_in(&top);
    let rest = drawn(&window, &top);
    click(
        &window,
        rest.origin.x + rest.size.width / 2.0,
        rest.origin.y + rest.size.height / 2.0,
    );
    until("the field's focus", || field.currentEditor().is_some());
    send(0, 1);
    let mut composed = false;
    for step in 0..4 {
        send(5, 2);
        let responder = window.firstResponder().expect("a focused editor");
        if step == 1 {
            let text = NSString::from_str("ab");
            // SAFETY: NSTextInputClient's insertion on the field editor,
            // on the main thread, as the keyboard sends it.
            let _: () = unsafe {
                msg_send![
                    &*responder,
                    insertText: &*text,
                    replacementRange: NSRange::new(isize::MAX as usize, 0)
                ]
            };
        }
        if step == 2 {
            let marked = NSString::from_str("pin");
            // SAFETY: NSTextInputClient's method, on the field editor, on
            // the main thread, as an input method calls it.
            let _: () = unsafe {
                msg_send![
                    &*responder,
                    setMarkedText: &*marked,
                    selectedRange: NSRange::new(marked.length(), 0),
                    replacementRange: NSRange::new(isize::MAX as usize, 0)
                ]
            };
            composed = true;
        }
        pump(30);
        let shift = layer_shift(&root);
        if shift > 0.5 {
            fail(format!(
                "step {step}: an edited input's scroll moved the layer (shift {shift})"
            ));
        }
        if composed {
            let client = responder
                .downcast_ref::<objc2_app_kit::NSTextView>()
                .expect("the field editor");
            // SAFETY: NSTextInputClient's query on the main thread.
            let caret = unsafe {
                client.firstRectForCharacterRange_actualRange(
                    NSRange::new(2, 3),
                    std::ptr::null_mut(),
                )
            };
            let shows = on_screen(&window, drawn(&window, &field));
            let mid_y = caret.origin.y + caret.size.height / 2.0;
            println!("input layer scroll: step {step} marked {caret:?} field {shows:?}");
            if mid_y < shows.origin.y - 1.0 || mid_y > shows.origin.y + shows.size.height + 1.0 {
                fail(format!(
                    "step {step}: the composition's rect {caret:?} is not on the field {shows:?}"
                ));
            }
            if caret.origin.x < shows.origin.x - 1.0
                || caret.origin.x > shows.origin.x + shows.size.width + 1.0
            {
                fail(format!(
                    "step {step}: the composition's rect {caret:?} is beside the field {shows:?}"
                ));
            }
        }
    }
    let responder = window.firstResponder().expect("a focused editor");
    let committed = NSString::from_str("拼");
    // SAFETY: NSTextInputClient's insertion, as the input method commits.
    let _: () = unsafe {
        msg_send![
            &*responder,
            insertText: &*committed,
            replacementRange: NSRange::new(isize::MAX as usize, 0)
        ]
    };
    send(0, 4);
    pump(300);
    let value = field.stringValue().to_string();
    if value != "ab拼" {
        fail(format!("typing during the scroll gave {value:?}"));
    }
    let editor = field.currentEditor().expect("the edit goes on");
    let selected = editor.selectedRange();
    if selected != NSRange::new(3, 0) {
        fail(format!(
            "the caret ended at {selected:?}, not after the text"
        ));
    }

    // 3. The keyboard sink: focused, it scrolls by the layer; an input
    //    method's rect query commits the offset first, so the rect is
    //    where the sink shows; composing, the bounds move live; committed,
    //    the layer again.
    send(0, 1);
    for _ in 0..4 {
        send(-40, 2);
    }
    send(0, 4);
    until("the commit back at the top", || layer_shift(&root) < 0.5);
    pump(200);
    let sink = view_with_id(&root, "sink").expect("the sink");
    let rest = drawn(&window, &sink);
    click(
        &window,
        rest.origin.x + rest.size.width / 2.0,
        rest.origin.y + rest.size.height / 2.0,
    );
    let sink_text = || {
        window
            .firstResponder()
            .and_then(|r| r.downcast::<objc2_app_kit::NSTextView>().ok())
            .filter(|t| t.isDescendantOf(&sink))
    };
    until("the sink's focus", || sink_text().is_some());
    let text = sink_text().unwrap();
    // A rect query must find the sink where it is drawn.
    let rect_on_sink = |what: &str, fail: &dyn Fn(String)| {
        // SAFETY: NSTextInputClient's query on the main thread.
        let rect = unsafe {
            text.firstRectForCharacterRange_actualRange(text.selectedRange(), std::ptr::null_mut())
        };
        let shows = on_screen(&window, drawn(&window, &sink));
        let mid_y = rect.origin.y + rect.size.height / 2.0;
        println!("input layer scroll: sink {what} rect {rect:?} shows {shows:?}");
        if mid_y < shows.origin.y - 1.0 || mid_y > shows.origin.y + shows.size.height + 1.0 {
            fail(format!(
                "sink {what}: the input method's rect {rect:?} is not on the sink {shows:?}"
            ));
        }
    };
    // Further than the sink is tall: a rect left where AppKit had the sink
    // before the scroll is off it.
    send(0, 1);
    for _ in 0..3 {
        send(15, 2);
    }
    pump(30);
    let shift = layer_shift(&root);
    if shift < 1.0 {
        fail(format!(
            "a focused keyboard sink's scroll moved the bounds, not the layer (shift {shift})"
        ));
    }
    rect_on_sink("focused", &fail);
    let shift = layer_shift(&root);
    if shift > 0.5 {
        fail(format!(
            "the input method's query left the offset in the layer (shift {shift})"
        ));
    }
    send(2, 2);
    pump(30);
    let marked = NSString::from_str("pin");
    // SAFETY: NSTextInputClient's method, on the main thread, as an input
    // method calls it.
    let _: () = unsafe {
        msg_send![
            &*text,
            setMarkedText: &*marked,
            selectedRange: NSRange::new(marked.length(), 0),
            replacementRange: NSRange::new(isize::MAX as usize, 0)
        ]
    };
    for step in 0..3 {
        send(2, 2);
        pump(30);
        let shift = layer_shift(&root);
        if shift > 0.5 {
            fail(format!(
                "step {step}: a composing sink's scroll moved the layer (shift {shift})"
            ));
        }
        rect_on_sink("composing", &fail);
    }
    let committed = NSString::from_str("拼");
    // SAFETY: NSTextInputClient's insertion, as the input method commits.
    let _: () = unsafe {
        msg_send![
            &*text,
            insertText: &*committed,
            replacementRange: NSRange::new(isize::MAX as usize, 0)
        ]
    };
    for _ in 0..3 {
        send(3, 2);
    }
    pump(30);
    let shift = layer_shift(&root);
    if shift < 1.0 {
        fail(format!(
            "after the composition the sink's scroll still moves the bounds (shift {shift})"
        ));
    }
    send(0, 4);
    pump(300);
    if text.string().to_string() != "拼" {
        fail(format!("the sink holds {:?}", text.string().to_string()));
    }

    surface.stop();
    window.close();
    let failures = failures.into_inner();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!("input layer scroll: ok");
}
