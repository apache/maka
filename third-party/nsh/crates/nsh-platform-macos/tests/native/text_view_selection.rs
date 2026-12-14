//! Real AppKit drag-selection and copy checks for a `selectable` `TextView`:
//! - dragging past the bottom/end of a multi-block list item (paragraph +
//!   blockquote) selects only the blockquote and never highlights or copies
//!   the top-left `•` marker;
//! - dragging across list items puts a whole item's bullet before it, as
//!   Linux does (#3284), and keeps `selectedText` in Markdown structured;
//! - dragging past the bottom of a code block with floating text actions
//!   never selects the floating action label.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use nsh_base::{
    TextSelectionFormat, TextSelectionOptions, TextView, TextViewApi, TextViewCodeAction,
    TextViewSelectionEvent, text_view,
};
use nsh_core::prelude::*;
use nsh_platform_macos as platform;
use platform::{
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventMask,
        NSEventModifierFlags, NSEventType, NSPasteboard, NSPasteboardTypeString, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSPoint, NSProcessInfo, NSRect, NSSize, NSString,
    },
};

const DOC: &str = "\
- **不想辩论、礼貌结束话题版：**

  > “每个人对安全感的定义不一样，你觉得岗位不动才稳，我觉得自己一直在涨本事才稳。”
- 第二条

```rs
let answer = 42;
```
";

const QUOTE_NEEDLE: &str = "安全感";

static SELECTED: Mutex<String> = Mutex::new(String::new());
static MARKDOWN: Mutex<String> = Mutex::new(String::new());
static DRAG_LOG: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());

#[component]
fn Page() -> impl IntoElement {
    let doc_ref = component_ref::<TextView>();
    view().flex_1().p(px(20.0)).child(
        text_view()
            .component_ref(&doc_ref)
            .test_id("doc")
            .selectable(true)
            .markdown(DOC)
            .code_block_actions(vec![
                TextViewCodeAction::new("copy").with_label("Copy"),
                TextViewCodeAction::new("run").with_label("RunAction"),
            ])
            .on_selection_change(move |e: &TextViewSelectionEvent| {
                *SELECTED.lock().unwrap() = e.text.to_string();
                DRAG_LOG
                    .lock()
                    .unwrap()
                    .push((e.text.to_string(), e.dragging));
                let md = doc_ref
                    .api::<TextViewApi>()
                    .map(|r| {
                        r.selected_text(Some(TextSelectionOptions::format(
                            TextSelectionFormat::Markdown,
                        )))
                    })
                    .unwrap_or_default();
                *MARKDOWN.lock().unwrap() = md;
            }),
    )
}

fn ax_value_string(view: &NSView) -> Option<String> {
    let value = view.accessibilityValue()?;
    value.downcast::<NSString>().ok().map(|s| s.to_string())
}

fn find_all(view: &NSView, matches: &dyn Fn(&NSView) -> bool, out: &mut Vec<Retained<NSView>>) {
    if matches(view) {
        out.push(view.retain());
    }
    for child in view
        .accessibilityChildren()
        .iter()
        .flat_map(|children| children.iter())
        .filter_map(|child| child.downcast::<NSView>().ok())
    {
        find_all(&child, matches, out);
    }
}

fn window_frame(window: &NSWindow, view: &NSView) -> NSRect {
    window.convertRectFromScreen(view.accessibilityFrame())
}

fn find_text_view(root: &NSView, needle: &str) -> Option<Retained<NSView>> {
    let mut found = Vec::new();
    find_all(
        root,
        &|v| ax_value_string(v).is_some_and(|s| s.contains(needle)),
        &mut found,
    );
    found.into_iter().next()
}

fn mouse_event(
    kind: NSEventType,
    point: NSPoint,
    window_number: isize,
    timestamp: f64,
    clicks: isize,
) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        point,
        NSEventModifierFlags::empty(),
        timestamp,
        window_number,
        None,
        0,
        clicks,
        if kind == NSEventType::MouseMoved { 0.0 } else { 1.0 },
    )
    .unwrap()
}

