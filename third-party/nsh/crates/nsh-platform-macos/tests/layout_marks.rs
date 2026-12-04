//! Which of an app's views AppKit may lay out. AppKit marks a view for
//! layout each time its frame changes size, and the window then walks its
//! whole view tree before the next commit, every frame while views resize
//! (a scrolling table's cells). A view whose subviews are all the app's
//! keeps no such mark: nsh places them itself. One holding a hosted AppKit
//! view keeps it, so AppKit lays that view out. AppKit views live on the
//! main thread, so this test runs without libtest's harness.

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::time::{Duration, Instant};

    use nsh_core::{element::Root, prelude::*};
    use nsh_platform_macos::{
        AppOptions, AppView,
        objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
        objc2_app_kit::{
            NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
        },
        objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
    };

    /// A box holding a text, in a column.
    #[component]
    fn Boxes() -> impl IntoElement {
        view().child(
            view()
                .test_id("box")
                .w(px(120.0))
                .h(px(40.0))
                .child(text("Orders")),
        )
    }

    /// Runs the main run loop until `done` holds, for at most 5 s.
    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "{what} never happened");
            let soon = NSDate::dateWithTimeIntervalSinceNow(0.02);
            NSRunLoop::currentRunLoop().runUntilDate(&soon);
        }
    }

    /// The view with accessibility identifier `id` under `view`.
    fn find(view: &NSView, id: &str) -> Option<Retained<NSView>> {
        if view
            .accessibilityIdentifier()
            .is_some_and(|i| i.to_string() == id)
        {
            return Some(view.retain());
        }
        view.subviews().iter().find_map(|c| find(&c, id))
    }

    pub(super) fn run() {
        let mtm = MainThreadMarker::new().expect("the main thread");
        let _app = NSApplication::sharedApplication(mtm);
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 300.0));
        // SAFETY: a plain titled window, released by the test's end.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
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
                ..AppOptions::default()
            },
        );
        let root = app.view();
        window.setContentView(Some(&root));
        window.orderFrontRegardless();
        app.load(Root::of::<Boxes>().into());
        until("the first mount", || find(&root, "box").is_some());
        let boxed = find(&root, "box").expect("the box");

        // Resized, as nsh resizes it: AppKit marks it, and the mark is not
        // kept.
        boxed.setFrameSize(NSSize::new(160.0, 48.0));
        assert!(
            !boxed.needsLayout(),
            "a view of the app's own kept AppKit's layout mark"
        );
        boxed.setNeedsLayout(true);
        assert!(
            !boxed.needsLayout(),
            "a view of the app's own kept AppKit's layout mark"
        );

        // A hosted AppKit view in it: AppKit lays it out.
        let hosted = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(10.0, 10.0)),
        );
        boxed.addSubview(&hosted);
        boxed.setFrameSize(NSSize::new(170.0, 48.0));
        assert!(
            boxed.needsLayout(),
            "a view holding a hosted view lost its layout mark"
        );

        app.stop();
        window.close();
        println!("layout_marks: ok");
    }
}
