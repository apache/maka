//! `accessibilityActions` through AppKit in an ordinary window: the
//! standard `activate` / `increment` / `decrement` actions and the app's
//! custom actions in VoiceOver's actions rotor.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use nsh_core::{AccessibilityActionDef, AccessibilityRole, element::Root, prelude::*};
use nsh_platform_macos::{
    AppOptions, AppView,
    objc2::{MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained, sel},
    objc2_app_kit::{
        NSAccessibility, NSAccessibilityCustomAction, NSApplication, NSBackingStoreType,
        NSObjectNSAccessibility, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSArray, NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};

static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn record(event: impl Into<String>) {
    EVENTS.lock().unwrap().push(event.into());
}

fn take_events() -> Vec<String> {
    std::mem::take(&mut *EVENTS.lock().unwrap())
}

fn action(name: &str, label: Option<&str>) -> AccessibilityActionDef {
    AccessibilityActionDef {
        name: name.into(),
        label: label.map(Into::into),
    }
}

#[component]
fn Screen() -> impl IntoElement {
    view()
        .flex_1()
        .gap(px(4.0))
        .child(
            view()
                .test_id("mail")
                .accessible(true)
                .role(AccessibilityRole::Group)
                .label("Mail")
                .accessibility_actions(vec![
                    action("archive", Some("Archive")),
                    action("delete", Some("Delete")),
                ])
                .on_accessibility_action(|name: &str| record(format!("custom:{name}")))
                .child(text("Message")),
        )
        .child(
            view()
                .test_id("chart")
                .accessible(true)
                .role(AccessibilityRole::Image)
                .label("Chart")
                .accessibility_actions(vec![action("increment", None), action("decrement", None)])
                .on_accessibility_action(|name: &str| record(format!("step:{name}")))
                .child(text("40")),
        )
        .child(
            view()
                .test_id("run")
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label("Run")
                .accessibility_actions(vec![action("activate", None)])
                .on_accessibility_action(|name: &str| record(format!("activate:{name}")))
                .on_press(|| record("pressed"))
                .child(text("Run")),
        )
        .child(
            view()
                .test_id("tap")
                .accessible(true)
                .label("Tap")
                .accessibility_actions(vec![action("activate", None)])
                .on_accessibility_action(|name: &str| record(format!("activate:{name}")))
                .child(text("Tap")),
        )
        .child(
            view()
                .test_id("plain")
                .accessible(true)
                .label("Plain")
                .on_press(|| record("plain pressed"))
                .child(text("Plain")),
        )
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(
            Instant::now() < deadline,
            "{what} timed out; events: {:?}",
            EVENTS.lock().unwrap()
        );
        pump(10);
    }
}

fn find(view: &NSView, id: &str) -> Retained<NSView> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|identifier| identifier.to_string() == id)
    {
        return view.retain();
    }
    view.subviews()
        .iter()
        .find_map(|child| find_optional(&child, id))
        .unwrap_or_else(|| panic!("missing view {id}"))
}

fn find_optional(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|identifier| identifier.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|child| find_optional(&child, id))
}

fn count(names: &NSArray<NSString>, name: &NSString) -> usize {
    names
        .iter()
        .filter(|existing| existing.isEqualToString(name))
        .count()
}

fn perform_custom(action: &NSAccessibilityCustomAction) -> bool {
    let handler = action.handler();
    assert!(!handler.is_null(), "a block-based custom action");
    // SAFETY: the block AppKit calls for the action, with its signature.
    unsafe { (*handler).call(()).into() }
}

#[allow(deprecated)]
fn advertised(view: &NSView) -> Retained<NSArray<NSString>> {
    view.accessibilityActionNames()
}

fn allowed(view: &NSView, selector: nsh_platform_macos::objc2::runtime::Sel) -> bool {
    // SAFETY: asking the view's own accessibility implementation.
    unsafe { view.isAccessibilitySelectorAllowed(selector) }
}

