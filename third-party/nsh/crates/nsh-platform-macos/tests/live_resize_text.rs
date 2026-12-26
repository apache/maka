//! A text made while a window is in a live resize draws once it is placed.
//! During a live resize the mounter holds back the frames of plain and text
//! views (`unplaced`), so a text that the resize itself brings in (a
//! responsive layout crossing its breakpoint) gets its content while its box
//! is still empty. In an app `<Window>`, nothing above its root clips it, so
//! the empty text counts as shown and is drawn at once, which draws nothing
//! (an empty box has no layer): it must draw when its frame is placed.
//!
//! A view made during the drag whose frame is out of sight is placed at
//! once all the same: held back, it would sit at its parent's origin, and
//! what it holds would show there, over the view in that place (a virtual
//! list's new cell over its first row), until the drag ends.
//!
//! A view out of sight whose content overflows into sight follows the drag
//! too: a label on a zero-width anchor shows though its anchor has no area
//! (a plot's axis labels), and so does what a view out of its clipping
//! parent holds within it.
//!
//! AppKit views live on the main thread, so this test runs without
//! libtest's harness, on the process's own.

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::time::{Duration, Instant};

    use nsh_core::{
        element::{Root, desktop},
        prelude::*,
    };
    use nsh_platform_macos::{
        AppOptions, AppView,
        objc2::{MainThreadMarker, Message, msg_send, rc::Retained},
        objc2_app_kit::{NSAccessibility, NSApplication, NSGraphicsContext, NSView, NSWindow},
        objc2_foundation::{NSDate, NSRunLoop, NSSize},
    };

    /// The title the test finds its window by.
    const TITLE: &str = "NSH live resize text";

    /// The width the layout switches at.
    const BREAKPOINT: f32 = 350.0;

    /// Where the view made out of sight goes, below the window's bottom.
    const BELOW: f32 = 1000.0;

    /// A window whose layout adds a text below [`BREAKPOINT`], as a
    /// responsive app does: it is made when the window's width crosses it.
    /// Nothing is removed at the same time, so the text gets a new native
    /// view of its own (an empty box until it is placed), not the one of a
    /// view going away.
    #[component]
    fn Responsive() -> impl IntoElement {
        desktop::window()
            .id("main")
            .title(TITLE)
            .default_size(size(px(400.0), px(300.0)))
            .content(|| {
                let narrow = computed(|| window().width.0 < BREAKPOINT);
                // Clipped, as a scroll view clips its rows: out of sight in
                // it is out of sight, where nothing clips a window's root.
                view()
                    .flex_1()
                    .overflow_hidden()
                    .child(view().test_id("wide").child(text("Wide")))
                    .child(when(
                        move || narrow.get(),
                        || view().test_id("narrow").child(text("Narrow")),
                    ))
                    // Below the window's bottom edge: out of sight.
                    .child(when(
                        move || narrow.get(),
                        || {
                            view()
                                .test_id("below")
                                .absolute()
                                .left(px(0.0))
                                .top(px(BELOW))
                                .w(px(120.0))
                                .h(px(40.0))
                                .child(text("Below"))
                        },
                    ))
            })
    }

    /// The title of the window [`drag_overflowing`] drags.
    const OVERFLOW_TITLE: &str = "NSH live resize overflow";

    /// How far above the window's bottom [`Overflowing`]'s anchors sit.
    const PINNED: f32 = 20.0;

    /// The height of [`Overflowing`]'s anchors and their content.
    const ROW: f32 = 40.0;

    /// Views pinned above the window's bottom edge, out of sight themselves,
    /// each holding a box that overflows it into sight: a zero-width anchor,
    /// the same with a transform (as a plot's axis labels glide), and a
    /// view left of its clipping parent that holds a box within it.
    #[component]
    fn Overflowing() -> impl IntoElement {
        let anchor = |id: &'static str, left: f32, w: f32, inner: f32| {
            view()
                .test_id(id)
                .absolute()
                .left(px(left))
                .bottom(px(PINNED))
                .w(px(w))
                .h(px(ROW))
                .child(
                    view()
                        .absolute()
                        .left(px(inner))
                        .w(px(100.0))
                        .h(px(ROW))
                        .bg(rgb(0xdc2626)),
                )
        };
        desktop::window()
            .id("main")
            .title(OVERFLOW_TITLE)
            .default_size(size(px(400.0), px(300.0)))
            .content(move || {
                view()
                    .flex_1()
                    .overflow_hidden()
                    .child(anchor("zero", 40.0, 0.0, 0.0))
                    .child(anchor("moving", 160.0, 0.0, 0.0).translate_x(px(1.0)))
                    .child(anchor("outside", -30.0, 10.0, 300.0))
            })
    }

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

    /// Whether anything was drawn in `view`: its layer tree's contents,
    /// rendered into a bitmap as they are (nothing is drawn for it).
    fn drawn(view: &NSView) -> bool {
        let bounds = view.bounds();
        if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
            return false;
        }
        let rep = view
            .bitmapImageRepForCachingDisplayInRect(bounds)
            .expect("a bitmap");
        let cx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).expect("a context");
        let layer = view.layer().expect("a layer-backed view");
        layer.renderInContext(&cx.CGContext());
        cx.flushGraphics();
        let len = (rep.bytesPerRow() * rep.pixelsHigh()) as usize;
        // SAFETY: the rep's own buffer, `len` bytes, alive with `rep`.
        unsafe { std::slice::from_raw_parts(rep.bitmapData(), len) }
            .iter()
            .any(|&b| b != 0)
    }

    /// Tells `view` and every view under it that a live resize starts or
    /// ends, as AppKit does for a window's whole hierarchy when the user
    /// drags its edge.
    fn live_resize(view: &NSView, start: bool) {
        // SAFETY: NSView's own live resize notifications, no arguments.
        unsafe {
            if start {
                let _: () = msg_send![view, viewWillStartLiveResize];
            } else {
                let _: () = msg_send![view, viewDidEndLiveResize];
            }
        }
        for child in view.subviews().iter() {
            live_resize(&child, start);
        }
    }

    /// The window is dragged narrower than the breakpoint: the narrow text
    /// is made during the drag, and draws once the drag places it.
    fn drag_across_breakpoint(mtm: MainThreadMarker) {
        let host = AppView::new(mtm, AppOptions::default());
        host.load(Root::of::<Responsive>().into());
        let app = NSApplication::sharedApplication(mtm);
        let shown = || -> Option<Retained<NSWindow>> {
            app.windows()
                .iter()
                .find(|w| w.title().to_string() == TITLE && w.isVisible())
        };
        until("the window's showing", || shown().is_some());
        let window = shown().expect("the window");
        let content = window.contentView().expect("the window's content");
        until("the wide text's mount", || find(&content, "wide").is_some());
        let wide = find(&content, "wide").expect("the wide text");
        until("the wide text's drawing", || drawn(&wide));

        // What AppKit tells the window's views when the user starts
        // dragging its edge, and when they let go.
        live_resize(&content, true);
        window.setContentSize(NSSize::new(300.0, 300.0));
        until("the narrow text's mount", || {
            find(&content, "narrow").is_some()
        });
        let narrow = find(&content, "narrow").expect("the narrow text");
        let below = find(&content, "below").expect("the view out of sight");
        // Placed during the drag, not left empty at its parent's origin.
        let frame = below.frame();
        assert!(
            frame.size.width == 120.0 && frame.size.height == 40.0,
            "the view out of sight is placed during the drag: {frame:?}"
        );
        live_resize(&content, false);
        until("the narrow text's drawing", || drawn(&narrow));

        host.stop();
        window.close();
        println!("live_resize_text: drag: ok");
    }

    /// The window is dragged taller: the views pinned above its bottom
    /// edge follow it during the drag, though none of them can be seen
    /// but for what overflows it.
    fn drag_overflowing(mtm: MainThreadMarker) {
        let host = AppView::new(mtm, AppOptions::default());
        host.load(Root::of::<Overflowing>().into());
        let app = NSApplication::sharedApplication(mtm);
        let shown = || -> Option<Retained<NSWindow>> {
            app.windows()
                .iter()
                .find(|w| w.title().to_string() == OVERFLOW_TITLE && w.isVisible())
        };
        until("the window's showing", || shown().is_some());
        let window = shown().expect("the window");
        let content = window.contentView().expect("the window's content");
        let ids = ["zero", "moving", "outside"];
        until("the anchors' mount", || {
            ids.iter().all(|id| find(&content, id).is_some())
        });
        let top = |height: f64| height - f64::from(PINNED + ROW);
        let placed = |id: &str, height: f64| {
            find(&content, id).is_some_and(|v| v.frame().origin.y == top(height))
        };
        until("the anchors' placing", || {
            ids.iter().all(|id| placed(id, 300.0))
        });

        live_resize(&content, true);
        window.setContentSize(NSSize::new(400.0, 400.0));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let behind: Vec<&str> = ids.into_iter().filter(|id| !placed(id, 400.0)).collect();
            if behind.is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "left behind during the drag: {behind:?}"
            );
            let soon = NSDate::dateWithTimeIntervalSinceNow(0.02);
            NSRunLoop::currentRunLoop().runUntilDate(&soon);
        }
        live_resize(&content, false);

        host.stop();
        window.close();
        println!("live_resize_text: overflow: ok");
    }

    pub(super) fn run() {
        let mtm = MainThreadMarker::new().expect("the main thread");
        NSApplication::sharedApplication(mtm).finishLaunching();
        drag_across_breakpoint(mtm);
        drag_overflowing(mtm);
    }
}
