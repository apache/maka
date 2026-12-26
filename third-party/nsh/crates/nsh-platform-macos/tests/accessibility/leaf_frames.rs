//! The screen frames AppKit's accessibility clients read for texts shown as
//! leaf layers (#2066) inside plain views, as in a detail pane beside a list
//! (#4314): each must be where the text is drawn, with every ancestor's
//! offset and the screen's flipped y axis.

use std::sync::atomic::{AtomicU32, Ordering};

use nsh_core::{element::Root, prelude::*};
use nsh_platform_macos::{
    AppOptions, AppView,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSObjectNSAccessibility, NSView,
        NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};

/// The scale the test gives the pane, in percent.
static ZOOM: AtomicU32 = AtomicU32::new(100);

/// The issue's layout, with fixed text heights and a fixed close button so
/// the expected frames need no font metrics.
#[component]
fn Screen() -> impl IntoElement {
    let zoom = signal(1.0);
    set_interval(std::time::Duration::from_millis(20), move || {
        zoom.set(ZOOM.load(Ordering::SeqCst) as f32 / 100.0);
    });
    // No `testID`: a text with one is not a leaf.
    let line = |name: &'static str| text(name).h(px(20.));
    view()
        .absolute()
        .left(px(0.))
        .top(px(0.))
        .w(px(400.))
        .h(px(300.))
        .origin_top_left()
        .scale(move || zoom.get())
        .flex_row()
        .child(view().w(px(120.)).child(line("list")))
        .child(
            view()
                .flex_1()
                .child(
                    view()
                        .flex_row()
                        .p(px(12.))
                        .gap(px(8.))
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.))
                                .child(line("header-title"))
                                .child(line("header-place")),
                        )
                        .child(
                            view()
                                .test_id("close")
                                .label("Close")
                                .on_press(|| {})
                                .w(px(24.))
                                .h(px(24.))
                                .child(text("×")),
                        ),
                )
                .child(
                    view()
                        .p(px(12.))
                        .gap(px(8.))
                        .child(line("body-plain"))
                        .child(
                            view()
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(6.))
                                .bg(rgb(0xeeeeee))
                                .child(line("body-boxed")),
                        ),
                ),
        )
}

/// A rectangle as x, y, width and height, from the pane's top left.
type Frame = (f64, f64, f64, f64);

/// Each element's expected frame in the pane, unscaled.
const EXPECTED: [(&str, Frame); 6] = [
    ("list", (0., 0., 120., 20.)),
    ("header-title", (132., 12., 224., 20.)),
    ("header-place", (132., 32., 224., 20.)),
    ("close", (364., 12., 24., 24.)),
    ("body-plain", (132., 76., 256., 20.)),
    ("body-boxed", (140., 108., 240., 20.)),
];

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let _application = NSApplication::sharedApplication(mtm);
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
    crate::test_window::show_background(&window);
    app.load(Root::of::<Screen>().into());
    let root = app.view();
    until(|| EXPECTED.iter().all(|(id, _)| find(&root, id).is_some()));
    settle();
    println!("leaf frames: backing scale {}", window.backingScaleFactor());
    check(&root, 1.0);

    // A client asking what is under the pointer finds each element.
    for (id, _) in EXPECTED {
        let element = find(&root, id).unwrap_or_else(|| panic!("no {id}"));
        let f = element.accessibilityFrame();
        let center = NSPoint::new(
            f.origin.x + f.size.width / 2.,
            f.origin.y + f.size.height / 2.,
        );
        let hit = window.accessibilityHitTest(center);
        assert!(
            hit.and_then(|h| h.downcast::<NSView>().ok()).as_deref() == Some(&*element),
            "{id} not hit"
        );
    }

    // The window moves: the frames move with it.
    window.setFrameOrigin(NSPoint::new(180., 90.));
    settle();
    check(&root, 1.0);

    for percent in [150, 75, 100] {
        ZOOM.store(percent, Ordering::SeqCst);
        settle();
        check(&root, percent as f64 / 100.);
    }

    app.stop();
    window.close();
    println!("accessibility leaf frames: ok");
}

/// Lets the reactive change and the display pass after it run.
fn settle() {
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.15));
}

/// Checks every element's AXFrame, at the pane's scale `s`, against the
/// root's screen rectangle (origin at the bottom left, unlike the root's).
fn check(root: &NSView, s: f64) {
    let window = root.window().expect("a window");
    let content = window.convertRectToScreen(root.convertRect_toView(root.bounds(), None));
    let mut wrong = Vec::new();
    for (id, (x, y, w, h)) in EXPECTED {
        let element = find(root, id).unwrap_or_else(|| panic!("no {id}"));
        let got = element.accessibilityFrame();
        let got = [got.origin.x, got.origin.y, got.size.width, got.size.height];
        let want = [
            content.origin.x + x * s,
            content.origin.y + content.size.height - (y + h) * s,
            w * s,
            h * s,
        ];
        println!("AXFrame {id} at {s}: {got:?}, expected {want:?}");
        if got.iter().zip(want).any(|(g, w)| (g - w).abs() > 0.01) {
            wrong.push(id);
        }
    }
    assert!(wrong.is_empty(), "wrong frames at scale {s}: {wrong:?}");
}

fn until(mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.02));
    }
}

/// The element with identifier or value `id`, found through
/// `accessibilityChildren` as clients walk the tree.
fn find(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    let value = view
        .accessibilityValue()
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|v| v.to_string());
    if view
        .accessibilityIdentifier()
        .is_some_and(|i| i.to_string() == id)
        || value.as_deref() == Some(id)
    {
        return Some(view.retain());
    }
    view.accessibilityChildren()?
        .iter()
        .filter_map(|c| c.downcast::<NSView>().ok())
        .find_map(|c| find(&c, id))
}
