//! An accessibility client in the app's own process, reading its windows
//! from a background thread (a hit test of the system-wide `AXUIElement`
//! over them): AppKit runs the views' `NSAccessibility` methods on that
//! thread, while the main thread changes the same views every frame. The
//! answers must come from the main thread's state, without a `RefCell`
//! borrow panic across the Objective-C boundary.

use std::{
    ffi::c_void,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{element::Root, prelude::*};
use nsh_platform_macos::{
    AppOptions, AppView,
    objc2::{MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSArray, NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};

/// The background thread is asked to stop reading.
static STOP: AtomicBool = AtomicBool::new(false);

/// The background thread finished reading.
static DONE: AtomicBool = AtomicBool::new(false);

/// A counter changing every frame beside a fixed, labelled button.
#[component]
fn Screen() -> impl IntoElement {
    let count = signal(0u32);
    set_interval(Duration::from_millis(16), move || {
        count.set(count.get_untracked() + 1)
    });
    view()
        .child(
            view()
                .test_id("ticker")
                .label(move || format!("Tick {}", count.get()))
                .w(move || px(40. + (count.get() % 40) as f32))
                .child(text(move || count.get().to_string())),
        )
        .child(
            view()
                .test_id("close")
                .label("Close")
                .on_press(|| {})
                .w(px(24.))
                .h(px(24.))
                .child(text("×")),
        )
}

/// Views handed to the background thread, as an in-process client holds
/// their elements, and the ticker's middle in the accessibility API's
/// screen coordinates (top-left origin).
struct Elements {
    root: Retained<NSView>,
    ticker: Retained<NSView>,
    close: Retained<NSView>,
    point: (f32, f32),
}

// What the client calls: AppKit answers it in this process, on the
// caller's thread.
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

/// Hit-tests the app at `point` and reads the hit element's role, frame
/// and children through the accessibility API. `None` when the API is
/// not available to this process.
fn hit_test(point: (f32, f32)) -> Option<bool> {
    // SAFETY: Core Foundation objects created and released here; the
    // attribute names are NSStrings, toll-free bridged to CFString.
    unsafe {
        let application = AXUIElementCreateApplication(std::process::id() as i32);
        let mut hit = std::ptr::null();
        let error = AXUIElementCopyElementAtPosition(application, point.0, point.1, &mut hit);
        CFRelease(application);
        if error == AX_API_DISABLED {
            return None;
        }
        if hit.is_null() {
            return Some(false);
        }
        for name in ["AXRole", "AXPosition", "AXSize", "AXChildren", "AXParent"] {
            let name = NSString::from_str(name);
            let mut value = std::ptr::null();
            let attribute = Retained::as_ptr(&name).cast();
            if AXUIElementCopyAttributeValue(hit, attribute, &mut value) == 0 && !value.is_null() {
                CFRelease(value);
            }
        }
        CFRelease(hit);
        Some(true)
    }
}

// SAFETY: the background thread only sends `NSAccessibility` messages to
// these views, as AppKit does for an in-process client, and releases them
// before the main thread closes the window.
unsafe impl Send for Elements {}

/// What the background thread read of the fixed button.
#[derive(Debug, PartialEq)]
struct Read {
    label: Option<String>,
    frame: NSRect,
}

/// What the background thread did: labels it read of the ticker, hit
/// tests that found an element (`None` when the accessibility API is not
/// available to this process), and its reads of the fixed button.
type Reader = (usize, Option<usize>, Vec<Read>);

/// Reads the elements until [`STOP`], as a client on its own thread would.
fn read_off_main(elements: Elements) -> Reader {
    assert!(MainThreadMarker::new().is_none());
    let mut reads = Vec::new();
    let mut ticks = 0;
    let mut hits = 0;
    let mut api = true;
    while !STOP.load(Ordering::SeqCst) {
        if api {
            match hit_test(elements.point) {
                Some(hit) => hits += hit as usize,
                None => api = false,
            }
        }
        // SAFETY: NSAccessibility getters, sent on this thread as AppKit
        // sends an in-process `AXUIElement` request.
        unsafe {
            let _: Option<Retained<NSArray>> = msg_send![&*elements.root, accessibilityChildren];
            let _: NSRect = msg_send![&*elements.ticker, accessibilityFrame];
            let tick: Option<Retained<NSString>> = msg_send![&*elements.ticker, accessibilityLabel];
            if tick.is_some_and(|t| t.to_string().starts_with("Tick ")) {
                ticks += 1;
            }
            let label: Option<Retained<NSString>> = msg_send![&*elements.close, accessibilityLabel];
            let frame: NSRect = msg_send![&*elements.close, accessibilityFrame];
            reads.push(Read {
                label: label.map(|l| l.to_string()),
                frame,
            });
        }
    }
    drop(elements);
    DONE.store(true, Ordering::SeqCst);
    (ticks, api.then_some(hits), reads)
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
            NSRect::new(NSPoint::new(40., 30.), NSSize::new(400., 300.)),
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
    window.orderFrontRegardless();
    app.load(Root::of::<Screen>().into());
    let root = app.view();
    run_until("the first mount", || {
        find(&root, "ticker").is_some() && find(&root, "close").is_some()
    });
    let close = find(&root, "close").unwrap();
    let expected = Read {
        label: close.accessibilityLabel().map(|l| l.to_string()),
        frame: close.accessibilityFrame(),
    };
    assert_eq!(expected.label.as_deref(), Some("Close"));

    let ticker = find(&root, "ticker").unwrap();
    let frame = ticker.accessibilityFrame();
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
    let elements = Elements {
        root: root.retain(),
        ticker,
        close,
        point,
    };
    let reader = std::thread::spawn(move || read_off_main(elements));
    // The main thread keeps changing the ticker while the client reads.
    let end = Instant::now() + Duration::from_secs(1);
    while Instant::now() < end {
        let soon = NSDate::dateWithTimeIntervalSinceNow(0.005);
        NSRunLoop::currentRunLoop().runUntilDate(&soon);
    }
    STOP.store(true, Ordering::SeqCst);
    // Its last request may be waiting for the main queue.
    run_until("the reader's end", || DONE.load(Ordering::SeqCst));
    let (ticks, hits, reads) = reader.join().expect("the reader read without a panic");
    // Without the accessibility API (a process the system does not trust),
    // only AppKit's getters are exercised. With the display asleep a hit
    // test finds nothing.
    assert!(
        hits != Some(0) || crate::display::asleep(),
        "the hit tests found the ticker"
    );

    assert!(ticks > 0, "the reader saw the ticker's label");
    assert!(!reads.is_empty());
    for read in &reads {
        assert_eq!(
            read, &expected,
            "an answer off the main thread is the main thread's"
        );
    }
    println!(
        "accessibility off the main thread: {} reads, {} hit tests",
        reads.len(),
        hits.map_or("no".into(), |h| h.to_string())
    );

    app.stop();
    window.close();
    println!("accessibility other thread: ok");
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
