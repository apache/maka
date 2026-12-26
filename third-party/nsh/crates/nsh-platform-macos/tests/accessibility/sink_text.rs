//! An editor's keyboard sink (a point-wide input over the editor's text,
//! nsh#5292): with the editor's text model
//! (`AccessibilityValue::text_selection`), its text view answers
//! accessibility clients as the text box its parent is, with the editor's
//! text, selection and the selection's rect; without it, an input keeps
//! NSTextView's own answers.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use nsh_core::{
    AccessibilityRole, AccessibilityValue,
    element::{Root, input},
    geometry::{Bounds, Point, Size},
    prelude::*,
};
use nsh_platform_macos::{
    AppOptions, AppView,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained, runtime::AnyObject,
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSTextView, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{
        NSAttributedString, NSDate, NSNumber, NSPoint, NSRange, NSRect, NSRunLoop, NSSize,
        NSString, NSValue,
    },
};

const TEXT: &str = "Hello wörld";

/// A sink as the editors make one: a point wide, no caret, transparent
/// text, holding the text before the caret.
fn sink(id: &'static str) -> nsh_core::element::Input {
    input()
        .test_id(id)
        .absolute()
        .left(px(60.0))
        .top(px(30.0))
        .w(px(1.0))
        .h(px(16.0))
        .p_0()
        .text_color(AdaptiveColor::TRANSPARENT)
        .caret(false)
        .multiline(true)
        .default_value("Hel")
        .role(AccessibilityRole::Textbox)
}

