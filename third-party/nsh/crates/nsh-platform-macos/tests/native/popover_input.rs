//! An input in a transformed popover. An anchored overlay shows in a panel
//! of its own (`popup.rs`), while its logical parent stays the root view.
//! A transform on the overlay (a translated popup, its entrance) lifts the
//! input's pad above the overlay. It went into the root view's container,
//! in the main window under the panel, and stayed there: the display
//! frames placing pads walked the root view's subviews, which the moved
//! overlay is no longer among. The field showed neither its text nor its
//! caret and took no press. The pad belongs next to the overlay in the
//! panel (or back in its input once the entrance ends), where it draws in
//! the box and takes presses there. Tab reaches that editor between the
//! trigger and the next control in the main window, in both directions.
//!
//! A field the app focuses as the popover opens (`on_open`) is edited in
//! the main window's field editor until its overlay moves to the panel.
//! AppKit begins its editing again there, with the panel's field editor
//! and its whole text selected, and leaves the window's editor in no
//! window. The focus went to that detached editor: the panel never held
//! the window's focus, so the keyboard stayed with the main window and
//! typing reached nothing, and `dismiss_keyboard()` found no field editing
//! (#5397). The field keeps the focus, its caret and the keyboard in the
//! panel. With `auto_focus` the panel can already have a field editor by
//! the first draw, but still needs to take the keyboard from its owner.
//! `dismiss_keyboard()` ends the editing and leaves the keyboard in the
//! panel while the popup stays open (#6943).
//!
//! A transformed popup's field has its pad beside the overlay instead of
//! in it, so the overlay moves to the panel without the field and the pad
//! follows on its own. That ended the field's editing with nothing to
//! begin it again: the field showed its focus and typing reached nothing
//! (#7437). It keeps the focus and its caret through that move, and through
//! the one back into its input once the entrance ends. A popover closed in
//! the middle of an input method's composition leaves no field behind.
//!
//! A process started from a terminal may never be the active app
//! (activation is cooperative), so the key window is checked only when it
//! is; the focus the panel holds shows in `dismiss_keyboard()` either way.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_base::{input, popover};
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message,
        rc::{Retained, autoreleasepool},
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSEventModifierFlags, NSEventType, NSResponder, NSTextField, NSTextInputClient, NSTextView,
        NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRange, NSRect, NSSize, NSString},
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
    let popup = pop.child(
        view().p(px(12.0)).bg(rgb(0xffffff)).child(
            input()
                .test_id("field")
                .default_value("Prefilled")
                .w(px(200.0))
                .h(px(30.0))
                .p(px(6.0)),
        ),
    );
    view()
        .size_full()
        .p(px(20.0))
        .items_end()
        .child(popup)
        .child(
            view()
                .test_id("after")
                .focusable(true)
                .w(px(80.0))
                .h(px(24.0)),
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

/// Whether the focused popover is open (the page follows it).
static FIND_OPEN: AtomicBool = AtomicBool::new(false);
/// The focused popover's field as last changed.
static FIND_TEXT: Mutex<String> = Mutex::new(String::new());
/// The page calls `dismiss_keyboard()` next.
static DISMISS: AtomicBool = AtomicBool::new(false);
/// The blurs the focused popover's field reported.
static FIND_BLURS: AtomicUsize = AtomicUsize::new(0);

/// Focus the field in the opening batch or on the first draw in its panel.
#[component]
fn Focused() -> impl IntoElement {
    focused_page(false, Motion::None)
}

#[component]
fn AutoFocused() -> impl IntoElement {
    focused_page(true, Motion::None)
}

#[component]
fn FocusedTranslated() -> impl IntoElement {
    focused_page(false, Motion::Translated)
}

#[component]
fn FocusedEntering() -> impl IntoElement {
    focused_page(false, Motion::Entering)
}

/// The transform of the focused popover's popup.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Motion {
    None,
    /// Moved by [`SHIFT`] for as long as it is open.
    Translated,
    /// Scaled up as it enters: the pad goes home at the end.
    Entering,
}

