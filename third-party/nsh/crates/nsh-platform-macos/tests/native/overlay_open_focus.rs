//! An overlay opening focuses nothing the app did not focus. Each anchored
//! overlay shows in a panel of its own (`popup.rs`), and AppKit focuses the
//! first key view of a window with no initial first responder as it is
//! ordered in. The overlay's first stop took the focus nobody gave it and
//! showed it (`focus-visible:`) at the next key, while the field in the main
//! window was still the one typed in; and a field the app focused as its
//! popover opened lost the focus to a stop before it. The panel names its
//! initial first responder: the view that keeps the focus, else its content
//! view, which takes none.
//!
//! The first page edits a field and opens an overlay with two stops: neither
//! hears a focus as it opens or while the field is typed in, and Tab still
//! goes from the field to the first. The second opens a popover with a stop
//! before the field it focuses (`on_open`): the field takes the keys.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_base::{input, popover};
use nsh_core::{element::overlay, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSEventModifierFlags, NSEventType, NSTextField, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSSize, NSString},
};

const WIDTH: f64 = 320.0;
const HEIGHT: f64 = 240.0;

/// Whether the overlay is open (the page follows it).
static OPEN: AtomicBool = AtomicBool::new(false);
/// The stops of the overlay that heard a focus, in order.
static FOCUSED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
/// The field's text as last changed.
static TYPED: Mutex<String> = Mutex::new(String::new());

/// Follows [`OPEN`].
fn opening() -> Signal<bool> {
    let open = signal(false);
    set_interval(Duration::from_millis(5), move || {
        let next = OPEN.load(Ordering::SeqCst);
        if open.get_untracked() != next {
            open.set(next);
        }
    });
    open
}

/// A stop of the overlay that records its focus.
fn stop(id: &'static str) -> impl IntoElement {
    view()
        .w(px(80.0))
        .h(px(24.0))
        .on_focus(move || FOCUSED.lock().unwrap().push(id))
        .on_press(|| {})
}

/// A focused field, and an overlay with two stops after it.
#[component]
fn Stops() -> impl IntoElement {
    let anchor = element_ref();
    let open = opening();
    view()
        .size_full()
        .p(px(20.0))
        .child(
            input()
                .auto_focus(true)
                .w(px(200.0))
                .h(px(30.0))
                .on_change(|text: &str| *TYPED.lock().unwrap() = text.to_owned()),
        )
        .child(view().element_ref(&anchor).w(px(80.0)).h(px(24.0)))
        .child(when(
            move || open.get(),
            move || {
                overlay()
                    .anchor(&anchor)
                    .placement(Placement::Bottom)
                    .child(
                        view()
                            .bg(rgb(0xffffff))
                            .child(stop("first"))
                            .child(stop("second")),
                    )
            },
        ))
}

/// A popover with a stop before the field it focuses as it opens.
#[component]
fn Find() -> impl IntoElement {
    let find = element_ref();
    let open = opening();
    view().size_full().p(px(20.0)).child(
        popover()
            .open(move || Some(open.get()))
            .placement(Placement::Bottom)
            .on_open(move || find.focus())
            .trigger(view().w(px(80.0)).h(px(24.0)))
            .child(
                view().bg(rgb(0xffffff)).child(stop("before")).child(
                    input()
                        .element_ref(&find)
                        .w(px(200.0))
                        .h(px(30.0))
                        .on_change(|text: &str| *TYPED.lock().unwrap() = text.to_owned()),
                ),
            ),
    )
}

/// Runs the app's events for `ms`.
fn pump(ms: u64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let deadline = Instant::now() + Duration::from_millis(ms);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { platform::objc2_foundation::NSDefaultRunLoopMode };
    while Instant::now() < deadline {
        if let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            platform::objc2_app_kit::NSEventMask::Any,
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

/// The visible overlay panel above `window`, if any.
fn panel_of(window: &NSWindow) -> Option<Retained<NSWindow>> {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .find(|w| w.isVisible() && w.parentWindow().as_deref() == Some(window))
}

/// The field editing the input (NSH draws every other text itself).
fn editor(view: &NSView) -> Option<Retained<NSTextField>> {
    if let Some(field) = view.downcast_ref::<NSTextField>() {
        return Some(field.retain());
    }
    view.subviews().iter().find_map(|v| editor(&v))
}

/// Sends a key to `window`, which need not be the key window.
fn send_key(window: &NSWindow, chars: &str, code: u16) {
    let s = NSString::from_str(chars);
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            &s,
            &s,
            false,
            code,
        )
        .expect("a key event");
        window.sendEvent(&event);
    }
}

/// Shows `page` in a window of its own, runs `check` with its window and
/// content, and closes it.
fn with_page(mtm: MainThreadMarker, page: platform::Root, check: impl Fn(&NSWindow, &NSView)) {
    OPEN.store(false, Ordering::SeqCst);
    FOCUSED.lock().unwrap().clear();
    TYPED.lock().unwrap().clear();
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(240.0, 240.0), NSSize::new(WIDTH, HEIGHT)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH overlay open focus"));
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (WIDTH as i32, HEIGHT as i32),
            ..Default::default()
        },
    );
    let content = surface.view();
    window.setContentView(Some(&content));
    surface.load(platform::App::Rust(page));
    crate::test_window::show_background(&window);
    pump(200);
    check(&window, &content);
    surface.stop();
    window.close();
}

/// Opens the page's overlay and returns its panel once it has settled.
fn open_overlay(window: &NSWindow) -> Retained<NSWindow> {
    OPEN.store(true, Ordering::SeqCst);
    until("the overlay's panel", || panel_of(window).is_some());
    pump(200);
    panel_of(window).expect("the overlay's panel")
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    if app.activationPolicy() == NSApplicationActivationPolicy::Prohibited {
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
    app.finishLaunching();

    with_page(mtm, platform::Root::of::<Stops>(), |window, content| {
        let edits = || editor(content).is_some_and(|f| f.currentEditor().is_some());
        until("the field's editing", edits);
        open_overlay(window);
        let opened = FOCUSED.lock().unwrap().clone();
        assert!(
            opened.is_empty(),
            "the overlay opening focused {opened:?}, which nothing asked for"
        );
        assert!(edits(), "the overlay opening ended the field's editing");

        send_key(window, "a", 0);
        until("typing in the field", || *TYPED.lock().unwrap() == "a");
        let typed = FOCUSED.lock().unwrap().clone();
        assert!(typed.is_empty(), "typing in the field focused {typed:?}");

        send_key(window, "\t", 48);
        until("Tab into the overlay", || {
            *FOCUSED.lock().unwrap() == ["first"]
        });
    });

    with_page(mtm, platform::Root::of::<Find>(), |window, _| {
        let panel = open_overlay(window);
        let opened = FOCUSED.lock().unwrap().clone();
        assert!(
            opened.is_empty(),
            "the popover opening focused {opened:?}, not the field it asked for"
        );
        send_key(&panel, "g", 5);
        until("typing in the popover's field", || {
            *TYPED.lock().unwrap() == "g"
        });
    });
    println!("overlay_open_focus: ok");
}
