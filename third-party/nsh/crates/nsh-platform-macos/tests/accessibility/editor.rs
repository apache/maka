//! What AppKit's accessibility clients read in an `Editor`: its keyboard sink
//! stands for the document, with the primary selection in UTF-16 offsets and
//! the selection's bounds relative to the sink.

use std::time::{Duration, Instant};

use nsh_base::editor::{Editor, EditorApi, EditorPosition, EditorSelection, editor};
use nsh_core::{element::Root, prelude::*};
use nsh_platform_macos::{
    AppOptions, AppView,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained, runtime::AnyObject,
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSTextView, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRange, NSRect, NSRunLoop, NSSize, NSString, NSValue},
};

const TEXT: &str = "aé中😀z";

#[component]
fn Screen() -> impl IntoElement {
    let ed = component_ref::<Editor>();
    let selected = signal(false);
    nsh_core::element::after_render(move || {
        if selected.get_untracked() {
            return;
        }
        let Some(api) = ed.api::<EditorApi>() else {
            return;
        };
        selected.set(true);
        api.set_selections(vec![EditorSelection::new(
            EditorPosition::new(0, 5),
            EditorPosition::new(0, 2),
        )]);
    });
    view().flex_1().p(px(20.0)).child(
        view().test_id("editor").w(px(360.0)).h(px(240.0)).child(
            editor()
                .component_ref(&ed)
                .default_value(TEXT)
                .accessibility_label("Code")
                .size_full(),
        ),
    )
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

fn view_with_id(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|identifier| identifier.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|child| view_with_id(&child, id))
}

fn text_view(view: &NSView) -> Option<Retained<NSTextView>> {
    if let Some(text) = view.downcast_ref::<NSTextView>()
        && text
            .accessibilityLabel()
            .is_some_and(|label| label.to_string() == "Code")
    {
        return Some(text.retain());
    }
    view.subviews().iter().find_map(|child| text_view(&child))
}

fn screen_frame(view: &NSView) -> NSRect {
    let window = view.window().expect("in a window");
    window.convertRectToScreen(view.convertRect_toView(view.bounds(), None))
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.5
}

struct Read {
    value: String,
    count: isize,
    selected: NSRange,
    selected_text: String,
    frame: NSRect,
    bounds: NSRect,
    other: NSRect,
    string: String,
}

