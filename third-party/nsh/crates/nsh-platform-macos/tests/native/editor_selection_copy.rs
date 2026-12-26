//! Text selected outside a focused `Editor` takes Copy and Select All
//! (nsh#6663): a drag over selectable text keeps the editor's keyboard
//! sink focused (Cmd+C copies around a composer), and the editor binds
//! Cmd+C and Cmd+A while focused. Cmd+C, Cmd+A and the menu's Copy and
//! Select All act on the selection the user sees, not on the editor's
//! caret line or text. With nothing selected outside, Cmd+C is the
//! editor's again. Read from a real `AppView` in a window, keys sent
//! through the application as the keyboard sends them.
//!
//! `NSH_EDITOR_SELECTION_COPY_CHECK_ONLY=1` runs this check alone.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained, sel},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSEventMask, NSEventModifierFlags, NSEventType, NSPasteboard, NSPasteboardTypeString,
        NSTextView, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSPoint, NSProcessInfo, NSRect, NSSize, NSString,
    },
};

/// The selectable text below the editor.
const BODY: &str = "Selectable text outside editor";

/// The selected text of the area below, as it last told.
static SELECTED: Mutex<String> = Mutex::new(String::new());

fn selected() -> String {
    SELECTED.lock().unwrap().clone()
}

#[component]
fn Page() -> impl IntoElement {
    view()
        .size_full()
        .p(px(16.0))
        .gap(px(12.0))
        .child(
            nsh_base::editor()
                .auto_focus(true)
                .default_value("Editor line 1\nEditor line 2")
                .w_full()
                .h(px(120.0)),
        )
        .child(
            view()
                .test_id("body")
                .selectable(true)
                .on_text_selection_change(|e: &TextSelectionEvent| {
                    *SELECTED.lock().unwrap() = e.text.clone();
                })
                .child(text(BODY).text_color(rgb(0x111111))),
        )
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

fn pump(app: &NSApplication, ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { NSDefaultRunLoopMode };
    // Only `press` sends keys: the desktop user's stay queued.
    let mask =
        NSEventMask::Any & !(NSEventMask::KeyDown | NSEventMask::KeyUp | NSEventMask::FlagsChanged);
    while Instant::now() < deadline {
        if let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            mask,
            Some(&NSDate::dateWithTimeIntervalSinceNow(0.002)),
            mode,
            true,
        ) {
            app.sendEvent(&e);
        }
        app.updateWindows();
    }
}

/// Runs the loop until `done`, failing with `what` after a few seconds.
fn until(app: &NSApplication, what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        pump(app, 10);
    }
}

fn mouse_event(kind: NSEventType, point: NSPoint, window: &NSWindow, ts: f64) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        point,
        NSEventModifierFlags::empty(),
        ts,
        window.windowNumber(),
        None,
        0,
        1,
        1.0,
    )
    .unwrap()
}

/// Queues `event` and runs the loop until it is handled, as the window
/// server's events are: AppKit's first responder move on a click reads the
/// application's current event, which only a dequeued event sets.
fn post(app: &NSApplication, event: &NSEvent) {
    app.postEvent_atStart(event, false);
    pump(app, 8);
}

/// Drags over `view` from its left edge to `fraction` of its width, as the
/// user selects its text.
fn drag_over(app: &NSApplication, window: &NSWindow, view: &NSView, fraction: f64) {
    let bounds = view.bounds();
    let y = bounds.size.height / 2.0;
    let start = view.convertPoint_toView(NSPoint::new(1.0, y), None);
    let end = view.convertPoint_toView(NSPoint::new(bounds.size.width * fraction, y), None);
    let ts = NSProcessInfo::processInfo().systemUptime();
    post(
        app,
        &mouse_event(NSEventType::LeftMouseDown, start, window, ts),
    );
    let steps = 8;
    for step in 1..=steps {
        let t = f64::from(step) / f64::from(steps);
        let p = NSPoint::new(start.x + (end.x - start.x) * t, start.y);
        post(
            app,
            &mouse_event(
                NSEventType::LeftMouseDragged,
                p,
                window,
                ts + 0.005 * f64::from(step),
            ),
        );
    }
    post(
        app,
        &mouse_event(NSEventType::LeftMouseUp, end, window, ts + 0.05),
    );
    pump(app, 100);
}

/// The key of virtual key `code` typing `chars`, held with `flags`,
/// through the application (its key monitors, then the menu's key
/// equivalents).
fn press(
    app: &NSApplication,
    window: &NSWindow,
    flags: NSEventModifierFlags,
    (code, chars): (u16, &str),
) {
    let text = NSString::from_str(chars);
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::ZERO,
            flags,
            NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            &text,
            &text,
            false,
            code,
        )
        .unwrap();
        app.sendEvent(&event);
    }
    pump(app, 150);
}

/// Runs the loop until `done` or a few seconds pass: whether it is done.
fn settles(app: &NSApplication, done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        pump(app, 10);
    }
    true
}

