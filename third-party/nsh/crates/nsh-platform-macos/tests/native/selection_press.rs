//! A press on a button leaves the text selected elsewhere in the window
//! selected, as AppKit's buttons do: the action quotes the passage, in a
//! selectable view and in a selectable text alone. A press on a view that
//! takes the keyboard, or on blank space, ends the selection. A dialog the
//! button opened takes Escape before the selection under it does.
//!
//! ```sh
//! NSH_SELECTION_PRESS_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
//! ```

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_core::{ModalAnimation, element::modal, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, rc::Retained},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSEventModifierFlags, NSEventType, NSPasteboard, NSPasteboardTypeString, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSSize, NSString},
};

/// The selected text, as the area's `on_text_selection_change` last told.
static SELECTED: Mutex<String> = Mutex::new(String::new());
/// What was selected as the button's `on_press` ran.
static QUOTED: Mutex<Option<String>> = Mutex::new(None);
static DIALOG: AtomicBool = AtomicBool::new(false);

/// The window's content size.
const SIZE: (f64, f64) = (400.0, 300.0);
/// The height of each row of the page.
const ROW: f64 = 40.0;

#[component]
fn Page() -> impl IntoElement {
    let open = signal(false);
    let row = || view().h(px(ROW as f32));
    view()
        .flex_1()
        .child(
            row()
                .selectable(true)
                .on_text_selection_change(|e: &TextSelectionEvent| {
                    *SELECTED.lock().unwrap() = e.text.clone();
                })
                .child(text("alpha beta gamma")),
        )
        .child(row().child(text("delta epsilon").selectable(true)))
        .child(
            row()
                .on_press(|| *QUOTED.lock().unwrap() = Some(SELECTED.lock().unwrap().clone()))
                .child(text("Reply")),
        )
        .child(row().child(nsh_base::editor().default_value("Editor").flex_1()))
        .child(
            row()
                .on_press(move || {
                    open.set(true);
                    DIALOG.store(true, Ordering::SeqCst);
                })
                .child(text("Ask")),
        )
        .child(when(
            move || open.get(),
            move || {
                modal()
                    .animation(ModalAnimation::None)
                    .on_close(move || {
                        open.set(false);
                        DIALOG.store(false, Ordering::SeqCst);
                    })
                    .child(text("Sure?"))
            },
        ))
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

fn settles(done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() && Instant::now() < deadline {
        pump(20);
    }
    done()
}

/// Sends a left mouse event at `(x, y)` from the content's top left
/// (AppKit's window coordinates are y up).
fn mouse(window: &NSWindow, kind: NSEventType, (x, y): (f64, f64)) {
    let event: Retained<NSEvent> = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        NSPoint::new(x, SIZE.1 - y),
        NSEventModifierFlags::empty(),
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        0,
        1,
        1.0,
    )
    .unwrap();
    window.sendEvent(&event);
    pump(20);
}

/// Clicks row `row`, in the editor past its gutter, whose line numbers are
/// a control.
fn click(window: &NSWindow, row: u32) {
    let at = (200.0, f64::from(row) * ROW + 10.0);
    mouse(window, NSEventType::LeftMouseDown, at);
    mouse(window, NSEventType::LeftMouseUp, at);
    pump(100);
}

/// Drags over the text of row `row`, from its start.
fn select(window: &NSWindow, row: u32) {
    let y = f64::from(row) * ROW + 10.0;
    mouse(window, NSEventType::LeftMouseDown, (1.0, y));
    for x in [10.0, 25.0, 40.0] {
        mouse(window, NSEventType::LeftMouseDragged, (x, y));
    }
    mouse(window, NSEventType::LeftMouseUp, (40.0, y));
    pump(100);
}

/// Presses the key `code` that types `characters`.
fn key(window: &NSWindow, code: u16, characters: &str, flags: NSEventModifierFlags) {
    let characters = NSString::from_str(characters);
    let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown,
        NSPoint::new(0.0, 0.0),
        flags,
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        &characters,
        &characters,
        false,
        code,
    )
    .unwrap();
    if !window.performKeyEquivalent(&event) {
        window.sendEvent(&event);
    }
    pump(100);
}

/// What Cmd+C copies; `None` when it copies nothing. The user's pasteboard
/// text is put back.
fn copied(window: &NSWindow) -> Option<String> {
    let board = NSPasteboard::generalPasteboard();
    // SAFETY: an immutable AppKit constant.
    let kind = unsafe { NSPasteboardTypeString };
    let before = board.stringForType(kind);
    board.clearContents();
    key(window, 8, "c", NSEventModifierFlags::Command);
    let text = board.stringForType(kind).map(|s| s.to_string());
    board.clearContents();
    if let Some(before) = before {
        board.setString_forType(&before, kind);
    }
    text
}

fn selected() -> String {
    SELECTED.lock().unwrap().clone()
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    let frame = NSRect::new(NSPoint::new(800.0, 200.0), NSSize::new(SIZE.0, SIZE.1));
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    window.setTitle(&NSString::from_str("NSH selection press"));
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
    pump(500);

    select(&window, 0);
    let passage = selected();
    assert!(
        !passage.is_empty() && "alpha beta gamma".starts_with(&passage),
        "the drag selected {passage:?}"
    );
    click(&window, 2);
    assert!(settles(|| QUOTED.lock().unwrap().is_some()), "no press");
    assert_eq!(
        QUOTED.lock().unwrap().as_deref(),
        Some(passage.as_str()),
        "the selection ended before the button acted"
    );
    assert_eq!(selected(), passage);
    assert_eq!(copied(&window), Some(passage.clone()));

    // Escape closes the dialog the button opened, then ends the selection.
    click(&window, 4);
    assert!(settles(|| DIALOG.load(Ordering::SeqCst)), "no dialog");
    pump(500);
    key(&window, 53, "\u{1b}", NSEventModifierFlags::empty());
    assert!(
        settles(|| !DIALOG.load(Ordering::SeqCst)),
        "Escape did not close the dialog"
    );
    assert_eq!(selected(), passage);
    pump(500);
    key(&window, 53, "\u{1b}", NSEventModifierFlags::empty());
    assert!(settles(|| selected().is_empty()), "Escape left {passage:?}");

    // The editor takes the keyboard; blank space ends it as before.
    for row in [3, 6] {
        select(&window, 0);
        assert_eq!(selected(), passage);
        click(&window, row);
        assert!(
            settles(|| selected().is_empty()),
            "a press on row {row} kept the selection"
        );
    }

    // A selectable text alone.
    select(&window, 1);
    let alone = copied(&window).expect("a selection in the text");
    assert!("delta epsilon".starts_with(&alone), "{alone:?}");
    click(&window, 2);
    assert_eq!(copied(&window), Some(alone));
    click(&window, 6);
    assert_eq!(copied(&window), None);
    window.close();
    println!("selection_press: buttons kept the selection, blank space ended it");
}