fn focused_page(auto: bool, motion: Motion) -> impl IntoElement {
    let open = signal(false);
    let find = element_ref();
    set_interval(Duration::from_millis(5), move || {
        let next = FIND_OPEN.load(Ordering::SeqCst);
        if open.get_untracked() != next {
            open.set(next);
        }
        if DISMISS.swap(false, Ordering::SeqCst) {
            dismiss_keyboard();
        }
    });
    view().size_full().p(px(20.0)).justify_end().child(
        popover()
            .open(move || Some(open.get()))
            .placement(Placement::Bottom)
            .when(!auto, |pop| pop.on_open(move || find.focus()))
            .map(|pop| match motion {
                Motion::None => pop,
                Motion::Translated => pop.popup_style(|s| s.translate_y(px(SHIFT))),
                Motion::Entering => pop
                    .popup_style(|s| s.transition())
                    .popup_starting_style(|s| s.scale(0.95)),
            })
            .trigger(view().w(px(80.0)).h(px(24.0)).child(text("Find")))
            .child(
                view().p(px(12.0)).bg(rgb(0xffffff)).child(
                    input()
                        .element_ref(&find)
                        .auto_focus(auto)
                        .test_id("find")
                        .default_value("Find")
                        .w(px(200.0))
                        .h(px(30.0))
                        .p(px(6.0))
                        .on_change(|text: &str| *FIND_TEXT.lock().unwrap() = text.to_owned())
                        .on_blur(|| {
                            FIND_BLURS.fetch_add(1, Ordering::SeqCst);
                        }),
                ),
            ),
    )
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
        // As `NSApplication::run` does each turn: a deleted view goes.
        autoreleasepool(|_| {
            if let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                objc2_app_kit::NSEventMask::Any,
                Some(&NSDate::dateWithTimeIntervalSinceNow(0.005)),
                mode,
                true,
            ) {
                app.sendEvent(&e);
            }
            app.updateWindows();
        });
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

    // The field is in another window, with its own key view loop. Go
    // back to the trigger, then through the panel and back into it.
    let trigger = view_with_id("trigger").expect("the trigger");
    let after = view_with_id("after").expect("the next stop");
    let main = trigger.window().unwrap();
    let focused = |view: &NSView| {
        main.firstResponder()
            .is_some_and(|r| r.downcast_ref::<NSView>() == Some(view))
    };
    let tab = |window: &NSWindow| send_key(window, "\t", 48, NSEventModifierFlags::empty());
    let backtab = |window: &NSWindow| send_key(window, "\u{19}", 48, NSEventModifierFlags::Shift);
    backtab(&window);
    until("Shift+Tab to the trigger", || focused(&trigger));
    tab(&main);
    until("Tab into the popup", || field.currentEditor().is_some());
    tab(&window);
    until("Tab past the popup", || focused(&after));
    backtab(&main);
    until("Shift+Tab into the popup", || {
        field.currentEditor().is_some()
    });
}

/// Sends a key to `window` through the application while it is the key
/// window (as the keyboard does), else to the window itself.
fn send_key(window: &NSWindow, chars: &str, code: u16, flags: NSEventModifierFlags) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let s = NSString::from_str(chars);
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::new(0.0, 0.0),
            flags,
            objc2_foundation::NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            &s,
            &s,
            false,
            code,
        )
        .expect("a key event");
        if window.isKeyWindow() {
            app.sendEvent(&event);
        } else {
            window.sendEvent(&event);
        }
    }
}

/// Runs the app until `done` holds, for at most two seconds; whether it
/// did.
fn within(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        pump(10);
    }
    true
}

/// Opens the focused popover: its field edits in the panel with the caret
/// at the end, the panel holds the window's focus (the keyboard, when the
/// app is active), a typed key reaches the field and `dismiss_keyboard()`
/// ends its editing.
fn check_focused(
    mode: &str,
    motion: Motion,
    round: u32,
    main: &NSWindow,
    failures: &mut Vec<String>,
) {
    let case = format!("{mode} popup, opening {round}");
    FIND_TEXT.lock().unwrap().clear();
    FIND_BLURS.store(0, Ordering::SeqCst);
    FIND_OPEN.store(true, Ordering::SeqCst);
    until(&format!("{case}: the input"), || {
        view_with_id("find").is_some_and(|v| v.frame().size.width > 0.0)
    });
    until(&format!("{case}: the editor"), || editor().is_some());
    pump(300);
    let input = view_with_id("find").expect("the input view");
    let field = editor().expect("the editor");
    let panel = input.window().expect("the popup's window");
    if &*panel == main {
        failures.push(format!("{case}: the popup is not in a panel"));
        return;
    }
    // The panel edits the field with its own field editor.
    let editing = field.currentEditor();
    let first = panel.firstResponder();
    let edits_in_panel = editing.as_ref().is_some_and(|e| {
        e.window().as_deref() == Some(&*panel)
            && first
                .as_deref()
                .is_some_and(|r| std::ptr::eq::<NSResponder>(r, &****e))
    });
    if !edits_in_panel {
        failures.push(format!("{case}: the field is not edited in the panel"));
    }
    // A popup with a transform of its own keeps the pad raised beside it.
    if field.isDescendantOf(&input) != (motion != Motion::Translated) {
        failures.push(format!("{case}: the field is not where {motion:?} puts it"));
    }
    // The main window keeps no responder outside every window.
    if let Some(r) = main.firstResponder()
        && let Some(v) = r.downcast_ref::<NSView>()
        && v.window().is_none()
    {
        failures.push(format!(
            "{case}: the main window's first responder is in no window"
        ));
    }
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    if app.isActive() && !panel.isKeyWindow() {
        failures.push(format!(
            "{case}: the app is active but the popup's panel is not the key window"
        ));
    }
    // Typed at the end of the text, not over a selection of all of it.
    send_key(&panel, "g", 5, NSEventModifierFlags::empty());
    if !within(|| FIND_TEXT.lock().unwrap().as_str() == "Findg") {
        failures.push(format!(
            "{case}: typing `g` made `{}` (the field holds `{}`), not `Findg`",
            FIND_TEXT.lock().unwrap(),
            field.stringValue()
        ));
    }
    // `dismiss_keyboard()` ends the editing the window's focus holds.
    DISMISS.store(true, Ordering::SeqCst);
    if !within(|| field.currentEditor().is_none() && FIND_BLURS.load(Ordering::SeqCst) == 1) {
        failures.push(format!(
            "{case}: `dismiss_keyboard()` did not end the field's editing (edited: {}, blurs: {})",
            field.currentEditor().is_some(),
            FIND_BLURS.load(Ordering::SeqCst)
        ));
    }
    // The focus stays in the open popup's panel, which stays the key
    // window: given back to the main window, the panel would draw its glass
    // as an inactive window's (#6943).
    if app.isActive() && !panel.isKeyWindow() {
        failures.push(format!(
            "{case}: the popup's panel stopped being the key window as the field was blurred"
        ));
    }
    FIND_OPEN.store(false, Ordering::SeqCst);
    until(&format!("{case}: closing"), || {
        view_with_id("find").is_none()
    });
    pump(100);
}

