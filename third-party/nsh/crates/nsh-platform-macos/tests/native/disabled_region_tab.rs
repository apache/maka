//! A disabled view takes its whole subtree out of Tab, as the headless
//! runner, the GTK host (`tab_passes_over_a_disabled_subtree`) and a
//! browser's disabled `fieldset` do: the issue's layout, a stop (`before`),
//! a disabled region with a field (`inner`) and a stop (`inside`) in it,
//! then a stop (`after`). Tab and Shift+Tab pass over the region while it
//! is disabled and enter it again once it is not; a focus inside the
//! region (a stop's, a field's) leaves it as it is disabled. Read from the
//! window's first responder in a real `AppView`, Tab sent as AppKit sends
//! the key.
//!
//! `NSH_DISABLED_REGION_TAB_CHECK_ONLY=1` runs this check alone.
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use nsh_base::input;
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags,
        NSEventType, NSTextField, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSSize, NSString},
};

/// Whether the region is disabled.
static REGION_DISABLED: AtomicBool = AtomicBool::new(true);

/// The views a focus is read as, innermost first wins.
const IDS: [&str; 5] = ["before", "inner", "inside", "after", "region"];

#[component]
fn Page() -> impl IntoElement {
    let disabled = signal(true);
    set_interval(Duration::from_millis(5), move || {
        let now = REGION_DISABLED.load(Ordering::SeqCst);
        if disabled.get_untracked() != now {
            disabled.set(now);
        }
    });
    let stop = |id| {
        view()
            .test_id(id)
            .w(px(120.0))
            .h(px(28.0))
            .on_press(|| {})
            .child(text(id))
    };
    view()
        .size_full()
        .p(px(12.0))
        .gap(px(6.0))
        .child(stop("before"))
        .child(
            view()
                .test_id("region")
                .gap(px(6.0))
                .disabled(move || disabled.get())
                .child(input().test_id("inner").w(px(200.0)).h(px(28.0)).p(px(6.0)))
                .child(stop("inside")),
        )
        .child(stop("after"))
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

/// The input's field.
fn field(root: &NSView) -> Option<Retained<NSTextField>> {
    fn first(view: &NSView) -> Option<Retained<NSTextField>> {
        if let Some(field) = view.downcast_ref::<NSTextField>()
            && !view.isHiddenOrHasHiddenAncestor()
        {
            return Some(field.retain());
        }
        view.subviews().iter().find_map(|v| first(&v))
    }
    let input = find(root, "inner")?;
    first(&input)
}

/// The test id of the view holding the first responder (a field's editor
/// is inside its field), `None` for the root or the window.
fn focused(window: &NSWindow) -> Option<&'static str> {
    let mut at = window
        .firstResponder()
        .and_then(|r| r.downcast::<NSView>().ok());
    while let Some(view) = at {
        if let Some(id) = view.accessibilityIdentifier().map(|s| s.to_string())
            && let Some(id) = IDS.into_iter().find(|i| *i == id)
        {
            return Some(id);
        }
        // SAFETY: a plain getter of the view tree, on the main thread.
        at = unsafe { view.superview() };
    }
    None
}

/// Tab (or Shift+Tab), sent to the window as AppKit sends the key.
fn tab(window: &NSWindow, backward: bool) {
    let (flags, chars) = if backward {
        (NSEventModifierFlags::Shift, "\u{19}")
    } else {
        (NSEventModifierFlags::empty(), "\t")
    };
    let chars = NSString::from_str(chars);
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::new(0.0, 0.0),
            flags,
            NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            &chars,
            &chars,
            false,
            48,
        )
        .expect("a key event");
        window.sendEvent(&event);
    }
}

fn pump(ms: u64) {
    NSRunLoop::currentRunLoop()
        .runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(ms as f64 / 1000.0));
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        pump(5);
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    // SAFETY: a plain titled window, released by its owner.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(320.0, 240.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the retained window owns its lifetime after close.
    unsafe { window.setReleasedWhenClosed(false) };
    let view = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (320, 240),
            ..Default::default()
        },
    );
    let root = view.view();
    window.setContentView(Some(&root));
    REGION_DISABLED.store(true, Ordering::SeqCst);
    view.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.makeKeyAndOrderFront(None);
    until("the page mounts", || {
        find(&root, "after").is_some() && field(&root).is_some()
    });
    pump(100);

    let set_disabled = |on: bool| {
        REGION_DISABLED.store(on, Ordering::SeqCst);
        pump(300);
    };
    let step = |backward: bool, to: &str| {
        tab(&window, backward);
        until(
            &format!(
                "{}Tab reaching {to} (focus on {:?})",
                if backward { "Shift+" } else { "" },
                focused(&window)
            ),
            || focused(&window) == Some(to),
        );
    };

    // Disabled: Tab and Shift+Tab pass over the region.
    let before = find(&root, "before").unwrap();
    assert!(window.makeFirstResponder(Some(&before)));
    until("the first stop takes the focus", || {
        focused(&window) == Some("before")
    });
    step(false, "after");
    step(true, "before");

    // Enabled: its field and stop are stops again.
    set_disabled(false);
    step(false, "inner");
    step(false, "inside");
    step(false, "after");
    step(true, "inside");

    // Disabled with a stop inside focused: the focus leaves the region.
    set_disabled(true);
    until(
        "the focus leaves the disabled region's stop for the root",
        || focused(&window).is_none(),
    );

    // So does a field's.
    set_disabled(false);
    let inner = field(&root).unwrap();
    assert!(window.makeFirstResponder(Some(&inner)));
    until("the field edits", || focused(&window) == Some("inner"));
    set_disabled(true);
    until(
        "the focus leaves the disabled region's field for the root",
        || focused(&window).is_none(),
    );

    window.close();
    println!("disabled region tab: ok");
}
