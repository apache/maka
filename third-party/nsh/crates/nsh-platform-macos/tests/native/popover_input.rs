//! An input in a transformed popover. An anchored overlay shows in a panel
//! of its own (`popup.rs`), while its logical parent stays the root view.
//! A transform on the overlay (a translated popup, its entrance) lifts the
//! input's pad above the overlay. It went into the root view's container,
//! in the main window under the panel, and stayed there: the display
//! frames placing pads walked the root view's subviews, which the moved
//! overlay is no longer among. The field showed neither its text nor its
//! caret and took no press. The pad belongs next to the overlay in the
//! panel (or back in its input once the entrance ends), where it draws in
//! the box and takes presses there.

use std::time::{Duration, Instant};

use nsh_base::{input, popover};
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags,
        NSEventType, NSTextField, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSSize, NSString},
};

/// The window's content, 420 × 320 points.
const VIEWPORT: (f64, f64) = (420.0, 320.0);

/// How far the popup is moved down by its own transform.
const SHIFT: f32 = 10.0;

/// A popover open at first, its popup translated by [`SHIFT`] (or
/// entering from a scale, `entering`), holding a prefilled input.
fn page(entering: bool) -> impl IntoElement {
    let mut pop = popover()
        .default_open(true)
        .placement(Placement::Bottom)
        .align(Align::End)
        .trigger(
            view()
                .w(px(80.0))
                .h(px(24.0))
                .test_id("trigger")
                .child(text("Share")),
        );
    pop = if entering {
        pop.popup_style(|s| s.transition())
            .popup_starting_style(|s| s.scale(0.95).translate_y(px(-8.0)))
    } else {
        pop.popup_style(|s| s.translate_y(px(SHIFT)))
    };
    view().size_full().p(px(20.0)).items_end().child(
        pop.child(
            view().p(px(12.0)).bg(rgb(0xffffff)).child(
                input()
                    .test_id("field")
                    .default_value("Prefilled")
                    .w(px(200.0))
                    .h(px(30.0))
                    .p(px(6.0)),
            ),
        ),
    )
}

#[component]
fn Translated() -> impl IntoElement {
    page(false)
}

#[component]
fn Entering() -> impl IntoElement {
    page(true)
}

/// The first view under `view` (itself included) that `matches`.
fn find(view: &NSView, matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    if matches(view) {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|c| find(&c, matches))
}

/// The first view of any of the app's windows that `matches`.
fn find_anywhere(matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    app.windows()
        .iter()
        .filter(|w| w.isVisible())
        .filter_map(|w| w.contentView())
        .find_map(|v| find(&v, matches))
}

/// The view whose accessibility identifier is `id`, in any window.
fn view_with_id(id: &str) -> Option<Retained<NSView>> {
    find_anywhere(&|v| {
        v.accessibilityIdentifier()
            .is_some_and(|value| value.to_string() == id)
    })
}

/// The field editing the input (NSH draws every other text itself, so a
/// shown `NSTextField` is the editor).
fn editor() -> Option<Retained<NSTextField>> {
    find_anywhere(&|v| {
        v.downcast_ref::<NSTextField>().is_some() && !v.isHiddenOrHasHiddenAncestor()
    })
    .map(|v| v.downcast::<NSTextField>().unwrap())
}

/// Where `view` is drawn on screen, through the layer tree (AppKit's own
/// conversions do not see layer transforms).
fn on_screen(view: &NSView) -> Option<NSRect> {
    let window = view.window()?;
    let layer = view.layer()?;
    let mut outer = view.retain();
    // SAFETY: AppKit's getter on the main thread.
    let mut parent = unsafe { view.superview() };
    while let Some(v) = parent {
        // SAFETY: AppKit's getter on the main thread.
        parent = unsafe { v.superview() };
        if v.layer().is_some() {
            outer = v;
        }
    }
    let bounds = layer.convertRect_toLayer(view.bounds(), outer.layer().as_deref());
    let in_window = outer.convertRect_toView(bounds, None);
    Some(window.convertRectToScreen(in_window))
}