fn read(view: &NSTextView) -> Read {
    // SAFETY: NSAccessibility's getters, on the main thread.
    unsafe {
        let value: Option<Retained<NSString>> = msg_send![view, accessibilityValue];
        let selected_text: Option<Retained<NSString>> = msg_send![view, accessibilitySelectedText];
        let string: Option<Retained<NSString>> =
            msg_send![view, accessibilityStringForRange: NSRange::new(1, 4)];
        Read {
            value: value.map(|s| s.to_string()).unwrap_or_default(),
            count: msg_send![view, accessibilityNumberOfCharacters],
            selected: msg_send![view, accessibilitySelectedTextRange],
            selected_text: selected_text.map(|s| s.to_string()).unwrap_or_default(),
            frame: msg_send![view, accessibilityFrame],
            bounds: msg_send![view, accessibilityFrameForRange: NSRange::new(2, 3)],
            other: msg_send![view, accessibilityFrameForRange: NSRange::new(0, 1)],
            string: string.map(|s| s.to_string()).unwrap_or_default(),
        }
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let _application = NSApplication::sharedApplication(mtm);
    // SAFETY: ordinary AppKit window, kept alive until the test ends.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100., 100.), NSSize::new(420., 320.)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: an AppKit setter on the main thread; `window` owns the window,
    // which closing must not release under it.
    unsafe { window.setReleasedWhenClosed(false) };
    let app = AppView::new(
        mtm,
        AppOptions {
            size: (420, 320),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    crate::test_window::show_background(&window);
    app.load(Root::of::<Screen>().into());
    let root = app.view();
    let deadline = Instant::now() + Duration::from_secs(5);
    let editor = loop {
        if let Some(editor) = view_with_id(&root, "editor")
            && text_view(&editor).is_some()
        {
            break editor;
        }
        assert!(Instant::now() < deadline, "the editor never mounted");
        pump(10);
    };
    let view = text_view(&editor).expect("the sink's text view");
    let selection_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        // SAFETY: NSAccessibility's getters, on the main thread.
        let (value, selected) = unsafe {
            let value: Option<Retained<NSString>> = msg_send![&*view, accessibilityValue];
            let selected: NSRange = msg_send![&*view, accessibilitySelectedTextRange];
            (value.map(|s| s.to_string()).unwrap_or_default(), selected)
        };
        if value == TEXT && (selected.location, selected.length) == (2, 3) {
            break;
        }
        assert!(
            Instant::now() < selection_deadline,
            "the sink never exposed the document selection: value={value:?}, selection={selected:?}"
        );
        pump(10);
    }
    let read = read(&view);
    eprintln!(
        "editor a11y: AXValue={:?} AXNumberOfCharacters={} AXSelectedTextRange={:?} \
         AXSelectedText={:?} AXFrame={:?} AXBoundsForRange(2,3)={:?} \
         AXBoundsForRange(0,1)={:?} AXStringForRange(1,4)={:?}",
        read.value,
        read.count,
        read.selected,
        read.selected_text,
        read.frame,
        read.bounds,
        read.other,
        read.string
    );
    assert_eq!(read.value, TEXT);
    assert_eq!(read.count, TEXT.encode_utf16().count() as isize);
    assert_eq!((read.selected.location, read.selected.length), (2, 3));
    assert_eq!(read.selected_text, "中😀");
    assert_eq!(read.string, "é中😀");

    let parent = screen_frame(&editor);
    assert!(
        close(read.frame.origin.x, parent.origin.x)
            && close(read.frame.origin.y, parent.origin.y)
            && close(read.frame.size.width, parent.size.width)
            && close(read.frame.size.height, parent.size.height),
        "frame {:?}, text box {parent:?}",
        read.frame
    );
    assert!(parent.size.width > 1.0, "the text box, not the point sink");
    assert!(read.bounds.size.width > 0.0, "{:?}", read.bounds);
    assert!(read.bounds.size.height > 0.0, "{:?}", read.bounds);
    assert_eq!(read.other, NSRect::ZERO);
    assert!(read.bounds.origin.x >= parent.origin.x - 1.0);
    assert!(
        read.bounds.origin.x + read.bounds.size.width <= parent.origin.x + parent.size.width + 1.0
    );
    assert!(read.bounds.origin.y >= parent.origin.y - 1.0);
    assert!(
        read.bounds.origin.y + read.bounds.size.height
            <= parent.origin.y + parent.size.height + 1.0
    );

    // SAFETY: NSAccessibility's attribute getters, on the main thread.
    let (value, range, bounds) = unsafe {
        let value: Option<Retained<AnyObject>> = msg_send![
            &*view,
            accessibilityAttributeValue: &*NSString::from_str("AXValue")
        ];
        let range: Option<Retained<NSValue>> = msg_send![
            &*view,
            accessibilityAttributeValue: &*NSString::from_str("AXSelectedTextRange")
        ];
        let parameter = NSValue::valueWithRange(NSRange::new(2, 3));
        let bounds: Option<Retained<NSValue>> = msg_send![
            &*view,
            accessibilityAttributeValue: &*NSString::from_str("AXBoundsForRange"),
            forParameter: &*parameter
        ];
        (value, range, bounds)
    };
    let value = value
        .and_then(|value| value.downcast::<NSString>().ok())
        .map(|value| value.to_string());
    // SAFETY: the values hold a range and a rect.
    let range = range.map(|range| unsafe { range.rangeValue() });
    let bounds = bounds.map(|bounds| unsafe { bounds.rectValue() });
    assert_eq!(value.as_deref(), Some(TEXT));
    assert_eq!(
        range.map(|range| (range.location, range.length)),
        Some((2, 3))
    );
    assert_eq!(bounds, Some(read.bounds));
    window.close();
}
