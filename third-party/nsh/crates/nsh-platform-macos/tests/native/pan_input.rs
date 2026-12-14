//! An input in a view whose translation a native pan drives (#5279). A pan
//! writes its bound values straight from the pointer events, with no batch,
//! animation or frame callback: the frames that follow must still place
//! the input's pad above the moved view, or its text, placeholder and caret
//! stay where the view was while its box moves on. The same translation
//! set from code (a batch) is the control.

use std::{
    cell::RefCell,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{element::input, geometry::px, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags,
        NSEventType, NSTextField, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRange, NSRect, NSSize, NSString},
};

/// The window's content, 480 × 300 points.
const VIEWPORT: (f64, f64) = (480.0, 300.0);

/// How far the code moves box A.
const SET: f32 = 150.0;

/// What the page does next (taken by its interval).
static STEP: AtomicUsize = AtomicUsize::new(0);

/// Box A, moved from code, and box B, which a native pan drags sideways;
/// each holds a label and an input with a placeholder.
#[component]
fn Page() -> impl IntoElement {
    let a = animated_value(0.0);
    let b = animated_value(0.0);
    set_interval(Duration::from_millis(5), move || {
        if STEP.swap(0, Ordering::SeqCst) == 1 {
            a.set(SET);
        }
    });
    let card = |id: &'static str, label: &'static str, field: &'static str| {
        view()
            .test_id(id)
            .w(px(220.0))
            .h(px(64.0))
            .p(px(6.0))
            .gap(px(4.0))
            .bg(rgb(0xeeeeee))
            .child(text(label).h(px(20.0)))
            .child(
                input()
                    .test_id(field)
                    .h(px(28.0))
                    .px(px(6.0))
                    .bg(rgb(0xffffff))
                    .placeholder(format!("{field} placeholder")),
            )
    };
    view()
        .size_full()
        .p(px(16.0))
        .gap(px(16.0))
        .bg(rgb(0xffffff))
        .child(card("box-a", "A: set from code", "field-a").bind_translate_x(&a))
        .child(
            card("box-b", "B: drag me", "field-b")
                .pan_values(Some(&b), None)
                .bind_translate_x(&b),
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

/// The field (`NSTextField`) whose placeholder is `placeholder`.
fn field(root: &NSView, placeholder: &str) -> Option<Retained<NSTextField>> {
    find(root, &|v| {
        v.downcast_ref::<NSTextField>().is_some_and(|f| {
            f.placeholderString()
                .or_else(|| f.placeholderAttributedString().map(|s| s.string()))
                .is_some_and(|p| p.to_string() == placeholder)
        })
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

/// A mouse event of `kind` at `(x, y)` of the window's content (from its
/// top left).
fn mouse(window: &NSWindow, kind: NSEventType, x: f64, y: f64) -> Retained<NSEvent> {
    let at = NSPoint::new(x, window.contentView().unwrap().frame().size.height - y);
    let now = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind, at, NSEventModifierFlags::empty(), now, window.windowNumber(), None, 0, 1, 1.0,
    )
    .unwrap()
}

/// A left click at `(x, y)`.
fn click(window: &NSWindow, x: f64, y: f64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    // The release must be queued before the press: a field tracks the
    // press inside `sendEvent` until it sees it.
    app.postEvent_atStart(&mouse(window, NSEventType::LeftMouseUp, x, y), false);
    window.sendEvent(&mouse(window, NSEventType::LeftMouseDown, x, y));
    pump(120);
}

/// Whether `inner` is drawn inside `outer` (within half a point).
fn inside(inner: NSRect, outer: NSRect) -> bool {
    inner.origin.x >= outer.origin.x - 0.5
        && inner.origin.y >= outer.origin.y - 0.5
        && inner.origin.x + inner.size.width <= outer.origin.x + outer.size.width + 0.5
        && inner.origin.y + inner.size.height <= outer.origin.y + outer.size.height + 0.5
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
    window.setTitle(&NSString::from_str("NSH panned input regression"));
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

    until("the fields", || {
        field(&root, "field-a placeholder").is_some()
            && field(&root, "field-b placeholder").is_some()
    });
    let field_a = field(&root, "field-a placeholder").unwrap();
    let field_b = field(&root, "field-b placeholder").unwrap();
    let input_a = view_with_id(&root, "field-a").expect("input A");
    let input_b = view_with_id(&root, "field-b").expect("input B");
    let box_b = view_with_id(&root, "box-b").expect("box B");
    pump(100);
    let rest_a = drawn(&window, &input_a);
    let rest_b = drawn(&window, &input_b);
    let box_rest = drawn(&window, &box_b);
    // The field shows in its input's box, and AppKit's geometry agrees:
    // while the box is moved, the field's pad is hosted above it (a pad
    // left in the input would draw moved through the layers, but AppKit
    // would still place clicks, the caret and the input method's window at
    // the old place).
    let check = |when: &str, field: &NSView, input: &NSView, moved_by: f64, rest: NSRect| {
        let shown = drawn(&window, input);
        let at = drawn(&window, field);
        // SAFETY: AppKit's getter on the main thread.
        let home = unsafe { field.superview() }.is_some_and(|p| p.isDescendantOf(input));
        let moved = (shown.origin.x - rest.origin.x - moved_by).abs() < 0.6;
        if !moved || !inside(at, shown) || home {
            fail(format!(
                "{when}: the input's box is at {shown:?} (rest {rest:?}, moved by {moved_by}), \
                 its field at {at:?}, its pad {}",
                if home { "left in the input" } else { "lifted" }
            ));
        }
    };

    // A native pan on box B's label: during the drag and after it.
    let drag = |from: f64, by: f64, y: f64, during: &dyn Fn(f64)| {
        window.sendEvent(&mouse(&window, NSEventType::LeftMouseDown, from, y));
        pump(30);
        let steps = 12;
        for i in 1..=steps {
            let x = from + by * i as f64 / steps as f64;
            window.sendEvent(&mouse(&window, NSEventType::LeftMouseDragged, x, y));
            pump(16);
        }
        pump(80);
        during(by);
        window.sendEvent(&mouse(&window, NSEventType::LeftMouseUp, from + by, y));
        pump(150);
    };
    let label_y = box_rest.origin.y + 16.0;
    let label_x = box_rest.origin.x + 40.0;
    drag(label_x, 120.0, label_y, &|by| {
        check("during the pan", &field_b, &input_b, by, rest_b);
    });
    check("after the pan", &field_b, &input_b, 120.0, rest_b);
    // The pad is hosted above the moved box now: a second pan takes it
    // along.
    drag(label_x + 120.0, 60.0, label_y, &|by| {
        check(
            "during the second pan",
            &field_b,
            &input_b,
            120.0 + by,
            rest_b,
        );
    });
    check("after the second pan", &field_b, &input_b, 180.0, rest_b);

    // A click where the field shows edits it there, its text and caret
    // (the field editor) in the moved box, after another pan too.
    let now_b = drawn(&window, &input_b);
    click(
        &window,
        now_b.origin.x + now_b.size.width / 2.0,
        now_b.origin.y + now_b.size.height / 2.0,
    );
    let editing = {
        let deadline = Instant::now() + Duration::from_secs(2);
        while field_b.currentEditor().is_none() && Instant::now() < deadline {
            pump(10);
        }
        field_b.currentEditor().is_some()
    };
    if !editing {
        fail("a click where field B shows does not edit it".into());
    } else {
        let responder = window.firstResponder().expect("a focused editor");
        let typed = NSString::from_str("typed");
        // SAFETY: `NSTextInputClient`'s insertion on the field editor, on
        // the main thread, as the keyboard does.
        let _: () = unsafe {
            objc2::msg_send![
                &*responder,
                insertText: &*typed,
                replacementRange: NSRange::new(isize::MAX as usize, 0)
            ]
        };
        pump(50);
        let editor_check = |when: &str, moved_by: f64| {
            check(when, &field_b, &input_b, moved_by, rest_b);
            match field_b.currentEditor() {
                Some(editor) => {
                    let shown = drawn(&window, &input_b);
                    let at = drawn(&window, &editor);
                    if !inside(at, shown) {
                        fail(format!(
                            "{when}: the field editor (text and caret) is at {at:?}, \
                             the box at {shown:?}"
                        ));
                    }
                }
                None => fail(format!("{when}: the pan ended the edit")),
            }
        };
        editor_check("focused, after the pans", 180.0);
        // Pressing the label to pan leaves the field, as a press on any
        // other view does; a click where the field then shows edits it
        // again, its text and caret in the moved box.
        window.sendEvent(&mouse(
            &window,
            NSEventType::LeftMouseDown,
            label_x + 180.0,
            label_y,
        ));
        pump(30);
        window.sendEvent(&mouse(
            &window,
            NSEventType::LeftMouseUp,
            label_x + 180.0,
            label_y,
        ));
        pump(100);
        drag(label_x + 180.0, 80.0, label_y, &|by| {
            check(
                "during the third pan",
                &field_b,
                &input_b,
                180.0 + by,
                rest_b,
            );
        });
        check("after the third pan", &field_b, &input_b, 260.0, rest_b);
        let now_b = drawn(&window, &input_b);
        click(
            &window,
            now_b.origin.x + now_b.size.width / 2.0,
            now_b.origin.y + now_b.size.height / 2.0,
        );
        pump(50);
        editor_check("focused again after the third pan", 260.0);
        if field_b.stringValue().to_string() != "typed" {
            fail(format!(
                "field B's text is {:?}",
                field_b.stringValue().to_string()
            ));
        }
    }

    // Control: the same translation set from code (a batch).
    STEP.store(1, Ordering::SeqCst);
    until("box A's move", || {
        (drawn(&window, &input_a).origin.x - rest_a.origin.x - SET as f64).abs() < 0.6
    });
    pump(50);
    check("set from code", &field_a, &input_a, SET as f64, rest_a);

    window.close();
    let failures = failures.into_inner();
    assert!(
        failures.is_empty(),
        "pan_input failed:\n{}",
        failures.join("\n")
    );
    println!(
        "pan_input: the fields follow a translation a native pan drives and one set from code"
    );
}
