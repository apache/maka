//! A secure text field keeps the characters typed into it from the app's
//! keymap (nsh#6800): a hosted `NSSecureTextField` with the focus gets a
//! typed key (and Backspace) that a `when: "always"` binding (consuming or
//! passing its key through) binds, and no binding fires. A key held with Command still
//! fires its binding there, and the typed key fires again once the focus
//! leaves the field. Keys go through real AppKit application dispatch and
//! NSH's installed keyboard monitor.

use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{keymap::When, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSEventModifierFlags, NSEventType, NSSecureTextField, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSPoint, NSRect, NSSize, NSString},
};

static CONSUMING: AtomicUsize = AtomicUsize::new(0);
static PASSING: AtomicUsize = AtomicUsize::new(0);
static COMMAND: AtomicUsize = AtomicUsize::new(0);
static BACKSPACE: AtomicUsize = AtomicUsize::new(0);

#[component]
fn Fixture() -> impl IntoElement {
    on_key_with(
        "q",
        KeyOptions {
            when: When::Always,
            ..Default::default()
        },
        |_| {
            CONSUMING.fetch_add(1, Ordering::SeqCst);
        },
    );
    on_key_with(
        "w",
        KeyOptions {
            when: When::Always,
            pass_through: true,
            ..Default::default()
        },
        |_| {
            PASSING.fetch_add(1, Ordering::SeqCst);
        },
    );
    on_key_with(
        "mod+k",
        KeyOptions {
            when: When::Always,
            ..Default::default()
        },
        |_| {
            COMMAND.fetch_add(1, Ordering::SeqCst);
        },
    );
    on_key_with(
        "backspace",
        KeyOptions {
            when: When::Always,
            ..Default::default()
        },
        |_| {
            BACKSPACE.fetch_add(1, Ordering::SeqCst);
        },
    );
    view()
        .flex_1()
        .p_4()
        .gap_4()
        .bg(rgb(0xffffff))
        .child(text("Secure field keys"))
        .child(view().test_id("host").focusable(true).h(px(30.0)).w_full())
}

fn find(view: &NSView) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|id| id.to_string() == "host")
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|child| find(&child))
}

fn press(
    app: &NSApplication,
    window: &NSWindow,
    code: u16,
    chars: &str,
    flags: NSEventModifierFlags,
) {
    let text = NSString::from_str(chars);
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind, NSPoint::ZERO, flags,
            platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(), None, &text, &text, false, code,
        ).unwrap();
        app.sendEvent(&event);
    }
    super::keymap_ime::pump(200);
}

fn counts() -> (usize, usize, usize) {
    (
        CONSUMING.load(Ordering::SeqCst),
        PASSING.load(Ordering::SeqCst),
        COMMAND.load(Ordering::SeqCst),
    )
}

#[allow(clippy::field_reassign_with_default)]
pub(super) fn run() {
    for counter in [&CONSUMING, &PASSING, &COMMAND, &BACKSPACE] {
        counter.store(0, Ordering::SeqCst);
    }
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    app.finishLaunching();
    // SAFETY: The window is created and retained on the main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(700.0, 300.0), NSSize::new(480.0, 200.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: The scope retains the window through close.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    let mut options = platform::AppOptions::default();
    options.size = (480, 200);
    let surface = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Fixture>()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    let deadline = Instant::now() + Duration::from_secs(5);
    let host = loop {
        if let Some(host) = find(&surface.view()) {
            break host;
        }
        assert!(Instant::now() < deadline, "fixture did not mount");
        super::keymap_ime::pump(10);
    };
    window.makeKeyWindow();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !window.isKeyWindow() && Instant::now() < deadline {
        super::keymap_ime::pump(10);
    }
    // A window that is not key (a locked desktop) still runs the
    // application's monitors for the keys `sendEvent:` gets.
    println!("key window: {}", window.isKeyWindow());

    // As a native component hosts it: an AppKit secure field in the view.
    let field = NSSecureTextField::initWithFrame(NSSecureTextField::alloc(mtm), host.bounds());
    host.addSubview(&field);
    assert!(window.makeFirstResponder(Some(&field)));
    super::keymap_ime::pump(50);

    let none = NSEventModifierFlags::empty();
    press(&app, &window, 0, "a", none);
    press(&app, &window, 12, "q", none);
    press(&app, &window, 13, "w", none);
    press(&app, &window, 1, "s", none);
    press(&app, &window, 51, "\u{7f}", none);
    let typed = field.stringValue().to_string();
    let backspace = BACKSPACE.load(Ordering::SeqCst);
    let in_field = counts();
    press(&app, &window, 40, "k", NSEventModifierFlags::Command);
    let command = counts().2 - in_field.2;
    println!(
        "secure field: typed={typed:?} consuming={} passing={} backspace={backspace} mod+k={command}; expected \"aqw\" 0 0 0 1",
        in_field.0, in_field.1
    );

    // Outside the field the same keys fire their bindings.
    assert!(window.makeFirstResponder(Some(&host)));
    press(&app, &window, 12, "q", none);
    press(&app, &window, 13, "w", none);
    let outside = counts();
    println!(
        "outside: consuming={} passing={}; expected 1 1",
        outside.0 - in_field.0,
        outside.1 - in_field.1
    );
    surface.stop();
    window.close();

    assert_eq!(typed, "aqw", "the secure field gets every typed key");
    assert_eq!(backspace, 0, "a Backspace binding fired in a secure field");
    assert_eq!(in_field.0, 0, "a consuming binding fired in a secure field");
    assert_eq!(
        in_field.1, 0,
        "a passing binding heard a secure field's key"
    );
    assert_eq!(command, 1, "mod+k fires in a secure field");
    assert_eq!(outside.0 - in_field.0, 1, "q fires outside the field");
    assert_eq!(outside.1 - in_field.1, 1, "w fires outside the field");
    println!("secure-keymap: a secure field keeps its typed keys");
}