fn pump_events(app: &NSApplication, ms: u64) {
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

fn drag_window_points(window: &NSWindow, app: &NSApplication, start: NSPoint, end: NSPoint) {
    let number = window.windowNumber();
    let ts = NSProcessInfo::processInfo().systemUptime();
    window.sendEvent(&mouse_event(
        NSEventType::LeftMouseDown,
        start,
        number,
        ts,
        1,
    ));
    let steps = 8;
    for step in 1..=steps {
        let t = f64::from(step) / f64::from(steps);
        let p = NSPoint::new(
            start.x + (end.x - start.x) * t,
            start.y + (end.y - start.y) * t,
        );
        window.sendEvent(&mouse_event(
            NSEventType::LeftMouseDragged,
            p,
            number,
            ts + 0.005 * f64::from(step),
            1,
        ));
    }
    window.sendEvent(&mouse_event(
        NSEventType::LeftMouseUp,
        end,
        number,
        ts + 0.05,
        1,
    ));
    pump_events(app, 80);
}

fn send_cmd_c(window: &NSWindow, app: &NSApplication) {
    let ts = NSProcessInfo::processInfo().systemUptime();
    let c = NSString::from_str("c");
    let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown,
        NSPoint::ZERO,
        NSEventModifierFlags::Command,
        ts,
        window.windowNumber(),
        None,
        &c,
        &c,
        false,
        8, // kVK_ANSI_C
    )
    .unwrap();
    window.sendEvent(&event);
    pump_events(app, 60);
}