/// What `copy` put on the general pasteboard; the developer's own text is
/// put back after.
fn copied(copy: impl FnOnce()) -> Option<String> {
    let pasteboard = NSPasteboard::generalPasteboard();
    // SAFETY: an immutable AppKit pasteboard type constant.
    let kind = unsafe { NSPasteboardTypeString };
    let saved = pasteboard.stringForType(kind);
    pasteboard.clearContents();
    copy();
    let copied = pasteboard.stringForType(kind).map(|s| s.to_string());
    pasteboard.clearContents();
    if let Some(saved) = saved {
        pasteboard.setString_forType(&saved, kind);
    }
    copied
}

/// Whether a text view (the editor's keyboard sink) has the focus.
fn sink_focused(window: &NSWindow) -> bool {
    window
        .firstResponder()
        .is_some_and(|r| r.downcast::<NSTextView>().is_ok())
}

const C: (u16, &str) = (8, "c");
const A: (u16, &str) = (0, "a");
const RIGHT: (u16, &str) = (124, "\u{F703}");

pub(super) fn run() {
    SELECTED.lock().unwrap().clear();
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    app.finishLaunching();
    // SAFETY: window creation and ownership on the main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(240.0, 240.0), NSSize::new(480.0, 260.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained here through close.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH editor selection copy"));
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (480, 260),
            ..Default::default()
        },
    );
    let container = surface.view();
    window.setContentView(Some(&container));
    surface.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    until(&app, "the page did not mount", || {
        find(&container, "body").is_some()
    });
    until(&app, "the editor did not take the focus", || {
        sink_focused(&window)
    });
    pump(&app, 200);
    let body = find(&container, "body").unwrap();

    let cmd = NSEventModifierFlags::Command;
    let root = container
        .subviews()
        .iter()
        .find(|v| body.isDescendantOf(v))
        .expect("the root holding the page");

    // Nothing selected outside: Cmd+C is the editor's (its caret line).
    let editor_copy = copied(|| press(&app, &window, cmd, C));

    // A drag over part of the text selects it and keeps the editor focused.
    drag_over(&app, &window, &body, 0.25);
    let part = selected();
    let kept = sink_focused(&window);
    let key_copy = copied(|| press(&app, &window, cmd, C));
    // The menu's Copy, sent to the surface's root as the text's context
    // menu sends it.
    let menu_copy = copied(|| {
        // SAFETY: `copy:` takes a sender, which may be nil.
        unsafe { root.tryToPerform_with(sel!(copy:), None) };
        pump(&app, 50);
    });
    // Cmd+A selects all of the text, not the editor's.
    press(&app, &window, cmd, A);
    let key_all = settles(&app, || selected() == BODY);
    let still_kept = sink_focused(&window);

    // The menu bar's Select All goes to the first responder, the sink.
    drag_over(&app, &window, &body, 0.25);
    let again = selected();
    if let Some(responder) = window.firstResponder() {
        // SAFETY: `selectAll:` takes a sender, which may be nil.
        unsafe { responder.tryToPerform_with(sel!(selectAll:), None) };
    }
    let menu_all = settles(&app, || selected() == BODY);

    // Selecting in the editor with the keyboard afterwards makes its
    // selection the newer: the text outside is deselected and Cmd+C copies
    // the editor's.
    drag_over(&app, &window, &body, 0.25);
    press(
        &app,
        &window,
        NSEventModifierFlags::Shift | NSEventModifierFlags::Function,
        RIGHT,
    );
    let deselected = settles(&app, || selected().is_empty());
    let editor_again = copied(|| press(&app, &window, cmd, C));
    window.close();

    assert_eq!(
        editor_copy.as_deref(),
        Some("Editor line 1\n"),
        "with nothing selected outside, Cmd+C copies the editor's caret line"
    );
    assert!(
        !part.is_empty() && BODY.starts_with(&part) && part.len() < BODY.len(),
        "the drag did not select part of the text: {part:?}"
    );
    assert!(kept, "the drag took the focus from the editor");
    assert_eq!(
        key_copy.as_deref(),
        Some(part.as_str()),
        "Cmd+C copied the editor's text, not the selection outside it"
    );
    assert_eq!(
        menu_copy.as_deref(),
        Some(part.as_str()),
        "the menu's Copy copied the editor's text, not the selection outside it"
    );
    assert!(
        key_all,
        "Cmd+A did not select all of the text outside: {:?}",
        selected()
    );
    assert!(still_kept, "Select All took the focus from the editor");
    assert_eq!(again, part, "the second drag did not select the same part");
    assert!(
        menu_all,
        "the menu bar's Select All did not select all of the text outside"
    );
    assert!(
        deselected,
        "Shift+Right in the editor left the text outside selected"
    );
    assert_eq!(
        editor_again.as_deref(),
        Some("E"),
        "after Shift+Right in the editor, Cmd+C did not copy the editor's selection"
    );
    println!(
        "editor-selection-copy: Copy and Select All took the text selected outside the editor"
    );
}