/// Whether a window still holds a field, a hidden panel included (a spare
/// one shows the next overlay).
fn keeps_field() -> bool {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    autoreleasepool(|_| {
        app.windows()
            .iter()
            .filter_map(|w| w.contentView())
            .any(|v| find(&v, &|v| v.downcast_ref::<NSTextField>().is_some()).is_some())
    })
}

/// Closes the focused popover while its field holds an input method's
/// marked text: no window keeps the field.
fn check_composing_close(mode: &str, main: &NSWindow, failures: &mut Vec<String>) {
    FIND_OPEN.store(true, Ordering::SeqCst);
    until(&format!("{mode} popup, composing: the editor"), || {
        editor().is_some()
    });
    pump(300);
    let Some(text) = editor()
        .and_then(|field| field.currentEditor())
        .and_then(|e| e.downcast::<NSTextView>().ok())
    else {
        failures.push(format!("{mode} popup, composing: the field is not edited"));
        FIND_OPEN.store(false, Ordering::SeqCst);
        return;
    };
    let marked = NSString::from_str("ni");
    // SAFETY: NSTextInputClient's method, as an input method calls it; the
    // replacement range is "not found".
    unsafe {
        text.setMarkedText_selectedRange_replacementRange(
            &marked,
            NSRange::new(2, 0),
            NSRange::new(isize::MAX as usize, 0),
        );
    }
    assert!(text.hasMarkedText());
    FIND_OPEN.store(false, Ordering::SeqCst);
    until(&format!("{mode} popup, composing: closing"), || {
        view_with_id("find").is_none()
    });
    pump(300);
    if let Some(r) = main.firstResponder()
        && let Some(v) = r.downcast_ref::<NSView>()
        && v.window().is_none()
    {
        failures.push(format!(
            "{mode} popup, composing: the main window's first responder is in no window"
        ));
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    // A bare test binary is no regular app until told so, and never
    // becomes the active app.
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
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
    // `activate()` only asks since macOS 14: a test started from a
    // terminal would stay inactive.
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    let mut failures = Vec::new();

    check("translated popup", &mut failures);

    surface.load(platform::App::Rust(platform::Root::of::<Entering>()));
    pump(100);
    check("entering popup", &mut failures);

    for (mode, motion, root) in [
        ("onOpen", Motion::None, platform::Root::of::<Focused>()),
        (
            "autoFocus",
            Motion::None,
            platform::Root::of::<AutoFocused>(),
        ),
        (
            "translated onOpen",
            Motion::Translated,
            platform::Root::of::<FocusedTranslated>(),
        ),
        (
            "entering onOpen",
            Motion::Entering,
            platform::Root::of::<FocusedEntering>(),
        ),
    ] {
        surface.load(platform::App::Rust(root));
        pump(100);
        // A pool of its own: what a check reads keeps no deleted view.
        for round in 1..=2 {
            autoreleasepool(|_| check_focused(mode, motion, round, &window, &mut failures));
            if !within(|| !keeps_field()) {
                failures.push(format!("{mode} popup, closed: a window keeps its field"));
            }
        }
        autoreleasepool(|_| check_composing_close(mode, &window, &mut failures));
        if !within(|| !keeps_field()) {
            failures.push(format!(
                "{mode} popup, closed while composing: a window keeps its field"
            ));
        }
    }

    surface.stop();
    window.close();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!(
        "popover_input: an input in a transformed popover draws and edits in its panel, and one focused as it opens takes the keys"
    );
}
