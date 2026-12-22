//! A button that is disabled from its first mount, as a submit button bound
//! to an empty required field is. AppKit has no `AXEnabled` for a view until
//! one is set, and its in-process getters answer `false` either way, so this
//! reads the attribute as a client does: through the accessibility API, from
//! a background thread of the app's own process.

use std::{
    ffi::c_void,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{element::Root, prelude::*};
use nsh_platform_macos::{
    AppOptions, AppView,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSNumber, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};

/// The test sets it to enable the button.
static ENABLED: AtomicBool = AtomicBool::new(false);

#[component]
fn Screen() -> impl IntoElement {
    let enabled = signal(false);
    set_interval(Duration::from_millis(20), move || {
        if ENABLED.load(Ordering::SeqCst) && !enabled.get_untracked() {
            enabled.set(true);
        }
    });
    // No listeners: its first accessibility update is its props', already
    // disabled. (Listeners mount first and would write it enabled before.)
    view().child(
        view()
            .test_id("submit")
            .role(AccessibilityRole::Button)
            .label("Submit")
            .disabled(move || !enabled.get())
            .w(px(80.))
            .h(px(30.)),
    )
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> *const c_void;
    fn AXUIElementCopyElementAtPosition(
        application: *const c_void,
        x: f32,
        y: f32,
        element: *mut *const c_void,
    ) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn CFRelease(object: *const c_void);
}

/// `kAXErrorAPIDisabled`: the process may not use the accessibility API.
const AX_API_DISABLED: i32 = -25211;

/// What a client reads of the element at `point`.
#[derive(Debug, PartialEq)]
enum Read {
    /// The process may not use the accessibility API.
    Unavailable,
    /// The element's label and its `AXEnabled`, `None` when it has none.
    Element(Option<String>, Option<bool>),
}

/// Hit-tests the app at `point` (top-left screen coordinates) and reads the
/// hit element's `AXDescription` and `AXEnabled`.
fn read_at(point: (f32, f32)) -> Read {
    // SAFETY: Core Foundation objects created and released here; the
    // attribute names are NSStrings and the values CFStrings and CFBooleans,
    // toll-free bridged to NSString and NSNumber.
    unsafe {
        let application = AXUIElementCreateApplication(std::process::id() as i32);
        let mut hit = std::ptr::null();
        let error = AXUIElementCopyElementAtPosition(application, point.0, point.1, &mut hit);
        CFRelease(application);
        if error == AX_API_DISABLED {
            return Read::Unavailable;
        }
        assert!(!hit.is_null(), "no element at {point:?} (error {error})");
        let copy = |name: &str| {
            let name = NSString::from_str(name);
            let mut value = std::ptr::null();
            let attribute = Retained::as_ptr(&name).cast();
            let error = AXUIElementCopyAttributeValue(hit, attribute, &mut value);
            (error == 0 && !value.is_null()).then(|| {
                Retained::from_raw(value as *mut nsh_platform_macos::objc2::runtime::AnyObject)
                    .unwrap()
            })
        };
        let label = copy("AXDescription")
            .and_then(|v| v.downcast::<NSString>().ok())
            .map(|s| s.to_string());
        let enabled = copy("AXEnabled")
            .and_then(|v| v.downcast::<NSNumber>().ok())
            .map(|n| n.boolValue());
        CFRelease(hit);
        Read::Element(label, enabled)
    }
}

/// Reads on a background thread, as an in-process client does, while the
/// main thread answers.
fn read_off_main(point: (f32, f32)) -> Read {
    let reader = std::thread::spawn(move || read_at(point));
    run_until("the read", || reader.is_finished());
    reader.join().expect("the read without a panic")
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let application = NSApplication::sharedApplication(mtm);
    // AppKit answers accessibility clients once the application launched.
    application.finishLaunching();
    // SAFETY: ordinary AppKit window, kept alive until the app stops.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(60., 40.), NSSize::new(300., 200.)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let app = AppView::new(
        mtm,
        AppOptions {
            size: (300, 200),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    window.orderFrontRegardless();
    app.load(Root::of::<Screen>().into());
    let root = app.view();
    run_until("the first mount", || find(&root, "submit").is_some());
    let button = find(&root, "submit").unwrap();
    let frame = button.accessibilityFrame();
    let screen_height = window
        .screen()
        .expect("the window's screen")
        .frame()
        .size
        .height;
    let point = (
        (frame.origin.x + frame.size.width / 2.) as f32,
        (screen_height - frame.origin.y - frame.size.height / 2.) as f32,
    );

    let first = read_off_main(point);
    if first == Read::Unavailable {
        // Without the accessibility API (a process the system does not
        // trust), AppKit's getters cannot tell the cases apart.
        println!("accessibility initial disabled: skipped, no accessibility API");
    } else {
        let label = Some("Submit".to_owned());
        assert_eq!(
            first,
            Read::Element(label.clone(), Some(false)),
            "a button disabled from its first mount reports AXEnabled false"
        );
        ENABLED.store(true, Ordering::SeqCst);
        run_until("the button enabled", || button.isAccessibilityEnabled());
        assert_eq!(
            read_off_main(point),
            Read::Element(label, Some(true)),
            "and true once enabled"
        );
        println!("accessibility initial disabled: ok");
    }

    app.stop();
    window.close();
}

/// Runs the main run loop until `done` holds, for at most 5 s.
fn run_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        let soon = NSDate::dateWithTimeIntervalSinceNow(0.02);
        NSRunLoop::currentRunLoop().runUntilDate(&soon);
    }
}

/// The element with accessibility identifier `id` under `view`, through the
/// view tree.
fn find(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|i| i.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|c| find(&c, id))
}