/// Runs the app's events for `ms`.
fn pump(ms: u64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let deadline = Instant::now() + Duration::from_millis(ms);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { objc2_foundation::NSDefaultRunLoopMode };
    while Instant::now() < deadline {
        if let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            objc2_app_kit::NSEventMask::Any,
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

/// A left click at screen point `at`, sent to `window` (the panel takes
/// its own presses).
fn click_on_screen(window: &NSWindow, at: NSPoint) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let local = window.convertPointFromScreen(at);
    let now = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    let event = |kind, t| {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, local, NSEventModifierFlags::empty(), t, window.windowNumber(), None, 0, 1, 1.0,
        )
        .unwrap()
    };
    // A field tracks the press until it sees the release, inside
    // `sendEvent`, so the release must already be queued.
    app.postEvent_atStart(&event(NSEventType::LeftMouseUp, now + 0.05), false);
    window.sendEvent(&event(NSEventType::LeftMouseDown, now));
    pump(120);
}

/// Checks the field of the page shown: its editor is in the
/// popup's window, draws inside the input's box and takes a press there.
fn check(case: &str, failures: &mut Vec<String>) {
    until(&format!("{case}: the input"), || {
        view_with_id("field").is_some_and(|v| v.frame().size.width > 0.0)
    });
    until(&format!("{case}: the editor"), || editor().is_some());
    // Past the entrance, and a few frames of syncing.
    pump(400);
    let input = view_with_id("field").expect("the input view");
    let Some(field) = editor() else {
        failures.push(format!("{case}: the editor went away"));
        return;
    };
    let input_window = input.window();
    let field_window = field.window();
    if field_window.is_none() || field_window != input_window {
        failures.push(format!(
            "{case}: the editor is not in the popup's window (it shows nowhere the popup does)"
        ));
        return;
    }
    let (Some(box_rect), Some(editor_rect)) = (on_screen(&input), on_screen(&field)) else {
        failures.push(format!("{case}: no layer to measure"));
        return;
    };
    let inside = editor_rect.origin.x >= box_rect.origin.x - 4.0
        && editor_rect.origin.y >= box_rect.origin.y - 1.0
        && editor_rect.origin.x + editor_rect.size.width
            <= box_rect.origin.x + box_rect.size.width + 4.0
        && editor_rect.origin.y + editor_rect.size.height
            <= box_rect.origin.y + box_rect.size.height + 1.0;
    if !inside {
        failures.push(format!(
            "{case}: the editor {editor_rect:?} does not draw in the box {box_rect:?}"
        ));
    }
    // A press in the box's middle reaches the editor.
    let window = input_window.expect("the popup's window");
    let middle = NSPoint::new(
        box_rect.origin.x + box_rect.size.width / 2.0,
        box_rect.origin.y + box_rect.size.height / 2.0,
    );
    click_on_screen(&window, middle);
    let focused = Instant::now() + Duration::from_secs(2);
    while field.currentEditor().is_none() && Instant::now() < focused {
        pump(10);
    }
    if field.currentEditor().is_none() {
        failures.push(format!("{case}: a press on the field did not focus it"));
    }
    if field.stringValue().to_string() != "Prefilled" {
        failures.push(format!("{case}: the field holds `{}`", field.stringValue()));
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(
                NSPoint::new(220.0, 220.0),
                NSSize::new(VIEWPORT.0, VIEWPORT.1),
            ),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH popover input regression"));
    let options = platform::AppOptions {
        size: (VIEWPORT.0 as i32, VIEWPORT.1 as i32),
        ..Default::default()
    };
    let surface: std::rc::Rc<platform::AppView> = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Translated>()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    let mut failures = Vec::new();

    check("translated popup", &mut failures);

    surface.load(platform::App::Rust(platform::Root::of::<Entering>()));
    pump(100);
    check("entering popup", &mut failures);

    surface.stop();
    window.close();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!("popover_input: an input in a transformed popover draws and edits in its panel");
}