pub(super) fn run() {
    *SELECTED.lock().unwrap() = String::new();
    *MARKDOWN.lock().unwrap() = String::new();
    DRAG_LOG.lock().unwrap().clear();

    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    // SAFETY: window creation on the main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(260.0, 220.0), NSSize::new(460.0, 420.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained until closed below.
    unsafe { window.setReleasedWhenClosed(false) };
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (460, 420),
            ..Default::default()
        },
    );
    let root = surface.view();
    window.setContentView(Some(&root));
    surface.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.makeKeyAndOrderFront(None);
    app.activate();

    let deadline = Instant::now() + Duration::from_secs(10);
    while find_text_view(&root, "let answer = 42;").is_none() {
        assert!(Instant::now() < deadline, "TextView did not mount");
        pump_events(&app, 10);
    }

    let quote_view = find_text_view(&root, QUOTE_NEEDLE).expect("blockquote text view");
    let second_view = find_text_view(&root, "第二条").expect("second list item view");
    let code_view = find_text_view(&root, "let answer = 42;").expect("code block view");

    // 1. Exact repro: drag from inside the blockquote slightly past its right
    //    and bottom edge. The top-left `•` must never be selected or copied.
    let q = window_frame(&window, &quote_view);
    let start = NSPoint::new(
        q.origin.x + q.size.width * 0.25,
        q.origin.y + q.size.height * 0.5,
    );
    let end = NSPoint::new(q.origin.x + q.size.width + 20.0, q.origin.y - 2.0);
    drag_window_points(&window, &app, start, end);

    let sel = SELECTED.lock().unwrap().clone();
    let md = MARKDOWN.lock().unwrap().clone();
    assert!(!sel.is_empty(), "expected non-empty blockquote selection");
    assert!(
        !sel.contains('•'),
        "overshoot drag leaked list marker into selection: {sel:?}"
    );
    assert!(
        md.starts_with("- > ") || md.starts_with("> "),
        "selectedText(markdown) lost quote structure: {md:?}"
    );

    // Verify no bullet marker NSView reports an AX selected text range.
    let mut bullets = Vec::new();
    find_all(
        &root,
        &|v| ax_value_string(v).as_deref() == Some("•"),
        &mut bullets,
    );
    assert!(!bullets.is_empty(), "expected list bullet views");
    for bullet in &bullets {
        assert!(
            bullet
                .accessibilitySelectedText()
                .is_none_or(|s| s.is_empty()),
            "bullet marker view must not carry a selection"
        );
    }

    // Verify Cmd+C writes clean text without `•` to the system pasteboard.
    // The pasteboard is the developer's own: its text is put back right
    // after the copy is read.
    let pasteboard = NSPasteboard::generalPasteboard();
    // SAFETY: immutable AppKit pasteboard type constant.
    let string_type = unsafe { NSPasteboardTypeString };
    let saved = pasteboard.stringForType(string_type);
    pasteboard.clearContents();
    send_cmd_c(&window, &app);
    let copied = pasteboard
        .stringForType(string_type)
        .map(|s| s.to_string())
        .unwrap_or_default();
    pasteboard.clearContents();
    if let Some(saved) = saved {
        pasteboard.setString_forType(&saved, string_type);
    }
    assert_eq!(copied, sel, "Cmd+C must match clean selection without •");

    // 2. Drag from the blockquote down into the second list item: the item,
    //    taken from its start, copies with its `•` (#3284), never as a tab,
    //    and `selectedText` keeps the Markdown list structure.
    let s = window_frame(&window, &second_view);
    let end_second = NSPoint::new(
        s.origin.x + s.size.width * 0.8,
        s.origin.y + s.size.height * 0.5,
    );
    drag_window_points(&window, &app, start, end_second);
    let across = SELECTED.lock().unwrap().clone();
    let across_md = MARKDOWN.lock().unwrap().clone();
    assert!(
        across.contains("\n• 第二") && !across.contains('\t'),
        "drag across list items lost the marker or leaked a tab: {across:?}"
    );
    assert!(
        across
            .lines()
            .filter(|l| l.contains('•'))
            .all(|l| l.starts_with("• ")),
        "marker leaked mid-line: {across:?}"
    );
    // Cmd+C writes the same text, marker included.
    let saved = pasteboard.stringForType(string_type);
    pasteboard.clearContents();
    send_cmd_c(&window, &app);
    let copied = pasteboard
        .stringForType(string_type)
        .map(|s| s.to_string())
        .unwrap_or_default();
    pasteboard.clearContents();
    if let Some(saved) = saved {
        pasteboard.setString_forType(&saved, string_type);
    }
    assert_eq!(copied, across, "Cmd+C must match the selection");
    assert!(
        across_md.contains("\n- 第二"),
        "selectedText(markdown) across items should keep list syntax: {across_md:?}"
    );

    // 3. Drag inside the code block past its bottom/right edge: floating
    //    `RunAction` button in `codeBlockHeader` must never be selected.
    let c = window_frame(&window, &code_view);
    let c_start = NSPoint::new(
        c.origin.x + c.size.width * 0.1,
        c.origin.y + c.size.height * 0.5,
    );
    let c_end = NSPoint::new(c.origin.x + c.size.width + 20.0, c.origin.y - 12.0);
    DRAG_LOG.lock().unwrap().clear();
    drag_window_points(&window, &app, c_start, c_end);
    let code_sel = SELECTED.lock().unwrap().clone();
    assert!(
        code_sel.contains("answer") && !code_sel.contains("RunAction"),
        "code block overshoot drag leaked floating action label: {code_sel:?}"
    );
    let drag_events = DRAG_LOG.lock().unwrap().clone();
    assert!(
        drag_events.iter().any(|(t, d)| !t.is_empty() && *d),
        "expected dragging=true during macOS AppKit drag, got {drag_events:?}"
    );
    assert_eq!(
        drag_events.last(),
        Some(&(code_sel.clone(), false)),
        "expected dragging=false after macOS LeftMouseUp, got {drag_events:?}"
    );

    surface.stop();
    window.close();
    println!("text_view_selection: all macOS AppKit list/quote/code selection checks passed");
}
