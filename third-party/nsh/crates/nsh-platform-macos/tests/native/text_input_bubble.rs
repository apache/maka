//! `onTextInput` is the focused view's alone: a typing key AppKit bubbles
//! from a focused child, which leaves it unhandled, is no text of the
//! listening view around it.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_core::{KeyEvent, prelude::*};
use nsh_platform_macos as platform;
use platform::{
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSBackingStoreType, NSEvent, NSEventModifierFlags, NSEventType, NSView,
        NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};

/// What the app reported, in order.
static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// The view the app's interval focuses next: 1 the outer, 2 the inner.
static FOCUS: AtomicU8 = AtomicU8::new(0);

fn record(event: String) {
    EVENTS.lock().unwrap().push(event);
}

/// A focusable view that takes text, around a focusable one that does not.
#[component]
fn Nested() -> impl IntoElement {
    let outer = element_ref();
    let inner = element_ref();
    set_interval(Duration::from_millis(5), move || {
        match FOCUS.swap(0, Ordering::SeqCst) {
            1 => outer.focus(),
            2 => inner.focus(),
            _ => {}
        }
    });
    view()
        .test_id("outer")
        .flex_1()
        .p(px(8.0))
        .focusable(true)
        .element_ref(&outer)
        .on_text_input(move |text: &str| record(format!("text {text}")))
        .child(
            view()
                .test_id("inner")
                .h(px(60.0))
                .w_full()
                .focusable(true)
                .element_ref(&inner)
                .on_key_down(move |event: &KeyEvent| record(format!("inner down {}", event.key))),
        )
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

/// Runs the main run loop until `done` holds, for at most 5 s.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(
            Instant::now() < deadline,
            "{what} never happened: {:?}",
            EVENTS.lock().unwrap()
        );
        pump(5);
    }
}

fn has_focus(window: &NSWindow, view: &NSView) -> bool {
    window.firstResponder().is_some_and(|responder| {
        responder
            .downcast_ref::<NSView>()
            .is_some_and(|focused| std::ptr::eq(focused, view))
    })
}

fn view_with_id(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|value| value.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|child| view_with_id(&child, id))
}

/// Types the letter `text`, of the key `code`.
fn type_key(window: &NSWindow, text: &str, code: u16) {
    let text = NSString::from_str(text);
    let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        &text,
        &text,
        false,
        code,
    )
    .expect("a key event");
    window.sendEvent(&event);
    pump(60);
}

fn recorded(event: &str) -> bool {
    EVENTS.lock().unwrap().iter().any(|e| e == event)
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(900.0, 400.0), NSSize::new(320.0, 200.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    let options = platform::AppOptions {
        size: (320, 200),
        ..Default::default()
    };
    let surface = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Nested>()));
    window.makeKeyAndOrderFront(None);
    let root = surface.view();
    until("the mount", || view_with_id(&root, "inner").is_some());
    let outer = view_with_id(&root, "outer").expect("the outer view");
    let inner = view_with_id(&root, "inner").expect("the inner view");

    // Focused, the listening view takes the text its keys type.
    FOCUS.store(1, Ordering::SeqCst);
    until("the outer view's focus", || has_focus(&window, &outer));
    type_key(&window, "a", 0);
    until("the outer view's text", || recorded("text a"));

    // With the focus on the view inside, the key is that view's: it hears
    // it, and the text reaches no one.
    FOCUS.store(2, Ordering::SeqCst);
    until("the inner view's focus", || has_focus(&window, &inner));
    type_key(&window, "b", 11);
    until("the inner view's key", || recorded("inner down b"));
    assert!(
        !recorded("text b"),
        "the unfocused view around took the key as text: {:?}",
        EVENTS.lock().unwrap()
    );

    window.close();
    println!("text_input_bubble: a focused child's keys are no text of the view around it");
}