#[component]
fn Screen() -> impl IntoElement {
    view()
        .flex_1()
        .p(px(20.0))
        .gap(px(10.0))
        .child(
            view()
                .test_id("editor-box")
                .w(px(300.0))
                .h(px(120.0))
                .child(sink("sink").accessibility_value(Some(AccessibilityValue {
                    text: Some(TEXT.into()),
                    // "lo w", from the third character.
                    text_selection: Some((3, 7)),
                    text_selection_rects: Arc::from([Bounds::new(
                        Point::new(px(-36.0), px(0.0)),
                        Size::new(px(40.0), px(16.0)),
                    )]),
                    ..Default::default()
                }))),
        )
        .child(
            view()
                .w(px(300.0))
                .h(px(60.0))
                .child(sink("plain").accessibility_value(Some(AccessibilityValue {
                    text: Some(TEXT.into()),
                    ..Default::default()
                }))),
        )
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

fn find_view(root: &NSView, matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    if matches(root) {
        return Some(root.retain());
    }
    root.subviews()
        .iter()
        .find_map(|child| find_view(&child, matches))
}

fn find_by_id(root: &NSView, id: &str) -> Option<Retained<NSView>> {
    find_view(root, &|view| {
        view.accessibilityIdentifier()
            .is_some_and(|ident| ident.to_string() == id)
    })
}

fn find_text_view(root: &NSView, id: &str) -> Retained<NSTextView> {
    let container = find_by_id(root, id).unwrap_or_else(|| panic!("missing input {id}"));
    find_view(&container, &|view| {
        view.downcast_ref::<NSTextView>().is_some()
    })
    .unwrap_or_else(|| panic!("missing NSTextView for {id}"))
    .downcast::<NSTextView>()
    .unwrap()
}

/// What an accessibility client reads of `view`.
struct Read {
    value: String,
    count: isize,
    selected: NSRange,
    selected_text: String,
    frame: NSRect,
    caret: NSRect,
    other: NSRect,
    string: String,
}

fn read(view: &NSTextView) -> Read {
    // SAFETY: NSAccessibility's getters, on the main thread.
    unsafe {
        let value: Option<Retained<NSString>> = msg_send![view, accessibilityValue];
        let selected_text: Option<Retained<NSString>> = msg_send![view, accessibilitySelectedText];
        let string: Option<Retained<NSString>> =
            msg_send![view, accessibilityStringForRange: NSRange::new(6, 5)];
        Read {
            value: value.map(|s| s.to_string()).unwrap_or_default(),
            count: msg_send![view, accessibilityNumberOfCharacters],
            selected: msg_send![view, accessibilitySelectedTextRange],
            selected_text: selected_text.map(|s| s.to_string()).unwrap_or_default(),
            frame: msg_send![view, accessibilityFrame],
            caret: msg_send![view, accessibilityFrameForRange: NSRange::new(3, 4)],
            other: msg_send![view, accessibilityFrameForRange: NSRange::new(0, 1)],
            string: string.map(|s| s.to_string()).unwrap_or_default(),
        }
    }
}

fn print(name: &str, r: &Read) {
    eprintln!(
        "sink_text {name}: AXValue={:?} AXNumberOfCharacters={} AXSelectedTextRange={:?} \
         AXSelectedText={:?} AXFrame={:?} AXBoundsForRange(3,4)={:?} AXBoundsForRange(0,1)={:?} \
         AXStringForRange(6,5)={:?}",
        r.value, r.count, r.selected, r.selected_text, r.frame, r.caret, r.other, r.string
    );
}

fn screen_frame(view: &NSView) -> NSRect {
    let window = view.window().expect("in a window");
    window.convertRectToScreen(view.convertRect_toView(view.bounds(), None))
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.5
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let _application = NSApplication::sharedApplication(mtm);
    // SAFETY: ordinary AppKit window, kept alive until the test ends.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100., 100.), NSSize::new(400., 300.)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let app = AppView::new(
        mtm,
        AppOptions {
            size: (400, 300),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    crate::test_window::show_background(&window);
    app.load(Root::of::<Screen>().into());
    let root = app.view();
    let deadline = Instant::now() + Duration::from_secs(5);
    while find_by_id(&root, "plain").is_none() {
        assert!(Instant::now() < deadline, "sinks mounted timed out");
        pump(10);
    }
    pump(60);

    // An input with no text model: NSTextView's own answers, the
    // keyboard's context a point wide (what every sink answered before).
    let plain = read(&find_text_view(&root, "plain"));
    print("plain", &plain);
    assert_eq!(plain.value, "Hel");
    assert!(plain.frame.size.width <= 1.5, "{:?}", plain.frame);

    // The sink with its editor's text model.
    let sink = read(&find_text_view(&root, "sink"));
    print("sink", &sink);
    assert_eq!(sink.value, TEXT);
    assert_eq!(sink.count, TEXT.encode_utf16().count() as isize);
    assert_eq!((sink.selected.location, sink.selected.length), (3, 4));
    assert_eq!(sink.selected_text, "lo w");
    assert_eq!(sink.string, "wörld");

    // Its frame is the text box's, its parent's.
    let parent = screen_frame(&find_by_id(&root, "editor-box").expect("editor box"));
    assert!(
        close(sink.frame.origin.x, parent.origin.x)
            && close(sink.frame.origin.y, parent.origin.y)
            && close(sink.frame.size.width, 300.0)
            && close(sink.frame.size.height, 120.0),
        "frame {:?}, text box {parent:?}",
        sink.frame
    );
    // The selection's rect, relative to the sink at (60, 30): 24 in and
    // 30 down the text box (AppKit's
    // screen coordinates go up).
    assert!(
        close(sink.caret.origin.x, parent.origin.x + 24.0)
            && close(sink.caret.origin.y, parent.origin.y + 120.0 - 30.0 - 16.0)
            && close(sink.caret.size.width, 40.0)
            && close(sink.caret.size.height, 16.0),
        "selection rect {:?}, text box {parent:?}",
        sink.caret
    );
    // What an out-of-process client reads (AXUIElementCopyAttributeValue
    // lands on the attribute methods): the same.
    let view = find_text_view(&root, "sink");
    // SAFETY: NSAccessibility's attribute getters, on the main thread.
    let (value, range, bounds) = unsafe {
        let value: Option<Retained<AnyObject>> =
            msg_send![&*view, accessibilityAttributeValue: &*NSString::from_str("AXValue")];
        let range: Option<Retained<NSValue>> = msg_send![
            &*view,
            accessibilityAttributeValue: &*NSString::from_str("AXSelectedTextRange")
        ];
        let param = NSValue::valueWithRange(NSRange::new(3, 4));
        let bounds: Option<Retained<NSValue>> = msg_send![
            &*view,
            accessibilityAttributeValue: &*NSString::from_str("AXBoundsForRange"),
            forParameter: &*param
        ];
        (value, range, bounds)
    };
    let value = value
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|s| s.to_string());
    // SAFETY: the values hold a range and a rect.
    let range = range.map(|r| unsafe { r.rangeValue() });
    let bounds = bounds.map(|b| unsafe { b.rectValue() });
    eprintln!(
        "sink_text legacy: AXValue={value:?} AXSelectedTextRange={range:?} AXBoundsForRange={bounds:?}"
    );
    assert_eq!(value.as_deref(), Some(TEXT));
    assert_eq!(range.map(|r| (r.location, r.length)), Some((3, 4)));
    assert_eq!(bounds, Some(sink.caret));
    // Ranged reads are in the editor's text too.
    // SAFETY: NSAccessibility's attribute getters, on the main thread.
    let (attributed, line_range) = unsafe {
        let param = NSValue::valueWithRange(NSRange::new(6, 5));
        let attributed: Option<Retained<NSAttributedString>> = msg_send![
            &*view,
            accessibilityAttributeValue: &*NSString::from_str("AXAttributedStringForRange"),
            forParameter: &*param
        ];
        let line = NSNumber::new_isize(0);
        let range: Option<Retained<NSValue>> = msg_send![
            &*view,
            accessibilityAttributeValue: &*NSString::from_str("AXRangeForLine"),
            forParameter: &*line
        ];
        (attributed, range.map(|r| r.rangeValue()))
    };
    assert_eq!(
        attributed.map(|a| a.string().to_string()).as_deref(),
        Some("wörld")
    );
    assert_eq!(line_range.map(|r| (r.location, r.length)), Some((0, 11)));
    // Text the editor gives no rect for: none.
    assert_eq!(sink.other.size.width, 0.0, "{:?}", sink.other);
    eprintln!("sink_text ok");
    window.close();
}
