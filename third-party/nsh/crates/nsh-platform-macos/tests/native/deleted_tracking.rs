//! A view the core deletes is forgotten by the pointer's tables: the views
//! tracked for hover (`hover:` styles, `onMouseEnter`) and the native
//! gesture values, keyed by node id, which the core never updates again
//! after a delete. Rows with all of those are mounted and deleted, and the
//! counts must come back to what they were. The window is ordered in
//! without activating the app.
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use nsh_core::prelude::*;
use nsh_platform_macos as platform;
use platform::{
    objc2::{
        MainThreadMarker, MainThreadOnly, Message,
        rc::{Retained, autoreleasepool},
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};

/// Rows the scene shows at once.
const ROWS: usize = 3;

/// The test sets it for the app to mount the rows, and clears it for the app
/// to delete them.
static SHOW: AtomicBool = AtomicBool::new(false);

/// A row tracked for hover (its style and its listener) with a native
/// gesture value.
fn row(i: usize, scale: AnimatedValue) -> AnyElement {
    view()
        .test_id(&format!("row-{i}"))
        .h(px(24.0))
        .hover(|s| s.bg(rgb(0xe2e8f0)))
        .on_mouse_enter(|_: &MouseEvent| {})
        .pinch_value(&scale)
        .into_element()
}

#[component]
fn Rows() -> impl IntoElement {
    let show = signal(false);
    let scale = animated_value(1.0);
    set_interval(Duration::from_millis(5), move || {
        show.set(SHOW.load(Ordering::SeqCst))
    });
    view().flex_1().child(when(
        move || show.get(),
        move || view().children((0..ROWS).map(|i| row(i, scale))),
    ))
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

/// Runs the main run loop until `done` holds, for at most 5 s.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !autoreleasepool(|_| done()) {
        assert!(Instant::now() < end, "{what}");
        autoreleasepool(|_| {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
        });
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    SHOW.store(false, Ordering::SeqCst);
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(760.0, 260.0), NSSize::new(240.0, 160.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    window.setTitle(&NSString::from_str("NSH deleted tracking"));
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (240, 160),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Rows>()));
    // In front, but neither key nor active: the user's app keeps the focus.
    crate::test_window::show_invisible_interactive(&window);
    let root = app.view();
    // Let the empty scene settle: what it tracks is the baseline. It must
    // hold for a while (each poll is about 5 ms), not for two polls: the
    // scene's first batches may not have come yet.
    let mut baseline = (usize::MAX, usize::MAX);
    let mut steady = 0;
    until("the scene's first batches", || {
        let now = app.input_tracking();
        if now == baseline {
            steady += 1;
        } else {
            baseline = now;
            steady = 0;
        }
        steady >= 10
    });

    SHOW.store(true, Ordering::SeqCst);
    until("the rows' mount", || {
        (0..ROWS).all(|i| find(&root, &format!("row-{i}")).is_some())
    });
    assert_eq!(
        app.input_tracking(),
        (baseline.0 + ROWS, baseline.1 + ROWS),
        "the mounted rows are tracked for hover and for gestures"
    );

    SHOW.store(false, Ordering::SeqCst);
    until("the rows' deletion", || {
        (0..ROWS).all(|i| find(&root, &format!("row-{i}")).is_none())
    });
    let (hovers, gestures) = app.input_tracking();
    assert_eq!(
        (hovers, gestures),
        baseline,
        "deleted rows are still tracked for hover ({hovers}) or gestures ({gestures}) after \
         their deletion"
    );
    println!("deleted_tracking: deleted views are forgotten by hover and gesture tracking");
    app.stop();
    window.close();
}
