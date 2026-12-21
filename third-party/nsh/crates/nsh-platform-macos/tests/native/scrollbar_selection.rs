//! Dragging an app `<Scrollbar>`'s thumb over selectable text scrolls and
//! selects nothing: the bar's responder takes the drag, and the text
//! selection the press started in the selectable view around the bar ends
//! there, as a browser's scroll bar over a page selects no text. Checked
//! with the bar inside a selectable view around a scroll view of a
//! selectable `TextView`, and with the bar beside a selectable `TextView`
//! in a scroll view. Read from a real `AppView` in a window.
//!
//! `NSH_SCROLLBAR_SELECTION_CHECK_ONLY=1` runs this check alone.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_base::{
    ScrollbarLook, ScrollbarMode, ScrollbarTheme, TextViewSelectionEvent, set_scrollbar_theme,
    text_view,
};
use nsh_core::prelude::*;
use nsh_platform_macos as platform;
use platform::{
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventMask,
        NSEventModifierFlags, NSEventType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSPoint, NSProcessInfo, NSRect, NSSize, NSString,
    },
};

/// The scroll offset the scroll view last reported (f32 bits).
static OFFSET_Y: AtomicU32 = AtomicU32::new(0);
/// Every non-empty selection reported, by the text view or the area.
static SELECTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn offset() -> f32 {
    f32::from_bits(OFFSET_Y.load(Ordering::SeqCst))
}

fn selected() -> Vec<String> {
    SELECTED.lock().unwrap().clone()
}

fn record(text: &str) {
    if !text.is_empty() {
        SELECTED.lock().unwrap().push(text.to_string());
    }
}

/// Every scroll view a bar: 12 wide over its right edge, labelled `Bar`.
fn theme() -> ScrollbarTheme {
    let mut look = ScrollbarLook::default();
    look.class = Some("absolute top-0 right-0 bottom-0 w-[12px]".into());
    look.thumb_class = Some("w-full bg-[#888]".into());
    look.accessibility_label = Some("Bar".into());
    let mut theme = ScrollbarTheme::default();
    theme.mode = ScrollbarMode::Always;
    theme.min_thumb_length = px(24.0);
    theme.vertical = Some(look);
    theme
}

/// Paragraphs long enough to wrap under the bar, many enough to scroll.
fn doc() -> String {
    (0..60)
        .map(|i| {
            format!(
                "Paragraph {i}: the quick brown fox jumps over the lazy dog, \
                 and the lazy dog keeps sleeping under the bar."
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn list() -> impl IntoElement {
    scroll()
        .test_id("list")
        .w(px(300.0))
        .h(px(200.0))
        .on_scroll(|e: &ScrollEvent| OFFSET_Y.store(e.offset.y.0.to_bits(), Ordering::SeqCst))
        .child(
            text_view()
                .selectable(true)
                .markdown(doc())
                .on_selection_change(|e: &TextViewSelectionEvent| record(&e.text)),
        )
}

/// The bar inside a selectable view: the press on it lands in the area.
#[component]
fn InArea() -> impl IntoElement {
    set_scrollbar_theme(Some(theme()));
    view()
        .selectable(true)
        .on_text_selection_change(|e: &TextSelectionEvent| record(&e.text))
        .child(list())
}

/// The bar beside the text view, in its scroll view.
#[component]
fn Beside() -> impl IntoElement {
    set_scrollbar_theme(Some(theme()));
    view().child(list())
}

fn find(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|s| s.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|child| find(&child, id))
}

fn find_label(view: &NSView, label: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityLabel()
        .is_some_and(|s| s.to_string() == label)
    {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|child| find_label(&child, label))
}

fn mouse_event(kind: NSEventType, point: NSPoint, window: isize, ts: f64) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        point,
        NSEventModifierFlags::empty(),
        ts,
        window,
        None,
        0,
        1,
        1.0,
    )
    .unwrap()
}

fn pump(app: &NSApplication, ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { NSDefaultRunLoopMode };
    while Instant::now() < deadline {
        if let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&NSDate::dateWithTimeIntervalSinceNow(0.002)),
            mode,
            true,
        ) {
            app.sendEvent(&e);
        }
        app.updateWindows();
    }
}

/// Drags from `from` to `to` (the list's coordinates) in steps, the run
/// loop turning `pause` ms between events.
fn drag(
    app: &NSApplication,
    window: &NSWindow,
    list: &NSView,
    from: (f64, f64),
    to: (f64, f64),
    pause: u64,
) {
    let number = window.windowNumber();
    let ts = NSProcessInfo::processInfo().systemUptime();
    let at = |x: f64, y: f64| list.convertPoint_toView(NSPoint::new(x, y), None);
    window.sendEvent(&mouse_event(
        NSEventType::LeftMouseDown,
        at(from.0, from.1),
        number,
        ts,
    ));
    pump(app, pause);
    let steps = 10;
    for step in 1..=steps {
        let t = f64::from(step) / f64::from(steps);
        window.sendEvent(&mouse_event(
            NSEventType::LeftMouseDragged,
            at(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t),
            number,
            ts + 0.01 * f64::from(step),
        ));
        pump(app, pause);
    }
    window.sendEvent(&mouse_event(
        NSEventType::LeftMouseUp,
        at(to.0, to.1),
        number,
        ts + 0.2,
    ));
    pump(app, 300);
}

fn check(root: fn() -> platform::Root, case: &str) {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    // SAFETY: window creation and ownership on the main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(800.0, 300.0), NSSize::new(320.0, 220.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained here through close.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH scrollbar selection"));
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (320, 220),
            ..Default::default()
        },
    );
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(root()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    let deadline = Instant::now() + Duration::from_secs(10);
    while find(&surface.view(), "list").is_none() || find_label(&surface.view(), "Bar").is_none() {
        assert!(Instant::now() < deadline, "{case}: the list did not mount");
        pump(&app, 10);
    }
    pump(&app, 300);
    let list = find(&surface.view(), "list").unwrap();
    assert!(list.isFlipped(), "NSH views count y from the top");

    // The control check: a drag on the text beside the bar selects.
    SELECTED.lock().unwrap().clear();
    drag(&app, &window, &list, (20.0, 30.0), (200.0, 60.0), 8);
    assert!(
        !selected().is_empty(),
        "{case}: a drag on the text selects it"
    );

    // A drag on the thumb (at the top, the bar 12 wide at the right), an
    // event a frame and a quick one: it scrolls and selects nothing. (The
    // bar's responder is granted on the core thread: a whole drag sent in
    // one run-loop turn, release included, ends before it is.)
    for pause in [16, 4] {
        SELECTED.lock().unwrap().clear();
        let before = offset();
        drag(&app, &window, &list, (294.0, 10.0), (294.0, 70.0), pause);
        assert!(
            offset() > before + 20.0,
            "{case}: the thumb drag scrolls (offset {before} -> {})",
            offset()
        );
        assert!(
            selected().is_empty(),
            "{case}: a thumb drag ({pause} ms between events) selected {:?}",
            selected()
        );
        // Back to the top for the next drag.
        drag(&app, &window, &list, (294.0, 3.0), (294.0, 3.0), 8);
    }

    window.close();
    pump(&app, 50);
    println!("scrollbar selection ({case}): ok");
}

pub(super) fn run() {
    check(platform::Root::of::<InArea>, "bar in a selectable view");
    check(platform::Root::of::<Beside>, "bar beside the text view");
}
