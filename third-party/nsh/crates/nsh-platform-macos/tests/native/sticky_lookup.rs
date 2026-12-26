//! The scroll items of a batch find a scroll view's sticky cells by node id:
//! sections with sticky headers are mounted (`StickyCells`), scrolled by the
//! core (`ScrollTo`) and resized (`StickyCells` again), and the header of the
//! section at the top stays pinned there each time, with no sticky cell
//! looked up by walking the scroll view's subtree
//! ([`platform::AppView::sticky_cell_walks`]). The window is ordered in
//! without activating the app.
//!
//! `NSH_STICKY_LOOKUP_CHECK_ONLY=1` runs this check alone (`--features dev`).

use std::{
    sync::atomic::{AtomicBool, AtomicI32, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{geometry::point, prelude::*};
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

/// Sections in the scroll view, and rows in each.
const SECTIONS: usize = 6;
const ROWS: usize = 5;
/// A header's height.
const HEADER: f32 = 30.0;

/// The offset the test asks the scroll view for.
static SCROLL_Y: AtomicI32 = AtomicI32::new(0);
/// The test sets it for taller rows: every section, and its header's sticky
/// range, moves.
static TALL: AtomicBool = AtomicBool::new(false);

#[component]
fn Sections() -> impl IntoElement {
    let list = element_ref();
    let tall = signal(false);
    let scrolled = std::cell::Cell::new(0i32);
    set_interval(Duration::from_millis(5), move || {
        tall.set(TALL.load(Ordering::SeqCst));
        let y = SCROLL_Y.load(Ordering::SeqCst);
        if y != scrolled.get() {
            scrolled.set(y);
            list.scroll_to(point(px(0.0), px(y as f32)), false);
        }
    });
    view().size_full().bg(rgb(0xffffff)).child(
        scroll()
            .element_ref(&list)
            .test_id("list")
            .w(px(240.0))
            .h(px(200.0))
            .children((0..SECTIONS).map(move |s| {
                view()
                    .child(
                        view()
                            .test_id(&format!("header-{s}"))
                            .sticky()
                            .top(px(0.0))
                            .h(px(HEADER))
                            .bg(rgb(0xdbeafe)),
                    )
                    .children((0..ROWS).map(move |_| {
                        view()
                            .h(move || px(if tall.get() { 52.0 } else { 40.0 }))
                            .bg(rgb(0xf1f5f9))
                    }))
            })),
    )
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

/// The top edge of `view` in its window (points up).
fn top(view: &NSView) -> Option<f64> {
    // SAFETY: a plain getter of the view tree, on the main thread.
    let parent = unsafe { view.superview() }?;
    let r = parent.convertRect_toView(view.frame(), None);
    Some(r.origin.y + r.size.height)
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

/// Waits until header `section` shows `above` points above the top of the
/// scroll view (pushed out by the next one; 0: pinned at the top).
fn pinned(root: &NSView, section: usize, above: f64, what: &str) {
    let header = format!("header-{section}");
    until(what, || {
        let (Some(list), Some(header)) = (find(root, "list"), find(root, &header)) else {
            return false;
        };
        let (Some(list), Some(header)) = (top(&list), top(&header)) else {
            return false;
        };
        (header - list - above).abs() < 0.5
    });
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    SCROLL_Y.store(0, Ordering::SeqCst);
    TALL.store(false, Ordering::SeqCst);
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(760.0, 260.0), NSSize::new(240.0, 200.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    window.setTitle(&NSString::from_str("NSH sticky lookup"));
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (240, 200),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Sections>()));
    // In front, but neither key nor active: the user's app keeps the focus.
    crate::test_window::show_background(&window);
    let root = app.view();
    // The sections out of sight are not mounted until scrolled to.
    until("the first section's mount", || {
        find(&root, "header-0").is_some()
    });
    pinned(&root, 0, 0.0, "the first header at the top");

    // Section 1 spans 230 to 460: at 300 its header is 70 pt down its
    // section, at the top of the viewport.
    let section = HEADER + ROWS as f32 * 40.0;
    SCROLL_Y.store((section + 70.0) as i32, Ordering::SeqCst);
    pinned(&root, 1, 0.0, "the second header pinned after a scroll");
    // At 450 the third header (at 460) pushes it 20 pt out.
    SCROLL_Y.store(450, Ordering::SeqCst);
    pinned(&root, 1, 20.0, "the second header pushed by the third");

    // Taller rows: section 1 spans 290 to 580 now, and the core sends the
    // new sticky ranges: at 450 its header sticks at the top again.
    TALL.store(true, Ordering::SeqCst);
    pinned(
        &root,
        1,
        0.0,
        "the second header pinned after its section grew",
    );

    let walks = app.sticky_cell_walks();
    assert_eq!(
        walks, 0,
        "the scroll items looked up {walks} sticky cells by walking the scroll view's subtree"
    );
    println!("sticky_lookup: batches find sticky cells by node id and keep them pinned");
    app.stop();
    window.close();
}
