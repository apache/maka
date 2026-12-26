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

#[path = "support/window.rs"]
#[cfg(target_os = "macos")]
mod test_window;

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

    /// A box holding a text, plus a scroll view whose `NshContainer` holds a
    /// resizable row (and optionally a deeper tree when benchmarking).
    #[component]
    fn Boxes() -> impl IntoElement {
        let bench = std::env::var_os("NSH_LAYOUT_MARKS_BENCH").is_some();
        let mut s = scroll().test_id("scroll").w(px(360.0)).h(px(200.0)).child(
            view()
                .test_id("row")
                .w(px(320.0))
                .h(px(32.0))
                .child(text("Streaming row")),
        );
        if bench {
            // 18-level nested subtree + 200 rows to mirror a long chat / table view.
            let mut deep = view().w(px(200.0)).h(px(20.0)).child(text("Leaf"));
            for _ in 0..18 {
                deep = view().child(deep);
            }
            s = s.child(deep).children((0..200).map(|i| {
                view()
                    .w(px(320.0))
                    .h(px(28.0))
                    .child(text(format!("Row {i}")))
                    .into_element()
            }));
        }
        view()
            .child(
                view()
                    .test_id("box")
                    .w(px(120.0))
                    .h(px(40.0))
                    .child(text("Orders")),
            )
            .child(s)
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
        crate::test_window::show_background(&window);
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

        // A scroll view's `NshContainer` holding only NSH children keeps no
        // layout mark when its child resizes or `setNeedsLayout:` runs.
        until("the scroll mount", || find(&root, "row").is_some());
        let scroll = find(&root, "scroll").expect("the scroll view");
        let container = scroll
            .subviews()
            .iter()
            .find(|v| v.class().name().to_str() == Ok("NshContainer"))
            .expect("the scroll view's NshContainer");
        let row = find(&scroll, "row").expect("the scroll row");
        window.layoutIfNeeded();
        assert!(!container.needsLayout());

        if std::env::var_os("NSH_LAYOUT_MARKS_BENCH").is_some() {
            let mut dirty_hits = 0usize;
            let start = Instant::now();
            for step in 0u32..200 {
                let h = if step % 2 == 0 { 48.0 } else { 32.0 };
                row.setFrameSize(NSSize::new(320.0, h));
                if container.needsLayout() {
                    dirty_hits += 1;
                }
                window.layoutIfNeeded();
            }
            let elapsed_us = start.elapsed().as_micros();
            println!(
                "layout_marks bench: 200 resizes elapsed_us={elapsed_us} \
                 container_needs_layout_hits={dirty_hits}/200"
            );
        }

        row.setFrameSize(NSSize::new(320.0, 64.0));
        assert!(
            !container.needsLayout(),
            "a scroll NshContainer kept AppKit's layout mark after a child resized"
        );
        container.setNeedsLayout(true);
        assert!(
            !container.needsLayout(),
            "a scroll NshContainer without foreign subviews kept AppKit's layout mark"
        );

        // A foreign view hosted inside a child keeps its direct host's layout
        // mark without dirtying the enclosing container.
        let child_foreign = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(20.0, 12.0)),
        );
        row.addSubview(&child_foreign);
        window.layoutIfNeeded();
        row.setFrameSize(NSSize::new(320.0, 72.0));
        assert!(
            row.needsLayout(),
            "a child hosting a foreign view inside NshContainer lost its layout mark"
        );
        assert!(
            !container.needsLayout(),
            "a grandchild foreign view unnecessarily dirtied NshContainer"
        );
        window.layoutIfNeeded();
        assert!(
            !row.needsLayout(),
            "AppKit failed to traverse clean NshContainer to lay out grandchild host"
        );

        // A foreign view directly in `NshContainer`: AppKit lays it out.
        let container_foreign = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(10.0, 10.0)),
        );
        container.addSubview(&container_foreign);
        window.layoutIfNeeded();
        assert!(!container.needsLayout());
        container.setNeedsLayout(true);
        assert!(
            container.needsLayout(),
            "an NshContainer holding a direct foreign view lost its layout mark"
        );
        window.layoutIfNeeded();
        assert!(!container.needsLayout());

        app.stop();
        window.close();
        println!("layout_marks: ok");
    }
}