fn perform_legacy(view: &NSView, action: &NSString) {
    // SAFETY: the view implements NSAccessibility, and the action is one of
    // AppKit's own names.
    unsafe {
        let _: () = msg_send![view, accessibilityPerformAction: action];
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let _application = NSApplication::sharedApplication(mtm);
    // SAFETY: ordinary AppKit window, kept alive until the test ends.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0., 0.), NSSize::new(400., 300.)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let app = AppView::new(
        mtm,
        AppOptions {
            size: (400, 300),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    crate::test_window::show_background(&window);
    app.load(Root::of::<Screen>().into());
    let root = app.view();
    until("actions mounted", || {
        find_optional(&root, "plain").is_some()
    });
    pump(40);
    take_events();

    // 1. A view's other actions are custom actions, named by their labels.
    let mail = find(&root, "mail");
    let actions = mail
        .accessibilityCustomActions()
        .expect("the mail's custom actions");
    assert_eq!(actions.count(), 2);
    let names: Vec<String> = actions
        .iter()
        .map(|action| action.name().to_string())
        .collect();
    assert_eq!(names, ["Archive", "Delete"]);
    assert!(perform_custom(&actions.objectAtIndex(0)));
    until("custom action", || !EVENTS.lock().unwrap().is_empty());
    assert_eq!(take_events(), ["custom:archive"]);
    assert!(perform_custom(&actions.objectAtIndex(1)));
    until("second custom action", || {
        !EVENTS.lock().unwrap().is_empty()
    });
    assert_eq!(take_events(), ["custom:delete"]);

    // 2. `increment` and `decrement` are the element's standard actions,
    //    even when its role (an image) does not suggest them.
    let chart = find(&root, "chart");
    assert!(
        chart
            .accessibilityCustomActions()
            .is_none_or(|actions| actions.is_empty()),
        "standard actions are not custom actions"
    );
    let advertised = advertised(&chart);
    // SAFETY: immutable AppKit action names.
    let (increment, decrement) = unsafe {
        (
            nsh_platform_macos::objc2_app_kit::NSAccessibilityIncrementAction,
            nsh_platform_macos::objc2_app_kit::NSAccessibilityDecrementAction,
        )
    };
    assert_eq!(count(&advertised, increment), 1);
    assert_eq!(count(&advertised, decrement), 1);
    assert!(allowed(&chart, sel!(accessibilityPerformIncrement)));
    assert!(allowed(&chart, sel!(accessibilityPerformDecrement)));
    assert!(chart.accessibilityPerformIncrement());
    until("increment", || !EVENTS.lock().unwrap().is_empty());
    assert_eq!(take_events(), ["step:increment"]);
    assert!(chart.accessibilityPerformDecrement());
    until("decrement", || !EVENTS.lock().unwrap().is_empty());
    assert_eq!(take_events(), ["step:decrement"]);
    perform_legacy(&chart, increment);
    until("legacy increment", || !EVENTS.lock().unwrap().is_empty());
    assert_eq!(take_events(), ["step:increment"]);

    // 3. An `activate` action takes `AXPress`, before a press listener.
    let run = find(&root, "run");
    assert!(allowed(&run, sel!(accessibilityPerformPress)));
    assert!(run.accessibilityPerformPress());
    until("activate action", || !EVENTS.lock().unwrap().is_empty());
    assert_eq!(take_events(), ["activate:activate"]);

    // 4. `activate` alone (no press listener) is performed too.
    let tap = find(&root, "tap");
    assert!(allowed(&tap, sel!(accessibilityPerformPress)));
    assert!(tap.accessibilityPerformPress());
    until("activate without press", || {
        !EVENTS.lock().unwrap().is_empty()
    });
    assert_eq!(take_events(), ["activate:activate"]);

    // 5. A view with only a press listener presses as before.
    let plain = find(&root, "plain");
    assert!(allowed(&plain, sel!(accessibilityPerformPress)));
    assert!(plain.accessibilityPerformPress());
    until("press", || !EVENTS.lock().unwrap().is_empty());
    assert_eq!(take_events(), ["plain pressed"]);

    app.stop();
    window.close();
    println!("accessibility actions: ok");
}
