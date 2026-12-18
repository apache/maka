//! An input under a view with an animated translation, as a form field
//! that shakes on an error (T-H0195). At rest the animated transform is the
//! identity: the pad stays in the input view (no lift, and no walk every
//! frame). While the view is moved, the pad is hosted above it and draws
//! where the field shows; back at rest it goes home. Every move between
//! hosts keeps the edit, its selection and typing, and sends no blur or
//! focus; a scroll while the field is focused moves it with the content.
//! An input method's composition keeps the pad on its host, with that
//! host's clips, until it ends.

use std::{
    cell::RefCell,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_base::input;
use nsh_core::{geometry::px, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags,
        NSEventType, NSTextField, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRange, NSRect, NSSize, NSString},
};

/// The window's content, 400 × 300 points.
const VIEWPORT: (f64, f64) = (400.0, 300.0);

/// How far the shaking view moves at its widest.
const SHAKE: f32 = 14.0;

/// What the page does next (taken by its interval).
static STEP: AtomicUsize = AtomicUsize::new(0);

/// The focus and blur events JS (here the component) received.
static FOCUSES: AtomicUsize = AtomicUsize::new(0);
static BLURS: AtomicUsize = AtomicUsize::new(0);

/// A field in a shaking view, in a scroll view taller than its viewport.
#[component]
fn Page() -> impl IntoElement {
    let shake = animated_value(0.0);
    let viewport = element_ref();
    set_interval(Duration::from_millis(5), move || {
        match STEP.swap(0, Ordering::SeqCst) {
            1 => shake.set(SHAKE),
            2 => shake.set(0.0),
            3 => {
                shake.timing(SHAKE, 90.0, Easing::Linear);
            }
            4 => {
                shake.timing(0.0, 90.0, Easing::Linear);
            }
            5 => viewport.scroll_to(Point::new(px(0.0), px(40.0)), false),
            _ => {}
        }
    });
    view().size_full().child(
        scroll()
            .element_ref(&viewport)
            .w(px(VIEWPORT.0 as f32))
            .h(px(VIEWPORT.1 as f32))
            .child(
                view().w_full().h(px(900.0)).child(
                    view()
                        .absolute()
                        .left(px(40.0))
                        .top(px(100.0))
                        .w(px(220.0))
                        .h(px(40.0))
                        .bind_translate_x(&shake)
                        // A rounded clip between the input and the lifted
                        // pad's host: a lifted pad carries it as its mask.
                        .overflow_hidden()
                        .rounded(px(6.0))
                        .test_id("shaking")
                        .child(
                            input()
                                .absolute()
                                .left(px(10.0))
                                .top(px(5.0))
                                .w(px(200.0))
                                .h(px(30.0))
                                .test_id("field")
                                .on_focus(|| {
                                    FOCUSES.fetch_add(1, Ordering::SeqCst);
                                })
                                .on_blur(|| {
                                    BLURS.fetch_add(1, Ordering::SeqCst);
                                })
                                .default_value("Hello world"),
                        ),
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

/// The view whose accessibility identifier is `id`.
fn view_with_id(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    find(view, &|v| {
        v.accessibilityIdentifier()
            .is_some_and(|value| value.to_string() == id)
    })
}

/// The field editing the input (the only shown `NSTextField`).
fn editor(root: &NSView) -> Option<Retained<NSTextField>> {
    find(root, &|v| {
        v.downcast_ref::<NSTextField>().is_some() && !v.isHiddenOrHasHiddenAncestor()
    })
    .map(|v| v.downcast::<NSTextField>().unwrap())
}

/// Where `view` is drawn in the window's content, from its top left,
/// through the layer tree (AppKit's conversions do not see layer
/// transforms).
fn drawn(window: &NSWindow, view: &NSView) -> NSRect {
    let content = window.contentView().unwrap();
    let layer = view.layer().expect("a layer-backed view");
    let mut outer = view.retain();
    // SAFETY: AppKit's getter on the main thread.
    let mut parent = unsafe { view.superview() };
    while let Some(view) = parent {
        // SAFETY: AppKit's getter on the main thread.
        parent = unsafe { view.superview() };
        if view.layer().is_some() {
            outer = view;
        }
    }
    let bounds = layer.convertRect_toLayer(view.bounds(), outer.layer().as_deref());
    let r = outer.convertRect_toView(bounds, None);
    let r = content.convertRect_fromView(r, None);
    if content.isFlipped() {
        r
    } else {
        let h = content.frame().size.height;
        NSRect::new(
            NSPoint::new(r.origin.x, h - r.origin.y - r.size.height),
            r.size,
        )
    }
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

/// A left click at `(x, y)` of the window's content (from its top left).
fn click(window: &NSWindow, x: f64, y: f64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let at = NSPoint::new(x, window.contentView().unwrap().frame().size.height - y);
    let now = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    let event = |kind, t| {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, at, NSEventModifierFlags::empty(), t, window.windowNumber(), None, 0, 1, 1.0,
        )
        .unwrap()
    };
    // The release must be queued before the press: the field tracks the
    // press inside `sendEvent` until it sees it.
    app.postEvent_atStart(&event(NSEventType::LeftMouseUp, now + 0.05), false);
    window.sendEvent(&event(NSEventType::LeftMouseDown, now));
    pump(120);
}

/// Types `text` into the field that has the focus, as the keyboard does.
fn type_text(window: &NSWindow, text: &str) {
    let responder = window.firstResponder().expect("a focused editor");
    let text = NSString::from_str(text);
    // SAFETY: `NSTextInputClient`'s insertion on the field editor, on the
    // main thread.
    let _: () = unsafe {
        objc2::msg_send![
            &*responder,
            insertText: &*text,
            replacementRange: NSRange::new(isize::MAX as usize, 0)
        ]
    };
    pump(50);
}

/// The field's selection while it is being edited.
fn selection(field: &NSTextField) -> Option<NSRange> {
    field.currentEditor().map(|e| e.selectedRange())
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
                NSPoint::new(200.0, 200.0),
                NSSize::new(VIEWPORT.0, VIEWPORT.1),
            ),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH shaking input regression"));
    let options = platform::AppOptions {
        size: (VIEWPORT.0 as i32, VIEWPORT.1 as i32),
        ..Default::default()
    };
    let surface: std::rc::Rc<platform::AppView> = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    let root = surface.view();
    let failures = RefCell::new(Vec::new());
    let fail = |what: String| failures.borrow_mut().push(what);

    until("the field", || editor(&root).is_some());
    let field = editor(&root).expect("the editor");
    let input = view_with_id(&root, "field").expect("the input view");
    let pad = || {
        // SAFETY: AppKit's getter on the main thread.
        unsafe { field.superview() }.expect("the pad")
    };
    let home = || pad().isDescendantOf(&input);

    // At rest the bound translation is the identity: the pad is not lifted.
    pump(100);
    if !home() {
        fail("at rest, the pad is lifted above the shaking view".into());
    }
    let rest = drawn(&window, &input);

    // Focus the field and select "world".
    click(
        &window,
        rest.origin.x + rest.size.width / 2.0,
        rest.origin.y + rest.size.height / 2.0,
    );
    until("the field's focus", || field.currentEditor().is_some());
    let editor_now = field.currentEditor().expect("the field editor");
    editor_now.setSelectedRange(NSRange::new(6, 5));
    pump(30);
    let selected = NSRange::new(6, 5);
    let check_edit = |when: &str| {
        if selection(&field) != Some(selected) {
            fail(format!(
                "{when}: the edit or its selection was lost ({:?})",
                selection(&field)
            ));
        }
    };

    // Moved: the pad is hosted above the shaking view, where it shows.
    STEP.store(1, Ordering::SeqCst);
    until("the pad's lift", || !home());
    pump(50);
    check_edit("lifted");
    let moved = drawn(&window, &field);
    let moved_box = drawn(&window, &input);
    if (moved_box.origin.x - rest.origin.x - SHAKE as f64).abs() > 0.6 {
        fail(format!(
            "the shaken box is at x {} (rest {})",
            moved_box.origin.x, rest.origin.x
        ));
    }
    if moved.origin.x < moved_box.origin.x - 4.0
        || moved.origin.x + moved.size.width > moved_box.origin.x + moved_box.size.width + 4.0
    {
        fail(format!(
            "the lifted editor {moved:?} does not draw in the shaken box {moved_box:?}"
        ));
    }

    // Back at rest: home again, the edit kept.
    STEP.store(2, Ordering::SeqCst);
    until("the pad's way home", home);
    pump(50);
    check_edit("home again");

    // A real animation out and back: lifted while it runs, home once it
    // settles at the identity, the edit kept throughout.
    STEP.store(3, Ordering::SeqCst);
    until("the animated lift", || !home());
    check_edit("animating out");
    pump(150);
    STEP.store(4, Ordering::SeqCst);
    until("the animated way home", home);
    pump(50);
    check_edit("animated home");
    let back = drawn(&window, &field);
    let back_box = drawn(&window, &input);
    if (back_box.origin.x - rest.origin.x).abs() > 0.6
        || back.origin.x < back_box.origin.x - 4.0
        || back.origin.x + back.size.width > back_box.origin.x + back_box.size.width + 4.0
    {
        fail(format!(
            "after the shake the editor {back:?} is not in the box {back_box:?} at rest {rest:?}"
        ));
    }

    // Typing replaces the selection kept through every move.
    type_text(&window, "there");
    if field.stringValue().to_string() != "Hello there" {
        fail(format!(
            "typing after the shake gave {:?}",
            field.stringValue().to_string()
        ));
    }

    // A scroll while it is focused moves the field with the content (its
    // pad is not lifted, so no per-frame sync places it), and the edit
    // goes on.
    STEP.store(5, Ordering::SeqCst);
    until("the scroll", || {
        (drawn(&window, &input).origin.y - (rest.origin.y - 40.0)).abs() < 0.6
    });
    pump(50);
    let scrolled = drawn(&window, &field);
    let scrolled_box = drawn(&window, &input);
    if scrolled.origin.y < scrolled_box.origin.y - 1.0
        || scrolled.origin.y + scrolled.size.height
            > scrolled_box.origin.y + scrolled_box.size.height + 1.0
    {
        fail(format!(
            "after the scroll the editor {scrolled:?} is not in the box {scrolled_box:?}"
        ));
    }
    if field.currentEditor().is_none() {
        fail("the scroll ended the edit".into());
    }
    type_text(&window, "!");
    if field.stringValue().to_string() != "Hello there!" {
        fail(format!(
            "typing after the scroll gave {:?}",
            field.stringValue().to_string()
        ));
    }

    // An input method's composition keeps the pad where it is, and with it
    // the clips of the host it is on: a mask made for the other host's
    // space would cut the marked text off or let it overflow the clip.
    let masked = || pad().layer().and_then(|l| l.mask()).is_some();
    let compose = |text: &str| {
        let responder = window.firstResponder().expect("a first responder");
        let marked = NSString::from_str(text);
        // SAFETY: NSTextInputClient's method, on the field editor, on the
        // main thread, as an input method calls it.
        let _: () = unsafe {
            msg_send![
                &*responder,
                setMarkedText: &*marked,
                selectedRange: NSRange::new(marked.length(), 0),
                replacementRange: NSRange::new(isize::MAX as usize, 0)
            ]
        };
    };
    let commit = || {
        let responder = window.firstResponder().expect("a first responder");
        // SAFETY: NSTextInputClient's method, as a return during a
        // composition sends it.
        let _: () = unsafe { msg_send![&*responder, unmarkText] };
    };
    if masked() {
        fail("at home the pad carries a mask of its own".into());
    }
    // A shake that starts while composing: the pad stays home, unmasked.
    compose("拼");
    STEP.store(1, Ordering::SeqCst);
    pump(150);
    if !home() {
        fail("a shake during a composition moved the pad".into());
    }
    if masked() {
        fail("a shake during a composition gave the home pad the lifted clips".into());
    }
    STEP.store(2, Ordering::SeqCst);
    pump(100);
    commit();
    pump(50);
    // A shake that ends while composing: the pad stays lifted, masked.
    STEP.store(1, Ordering::SeqCst);
    until("the lift after the composition", || !home());
    pump(50);
    if !masked() {
        fail("the lifted pad does not carry the shaking view's clip".into());
    }
    compose("音");
    STEP.store(2, Ordering::SeqCst);
    pump(150);
    if home() {
        fail("the end of a shake during a composition moved the pad".into());
    }
    if !masked() {
        fail("the end of a shake during a composition took the lifted pad's clip off".into());
    }
    // Once it is committed, the pad goes home and drops the mask.
    commit();
    until("the way home after the composition", home);
    pump(50);
    if masked() {
        fail("home after the composition, the pad kept the lifted clips".into());
    }
    if field.currentEditor().is_none() {
        fail("the compositions ended the edit".into());
    }
    if field.stringValue().to_string() != "Hello there!拼音" {
        fail(format!(
            "the compositions gave {:?}",
            field.stringValue().to_string()
        ));
    }

    // Every move between hosts kept the focus as the app sees it: one
    // focus from the click, no blur.
    let (focuses, blurs) = (FOCUSES.load(Ordering::SeqCst), BLURS.load(Ordering::SeqCst));
    if focuses != 1 || blurs != 0 {
        fail(format!(
            "the shake sent focus events: {focuses} focus, {blurs} blur (want 1 and 0)"
        ));
    }

    surface.stop();
    window.close();
    let failures = failures.into_inner();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!(
        "shake_input: a field under an animated translation stays home at rest, lifts while it moves, and keeps its edit and selection"
    );
}
