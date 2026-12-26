//! What an `AppView` draws once it can be seen: text mounted or changed
//! while it could not (out of any window, or hidden) is put off, and drawn
//! when it enters a window or shows again, with nothing else to come (no
//! batch, input or animation). A host app makes the view and puts it in a
//! window itself; an app hides a view of its own with `visibility: hidden`.
//! AppKit views live on the main thread, so this test runs without
//! libtest's harness, on the process's own. Its arguments pick the cases to
//! run (`window`, `unhide`, `invisible`, `scaled`, `animated`, `sharp`,
//! `nested`, `canvas`, `shared`, `shader_effect`, `grown`, `momentum_stop`); none runs all.

#[cfg(target_os = "macos")]
#[path = "support/display.rs"]
mod display;
#[path = "support/window.rs"]
#[cfg(target_os = "macos")]
mod test_window;

#[cfg(target_os = "macos")]
fn main() {
    if display::asleep() {
        println!("draw_on_show: skipped, the display is asleep");
        return;
    }
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        sync::atomic::{AtomicBool, AtomicU8, Ordering},
        time::{Duration, Instant},
    };

    use nsh_core::{element::Root, prelude::*};
    use nsh_platform_macos::{
        AppOptions, AppView,
        objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained, runtime::AnyObject},
        objc2_app_kit::{
            NSAccessibility, NSApplication, NSAutoresizingMaskOptions, NSBackingStoreType, NSEvent,
            NSEventModifierFlags, NSEventType, NSGraphicsContext, NSScreen, NSView, NSWindow,
            NSWindowStyleMask,
        },
        objc2_foundation::{NSDate, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSSize, NSString},
    };
    use objc2_core_graphics::{CGEvent, CGEventField, CGScrollEventUnit};
    use objc2_quartz_core::{CALayer, CATransaction};

    /// The test sets it to change the text.
    static CHANGED: AtomicBool = AtomicBool::new(false);

    /// The test sets it to hide [`Hiding`]'s view, and clears it to show it.
    static INVISIBLE: AtomicBool = AtomicBool::new(false);

    /// Starts the native transform after the test checks deferred text.
    static REVEAL: AtomicBool = AtomicBool::new(false);

    /// Shrinks the scale of [`Sharpened`]'s ancestor after the test checks
    /// the content layer's resolution.
    static SHRINK: AtomicBool = AtomicBool::new(false);

    /// The scales [`NestedSharpened`]'s two ancestors take, in order.
    static NESTED: AtomicU8 = AtomicU8::new(0);

    /// How long [`SHARED_SCALE`]'s move lasts (ms).
    const FLIGHT_MS: f32 = 2400.0;

    /// A tile that opens into a large view as a shared element whose
    /// content scales with its moving bounds (`sharedResize="scale"`), a
    /// caption at the large view's bottom: laid out for the large view,
    /// beyond the moving bounds for most of the move, but scaled into them
    /// all along.
    const SHARED_SCALE: &str = r##"
        import { element, insert, prop } from "nsh:rt";
        import { mount, signal } from "nsh";
        const open = signal(false);
        const card = (large) => {
            const v = element("view");
            prop(v, "testID", large ? "photo" : "tile");
            prop(v, "sharedElement", "photo");
            prop(v, "sharedResize", "scale");
            prop(v, "sharedTransition", { type: "linear", duration: FLIGHT_MS });
            prop(v, "style", {
                position: "absolute", left: 20, top: 20,
                width: large ? 320 : 80, height: large ? 160 : 40,
                justifyContent: "flex-end", backgroundColor: "#2b59c3",
            });
            if (large) {
                const caption = element("text");
                prop(caption, "testID", "caption");
                prop(caption, "style", { height: 24, color: "#ffffff" });
                insert(caption, "Sunrise");
                insert(v, caption);
            }
            return v;
        };
        mount(() => {
            const root = element("view");
            prop(root, "style", { flex: 1 });
            insert(root, () => card(open()));
            setTimeout(() => open.set(true), 600);
            return root;
        });
    "##;

    /// A text, in a view the test finds.
    #[component]
    fn Label() -> impl IntoElement {
        view().test_id("label").child(text("Orders"))
    }

    /// A text the test changes.
    #[component]
    fn Changing() -> impl IntoElement {
        let changed = signal(false);
        set_interval(Duration::from_millis(20), move || {
            if CHANGED.load(Ordering::SeqCst) && !changed.get_untracked() {
                changed.set(true);
            }
        });
        view().test_id("label").child(text(
            move || if changed.get() { "Trades" } else { "Orders" },
        ))
    }

    /// A text the test changes, in a view the test hides with
    /// `visibility: hidden`, and the same text beside it, always shown:
    /// its drawing says when the change was mounted.
    #[component]
    fn Hiding() -> impl IntoElement {
        let (changed, invisible) = (signal(false), signal(false));
        set_interval(Duration::from_millis(20), move || {
            if CHANGED.load(Ordering::SeqCst) != changed.get_untracked() {
                changed.set(CHANGED.load(Ordering::SeqCst));
            }
            if INVISIBLE.load(Ordering::SeqCst) != invisible.get_untracked() {
                invisible.set(INVISIBLE.load(Ordering::SeqCst));
            }
        });
        let words = move || if changed.get() { "Trades" } else { "Orders" };
        view()
            .child(
                view()
                    .test_id("page")
                    .style_when(move || invisible.get(), |s| s.invisible())
                    .child(view().test_id("label").child(text(words))),
            )
            .child(view().test_id("beside").child(text(words)))
    }

    #[component]
    fn Scaled() -> impl IntoElement {
        view().flex_1().overflow_hidden().child(
            view()
                .w(px(500.0))
                .h(px(250.0))
                .origin_top_left()
                .scale(0.8)
                .children(
                    [
                        (20.0, "inside", "Inside"),
                        (420.0, "outside", "Outside"),
                        (520.0, "clipped", "Clipped"),
                    ]
                    .map(|(x, id, label)| {
                        nsh_base::button()
                            .absolute()
                            .left(px(x))
                            .top(px(40.0))
                            .w(px(80.0))
                            .h(px(24.0))
                            .bg(|| nsh_base::theme().primary)
                            .text_color(|| nsh_base::theme().primary_foreground)
                            .child(text(label).test_id(id))
                    }),
                ),
        )
    }

    #[component]
    fn Animated() -> impl IntoElement {
        let x = animated_value(0.0);
        let reveal = stored(Animation::timing(
            &x,
            -100.0,
            Timing::new(400.0, Easing::Linear),
        ));
        set_interval(Duration::from_millis(20), move || {
            if REVEAL.swap(false, Ordering::SeqCst) {
                reveal.with(|animation| animation.start());
            }
        });
        view()
            .flex_1()
            .overflow_hidden()
            .child(
                view()
                    .absolute()
                    .left(px(420.0))
                    .top(px(40.0))
                    .w(px(80.0))
                    .h(px(24.0))
                    .bind_translate_x(&x)
                    .child(text("Ancestor").test_id("ancestor")),
            )
            .child(
                text("Target")
                    .test_id("target")
                    .absolute()
                    .left(px(420.0))
                    .top(px(80.0))
                    .w(px(80.0))
                    .h(px(24.0))
                    .bind_translate_x(&x),
            )
            .child(
                text("Clipped")
                    .test_id("clipped")
                    .absolute()
                    .left(px(620.0))
                    .top(px(120.0))
                    .w(px(80.0))
                    .h(px(24.0))
                    .bind_translate_x(&x),
            )
    }

    /// A text inside an ancestor whose scale the test changes.
    #[component]
    fn Sharpened() -> impl IntoElement {
        let zoom = signal(2.0);
        set_interval(Duration::from_millis(20), move || {
            let next: f32 = if SHRINK.load(Ordering::SeqCst) {
                0.5
            } else {
                2.0
            };
            if zoom.get_untracked() != next {
                zoom.set(next);
            }
        });
        view().flex_1().overflow_hidden().child(
            view()
                .w(px(200.0))
                .h(px(120.0))
                .origin_top_left()
                .scale(move || zoom.get())
                .child(
                    text("Sharp")
                        .test_id("sharp")
                        .absolute()
                        .left(px(20.0))
                        .top(px(20.0))
                        .w(px(120.0))
                        .h(px(24.0)),
                ),
        )
    }

    /// A text under two scaled ancestors, each the test changes: the
    /// outer moves within one density step while the inner crosses one,
    /// and the inner moves after the outer shrank its subtree.
    #[component]
    fn NestedSharpened() -> impl IntoElement {
        let outer = signal(2.0);
        let inner = signal(2.0);
        set_interval(Duration::from_millis(20), move || {
            let (o, i): (f32, f32) = match NESTED.load(Ordering::SeqCst) {
                0 => (2.0, 2.0),
                1 => (1.0, 2.0),
                2 => (1.0, 4.6),
                _ => (1.09, 4.6),
            };
            if outer.get_untracked() != o {
                outer.set(o);
            }
            if inner.get_untracked() != i {
                inner.set(i);
            }
        });
        view().flex_1().overflow_hidden().child(
            view()
                .w(px(200.0))
                .h(px(120.0))
                .origin_top_left()
                .scale(move || outer.get())
                .child(
                    view()
                        .w(px(100.0))
                        .h(px(60.0))
                        .origin_top_left()
                        .scale(move || inner.get())
                        .child(
                            text("Nested")
                                .test_id("nested")
                                .absolute()
                                .left(px(20.0))
                                .top(px(20.0))
                                .w(px(120.0))
                                .h(px(24.0)),
                        ),
                ),
        )
    }

    /// A static column of texts, taller than the view it first mounts in:
    /// nothing in it changes once mounted (no timer, no animation).
    #[component]
    fn Column() -> impl IntoElement {
        view().children((0..15).map(|i| {
            text(format!("Row {i}"))
                .test_id(&format!("row-{i}"))
                .h(px(28.0))
        }))
    }

    /// Runs the main run loop until `done` holds, for at most 5 s.
    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "{what} never happened");
            spin(0.02);
        }
    }

    /// Runs the main run loop for `seconds`.
    fn spin(seconds: f64) {
        let soon = NSDate::dateWithTimeIntervalSinceNow(seconds);
        NSRunLoop::currentRunLoop().runUntilDate(&soon);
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

    /// What clients read of the text in `view`: its value (reading through
    /// `accessibilityChildren` so plain text leaf layers are reached alongside
    /// child views).
    fn value(view: &NSView) -> Option<String> {
        view.accessibilityChildren()?
            .firstObject()?
            .downcast::<NSView>()
            .ok()?
            .accessibilityValue()
            .and_then(|o: Retained<AnyObject>| o.downcast::<NSString>().ok())
            .map(|s| s.to_string())
    }

    /// The pixels Core Animation holds for `view`: its layer tree's
    /// contents, rendered into a bitmap as they are (nothing is drawn
    /// for it). Transparent where nothing was drawn.
    fn picture(view: &NSView) -> Vec<u8> {
        let rep = view
            .bitmapImageRepForCachingDisplayInRect(view.bounds())
            .expect("a bitmap");
        let cx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).expect("a context");
        let layer = view.layer().expect("a layer-backed view");
        layer.renderInContext(&cx.CGContext());
        cx.flushGraphics();
        let len = (rep.bytesPerRow() * rep.pixelsHigh()) as usize;
        // SAFETY: the rep's own buffer, `len` bytes, alive with `rep`.
        unsafe { std::slice::from_raw_parts(rep.bitmapData(), len) }.to_vec()
    }

    /// Whether anything was drawn in `view`.
    fn drawn(view: &NSView) -> bool {
        picture(view).iter().any(|&b| b != 0)
    }

    /// The density of `view`'s content layer: the pixels it draws per
    /// point, which must follow a scaled ancestor.
    fn content_scale(view: &NSView) -> Option<f64> {
        let layer = view.layer()?;
        let sublayers = unsafe { layer.sublayers() }?;
        sublayers
            .iter()
            .filter(|layer| layer.delegate().is_some())
            .map(|layer| layer.contentsScale())
            .reduce(f64::max)
    }

    fn window(mtm: MainThreadMarker) -> Retained<NSWindow> {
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
        window
    }

    fn app_view(mtm: MainThreadMarker) -> std::rc::Rc<AppView> {
        AppView::new(
            mtm,
            AppOptions {
                size: (400, 300),
                ..AppOptions::default()
            },
        )
    }

    /// The view is made and its app mounted out of any window, as a host
    /// app may; then it enters one.
    fn window_entry(mtm: MainThreadMarker) {
        let app = app_view(mtm);
        app.load(Root::of::<Label>().into());
        let root = app.view();
        until("the first mount", || {
            find(&root, "label").is_some_and(|l| value(&l).as_deref() == Some("Orders"))
        });
        let label = find(&root, "label").expect("the label");
        spin(0.2);
        assert!(!drawn(&label), "the text was drawn out of any window");

        let window = window(mtm);
        window.setContentView(Some(&root));
        crate::test_window::show_invisible(&window);
        until("the text's drawing", || drawn(&label));

        app.stop();
        window.close();
        println!("draw_on_show: window: ok");
    }

    /// The text changes while the view is hidden, as a host app hides a
    /// view scrolled out of sight; then it shows again.
    fn unhide(mtm: MainThreadMarker) {
        let window = window(mtm);
        let app = app_view(mtm);
        let root = app.view();
        window.setContentView(Some(&root));
        crate::test_window::show_invisible(&window);
        app.load(Root::of::<Changing>().into());
        until("the first mount", || {
            find(&root, "label").is_some_and(|l| value(&l).as_deref() == Some("Orders"))
        });
        let label = find(&root, "label").expect("the label");
        until("the first text's drawing", || drawn(&label));
        spin(0.2);
        let before = picture(&label);

        root.setHidden(true);
        CHANGED.store(true, Ordering::SeqCst);
        until("the change", || value(&label).as_deref() == Some("Trades"));
        spin(0.2);
        assert!(
            !drawn(&label),
            "stale hidden text drops its old picture and does not draw while hidden"
        );

        root.setHidden(false);
        until("the new text's drawing", || {
            drawn(&label) && picture(&label) != before
        });

        app.stop();
        window.close();
        println!("draw_on_show: unhide: ok");
    }

    /// The app hides a view with `visibility: hidden`: its `NSView` is
    /// hidden with its frame kept, a text changed under it is not drawn,
    /// and it is drawn once the view shows again.
    fn invisible(mtm: MainThreadMarker) {
        CHANGED.store(false, Ordering::SeqCst);
        INVISIBLE.store(false, Ordering::SeqCst);
        let window = window(mtm);
        let app = app_view(mtm);
        let root = app.view();
        window.setContentView(Some(&root));
        crate::test_window::show_invisible(&window);
        app.load(Root::of::<Hiding>().into());
        until("the first mount", || {
            find(&root, "label").is_some() && find(&root, "beside").is_some()
        });
        let (page, label, beside) = (
            find(&root, "page").expect("the page"),
            find(&root, "label").expect("the label"),
            find(&root, "beside").expect("the text beside"),
        );
        until("the first texts' drawing", || {
            drawn(&label) && drawn(&beside)
        });
        spin(0.2);
        let (before, beside_before, frame) = (picture(&label), picture(&beside), page.frame());

        INVISIBLE.store(true, Ordering::SeqCst);
        until("the view hidden", || page.isHidden());
        assert_eq!(page.frame(), frame, "the hidden view lost its frame");
        CHANGED.store(true, Ordering::SeqCst);
        // The text beside, always shown, draws the change once it is mounted.
        until("the change", || picture(&beside) != beside_before);
        spin(0.2);
        assert!(
            !drawn(&label),
            "stale hidden text drops its old picture and does not draw while hidden"
        );

        INVISIBLE.store(false, Ordering::SeqCst);
        until("the view shown", || !page.isHidden());
        until("the new text's drawing", || {
            drawn(&label) && picture(&label) != before
        });

        app.stop();
        window.close();
        println!("draw_on_show: invisible: ok");
    }

    /// Ordinary window composition, not cacheDisplayInRect (which forces
    /// drawing and can conceal deferred text). The fully clipped control
    /// must keep its text deferred.
    fn scaled_window(mtm: MainThreadMarker) {
        let window = window(mtm);
        window.setContentSize(NSSize::new(400.0, 200.0));
        window.setTitle(&NSString::from_str("Scaled visibility"));
        window.center();
        let app = AppView::new(
            mtm,
            AppOptions {
                size: (400, 200),
                ..AppOptions::default()
            },
        );
        let root = app.view();
        window.setContentView(Some(&root));
        crate::test_window::show_invisible(&window);
        app.load(Root::of::<Scaled>().into());
        until("the scaled mount", || find(&root, "clipped").is_some());
        let inside = find(&root, "inside").unwrap();
        let outside = find(&root, "outside").unwrap();
        let clipped = find(&root, "clipped").unwrap();
        until("the inside text", || drawn(&inside));
        until("the outside text", || drawn(&outside));
        assert!(!drawn(&clipped), "fully clipped text was drawn");
        app.stop();
        window.close();
        println!("draw_on_show: scaled: ok");
    }

    /// A text under a scaled ancestor draws at the ancestor's resolution:
    /// its content layer must not stretch the bitmap the window's backing
    /// scale gave it. Shrinking the ancestor puts the density back.
    fn sharp_scaled_window(mtm: MainThreadMarker) {
        let window = window(mtm);
        window.setContentSize(NSSize::new(400.0, 200.0));
        let app = AppView::new(
            mtm,
            AppOptions {
                size: (400, 200),
                ..AppOptions::default()
            },
        );
        let root = app.view();
        window.setContentView(Some(&root));
        crate::test_window::show_invisible(&window);
        app.load(Root::of::<Sharpened>().into());
        until("the sharpened mount", || find(&root, "sharp").is_some());
        let text = find(&root, "sharp").unwrap();
        until("the sharp text", || drawn(&text));

        let backing = window.backingScaleFactor();
        let scale = content_scale(&text).expect("a content layer");
        assert!(
            scale >= backing * 2.0,
            "content drawn at {scale}, below {backing} x 2"
        );
        assert!(
            scale <= backing * 2.5,
            "content drawn at {scale}, above {backing} x 2.5"
        );

        SHRINK.store(true, Ordering::SeqCst);
        until("the unzoomed text", || {
            content_scale(&text).is_some_and(|scale| scale <= backing * 1.001)
        });
        app.stop();
        window.close();
        println!("draw_on_show: sharp: ok");
    }

    /// Two scaled ancestors: the outer's step does not describe the inner
    /// text's density, and an inner change after the outer shrank must not
    /// trust the mark the shrink replaced.
    fn nested_scaled_window(mtm: MainThreadMarker) {
        let window = window(mtm);
        window.setContentSize(NSSize::new(400.0, 200.0));
        let app = AppView::new(
            mtm,
            AppOptions {
                size: (400, 200),
                ..AppOptions::default()
            },
        );
        let root = app.view();
        window.setContentView(Some(&root));
        crate::test_window::show_invisible(&window);
        app.load(Root::of::<NestedSharpened>().into());
        until("the nested mount", || find(&root, "nested").is_some());
        let text = find(&root, "nested").unwrap();
        until("the nested text", || drawn(&text));

        let backing = window.backingScaleFactor();
        let density = |what: &str, step: f64| {
            until(what, || {
                content_scale(&text).is_some_and(|s| (s / (backing * step) - 1.0).abs() < 1e-6)
            });
        };
        // The density steps `raster_zoom` picks for the effective scales
        // 4, 2, 4.6 and 5.014.
        density("the initial nested density", 1.25_f64.powi(7));
        NESTED.store(1, Ordering::SeqCst);
        density("the outer shrink's density", 1.25_f64.powi(4));
        NESTED.store(2, Ordering::SeqCst);
        density("the inner growth's density", 1.25_f64.powi(7));
        // The outer keeps its own density step (1.0 -> 1.09 is below
        // 1.25x), while the text's effective scale 4.6 -> 5.014 steps.
        NESTED.store(3, Ordering::SeqCst);
        density("the inner crossing's density", 1.25_f64.powi(8));

        app.stop();
        window.close();
        println!("draw_on_show: nested: ok");
    }

    /// A native transform must reveal deferred text on itself and below
    /// it, without a layout change or a drawing-forcing screenshot.
    fn animated_window(mtm: MainThreadMarker) {
        let window = window(mtm);
        let app = app_view(mtm);
        let root = app.view();
        window.setContentView(Some(&root));
        crate::test_window::show_invisible(&window);
        app.load(Root::of::<Animated>().into());
        until("the animated mount", || find(&root, "clipped").is_some());
        spin(0.2);
        let ancestor = find(&root, "ancestor").unwrap();
        let target = find(&root, "target").unwrap();
        let clipped = find(&root, "clipped").unwrap();
        assert!(!drawn(&ancestor), "ancestor text drew before it showed");
        assert!(!drawn(&target), "target text drew before it showed");
        REVEAL.store(true, Ordering::SeqCst);
        until("the ancestor's revealed text", || drawn(&ancestor));
        until("the target's revealed text", || drawn(&target));
        spin(0.5);
        assert!(!drawn(&clipped), "fully clipped text was drawn");
        app.stop();
        window.close();
        println!("draw_on_show: animated: ok");
    }

    pub(super) fn run() {
        let mtm = MainThreadMarker::new().expect("the main thread");
        let _app = NSApplication::sharedApplication(mtm);
        let cases: Vec<String> = std::env::args().skip(1).collect();
        let runs = |case: &str| cases.is_empty() || cases.iter().any(|c| c == case);
        if runs("window") {
            window_entry(mtm);
        }
        if runs("unhide") {
            unhide(mtm);
        }
        if runs("invisible") {
            invisible(mtm);
        }
        if runs("scaled") {
            scaled_window(mtm);
        }
        if runs("animated") {
            animated_window(mtm);
        }
        if runs("sharp") {
            sharp_scaled_window(mtm);
        }
        if runs("nested") {
            nested_scaled_window(mtm);
        }
        if runs("canvas") {
            canvas_window(mtm);
        }
        #[cfg(feature = "shader")]
        if runs("shader_effect") {
            shader_effect_window(mtm);
        }
        if runs("shared") {
            shared_scale_window(mtm);
        }
        if runs("grown") {
            grown(mtm);
        }
        if runs("momentum_stop") {
            momentum_stop_window(mtm);
        }
    }

    /// A scroll list with offscreen deferred rows and a hosted input below it.
    #[component]
    fn MomentumStop() -> impl IntoElement {
        view()
            .flex_1()
            .child(
                scroll()
                    .test_id("scroll")
                    .w(px(360.0))
                    .h(px(200.0))
                    .child(view().children((0..40).map(|i| {
                        text(format!("Row {i}"))
                            .test_id(&format!("row-{i}"))
                            .h(px(40.0))
                            .into_element()
                    }))),
            )
            .child(
                nsh_base::input()
                    .test_id("hosted-input")
                    .w(px(360.0))
                    .h(px(36.0))
                    .default_value("Hello"),
            )
    }

    /// Content layer of `view` (the delegated layer Core Animation paints text into).
    fn content_layer(view: &NSView) -> Option<Retained<CALayer>> {
        let layer = view.layer()?;
        // SAFETY: `sublayers` returns an immutable array of owned sublayers on the main thread.
        let sublayers = unsafe { layer.sublayers() }?;
        sublayers
            .iter()
            .find(|l| l.delegate().is_some())
            .map(|l| l.retain())
    }

    /// Whether `view`'s content layer already holds a painted backing store.
    fn has_painted_contents(view: &NSView) -> bool {
        content_layer(view).is_some_and(|layer| {
            // SAFETY: reading `contents` on the main thread only checks non-null.
            unsafe { layer.contents() }.is_some()
        })
    }

    /// Visual vertical scroll offset of `scroll_view` (committed bounds origin
    /// minus the transient `sublayerTransform` shift).
    fn scroll_offset_y(scroll_view: &NSView) -> f64 {
        let container = scroll_view
            .subviews()
            .firstObject()
            .expect("scroll container subview");
        let bounds_y = container.bounds().origin.y;
        let shift_y = container.layer().map_or(0.0, |l| l.sublayerTransform().m42);
        bounds_y - shift_y
    }

    /// A trackpad wheel event positioned at `(x, y)` in window coordinates (AppKit y-up).
    fn wheel_event(
        window: &NSWindow,
        at: (f64, f64),
        dy: i32,
        phase: i64,
        momentum: i64,
        ts: f64,
    ) -> Retained<NSEvent> {
        let event =
            CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, -dy, 0, 0).unwrap();
        let main_height = NSScreen::screens(MainThreadMarker::from(window))
            .firstObject()
            .map_or(0.0, |s| s.frame().size.height);
        CGEvent::set_location(
            Some(&event),
            objc2_core_foundation::CGPoint::new(at.0, main_height - at.1),
        );
        if phase != 0 {
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::ScrollWheelEventScrollPhase,
                phase,
            );
        }
        if momentum != 0 {
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::ScrollWheelEventMomentumPhase,
                momentum,
            );
        }
        CGEvent::set_timestamp(Some(&event), (ts * 1e9) as u64);
        NSEvent::eventWithCGEvent(&event).unwrap()
    }

    fn mouse_event(
        window: &NSWindow,
        kind: NSEventType,
        at: NSPoint,
        ts: f64,
    ) -> Retained<NSEvent> {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            at,
            NSEventModifierFlags::empty(),
            ts,
            window.windowNumber(),
            None,
            1,
            1,
            1.0,
        )
        .unwrap()
    }

    /// Stopping an in-flight momentum fling mid-frame via `mouseDown:` (both on
    /// `ViewObj::pointer` and on a hosted `Input`) or via embedded scroll
    /// forwarding (`forwards_scroll`) must run `revisit_if_moved` in the same
    /// Core Animation commit so newly revealed deferred rows draw immediately
    /// with zero blank frame.
    fn momentum_stop_window(mtm: MainThreadMarker) {
        #[derive(Clone, Copy)]
        enum StopTrigger {
            Pointer,
            HostedPress,
            EmbeddedForwardsScroll,
        }

        let run_case = |trigger: StopTrigger, label: &str| {
            let window = window(mtm);
            let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(360.0, 260.0));
            window.setContentSize(bounds.size);
            let app = AppView::new(
                mtm,
                AppOptions {
                    size: (360, 260),
                    ..AppOptions::default()
                },
            );
            let root = app.view();
            if matches!(trigger, StopTrigger::EmbeddedForwardsScroll) {
                // Embed AppView inside a host view so `forwards_scroll` treats it as embedded.
                let host = NSView::initWithFrame(NSView::alloc(mtm), bounds);
                root.setFrame(bounds);
                host.addSubview(&root);
                window.setContentView(Some(&host));
            } else {
                window.setContentView(Some(&root));
            }
            crate::test_window::show_invisible(&window);
            app.load(Root::of::<MomentumStop>().into());
            until("scroll mount", || find(&root, "scroll").is_some());
            until("row-0 mount", || find(&root, "row-0").is_some());
            until("row-9 mount", || find(&root, "row-9").is_some());
            until("hosted-input mount", || {
                find(&root, "hosted-input").is_some()
            });
            let scroll_view = find(&root, "scroll").expect("scroll view");
            let row0 = find(&root, "row-0").expect("row 0");
            until("initial visible row", || drawn(&row0));
            spin(0.15);

            // Rows below the 200 pt viewport must start deferred (unpainted).
            for i in 6..10 {
                let row = find(&root, &format!("row-{i}")).expect("offscreen row");
                assert!(
                    !has_painted_contents(&row),
                    "{label}: row-{i} must start deferred without painted contents"
                );
            }

            // Pick NSH's root view over the scroll area (y_flipped=100 -> y_appkit=160).
            let scroll_pt = (180.0, 160.0);
            let content = window.contentView().expect("content view");
            let hit_at = |pt: NSPoint| -> Retained<NSView> {
                // SAFETY: superview point for hitTest:.
                let outer = unsafe { content.superview() };
                let p = outer.map_or(pt, |o| o.convertPoint_fromView(pt, None));
                content.hitTest(p).expect("hit view")
            };
            let nsh_root = hit_at(NSPoint::new(scroll_pt.0, scroll_pt.1));

            // Start a trackpad flick whose gesture timestamps lie just in the
            // past so `momentum_begin` anchors `start = now(surface)` rather
            // than in the future; 5 x 12 pt = 60 pt at 1.0 pt/ms, then 35 ms
            // of coast adds ~34 pt (~94 pt total, squarely revealing row-6).
            let mut ts = NSProcessInfo::processInfo().systemUptime() - 0.120;
            nsh_root.scrollWheel(&wheel_event(&window, scroll_pt, 0, 1, 0, ts));
            for _ in 0..5 {
                ts += 0.012;
                nsh_root.scrollWheel(&wheel_event(&window, scroll_pt, 12, 2, 0, ts));
            }
            ts += 0.012;
            nsh_root.scrollWheel(&wheel_event(&window, scroll_pt, 0, 4, 0, ts));
            ts += 0.012;
            nsh_root.scrollWheel(&wheel_event(&window, scroll_pt, 10, 0, 1, ts));

            // Let real time elapse while Phase::Coast is active with no display-link
            // tick in between, so momentum_end sees t > 0 and advances past the
            // 60 pt gesture settle into coasting motion.
            std::thread::sleep(Duration::from_millis(35));
            let offset_before = scroll_offset_y(&scroll_view);

            let click_ts = NSProcessInfo::processInfo().systemUptime();
            match trigger {
                StopTrigger::Pointer => {
                    let pt = NSPoint::new(scroll_pt.0, scroll_pt.1);
                    nsh_root.mouseDown(&mouse_event(
                        &window,
                        NSEventType::LeftMouseDown,
                        pt,
                        click_ts,
                    ));
                }
                StopTrigger::HostedPress => {
                    // Click the hosted Input (y_flipped=218 -> y_appkit=42). Pre-queue
                    // LeftMouseUp so AppKit's modal editor tracking returns immediately
                    // without pumping extra frames.
                    let input_view = find(&root, "hosted-input").expect("hosted input");
                    let pt = input_view.convertPoint_toView(NSPoint::new(40.0, 18.0), None);
                    let target = hit_at(pt);
                    assert!(
                        target != nsh_root && target.isDescendantOf(&input_view),
                        "{label}: click point must hit a hosted AppKit subview under hosted-input"
                    );
                    let app_ns = NSApplication::sharedApplication(mtm);
                    app_ns.postEvent_atStart(
                        &mouse_event(&window, NSEventType::LeftMouseUp, pt, click_ts + 0.001),
                        false,
                    );
                    window.sendEvent(&mouse_event(
                        &window,
                        NSEventType::LeftMouseDown,
                        pt,
                        click_ts,
                    ));
                }
                StopTrigger::EmbeddedForwardsScroll => {
                    // Begin a new scroll gesture over the non-scrollable strip below
                    // hosted-input (y_flipped=248 -> y_appkit=12) so `forwards_scroll`
                    // stops momentum and forwards the event to the host superview.
                    let non_scroll_pt = (180.0, 12.0);
                    nsh_root.scrollWheel(&wheel_event(&window, non_scroll_pt, 0, 1, 0, click_ts));
                }
            }

            // Flush the exact Core Animation commit for that input event
            // without running any subsequent display-link frame.
            CATransaction::flush();

            let offset_after = scroll_offset_y(&scroll_view);
            assert!(
                offset_after > offset_before + 75.0,
                "{label}: stopping coasting momentum must advance past the 60 pt gesture settle via t > 0 coast (before={offset_before}, after={offset_after})"
            );

            // Pick a previously offscreen row (6..=9) now fully inside [offset_after, offset_after + 200].
            let check_idx = (6..10)
                .find(|&i| {
                    let top = (i * 40) as f64;
                    top >= offset_after && top + 40.0 <= offset_after + 200.0
                })
                .unwrap_or_else(|| {
                    panic!(
                        "{label}: expected a mounted deferred row in 6..10 inside viewport {offset_after}..{}",
                        offset_after + 200.0
                    )
                });
            let revealed = find(&root, &format!("row-{check_idx}")).expect("revealed row");
            assert!(
                has_painted_contents(&revealed),
                "{label}: row-{check_idx} revealed by momentum stop must paint in the same CA commit (offset={offset_after})"
            );

            app.stop();
            window.close();
        };

        run_case(StopTrigger::Pointer, "pointer");
        run_case(StopTrigger::HostedPress, "hosted_press");
        run_case(
            StopTrigger::EmbeddedForwardsScroll,
            "embedded_forwards_scroll",
        );
        println!("draw_on_show: momentum_stop: ok");
    }

    /// A host grows the view after the first mount (a row sized to a
    /// placeholder, then to the app's height): the texts below the first
    /// size, put off then, are drawn once the view is tall enough to show
    /// them, though the larger size changes no layout and the app sends
    /// nothing more.
    fn grown(mtm: MainThreadMarker) {
        let window = window(mtm);
        window.setContentSize(NSSize::new(360.0, 460.0));
        crate::test_window::show_invisible(&window);
        let content = window.contentView().expect("a content view");
        let container = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(360.0, 120.0)),
        );
        content.addSubview(&container);
        let app = AppView::new(
            mtm,
            AppOptions {
                size: (360, 120),
                ..AppOptions::default()
            },
        );
        let root = app.view();
        root.setFrame(container.bounds());
        root.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        container.addSubview(&root);
        app.load(Root::of::<Column>().into());
        until("the first mount", || find(&root, "row-14").is_some());
        let (first, last) = (
            find(&root, "row-0").expect("the first row"),
            find(&root, "row-14").expect("the last row"),
        );
        until("the first row's drawing", || drawn(&first));
        spin(0.3);
        assert!(!drawn(&last), "a row out of sight was drawn");

        container.setFrameSize(NSSize::new(360.0, 440.0));
        until("the last row's drawing", || drawn(&last));

        app.stop();
        window.close();
        println!("draw_on_show: grown: ok");
    }

    /// A text laid out beyond a shared element's moving bounds, but scaled
    /// into them, is drawn from the start of the move: what shows of the
    /// element's content is read through its scale, not against the
    /// unscaled bounds.
    fn shared_scale_window(mtm: MainThreadMarker) {
        let window = window(mtm);
        let app = app_view(mtm);
        let root = app.view();
        window.setContentView(Some(&root));
        crate::test_window::show_invisible(&window);
        let code = SHARED_SCALE.replace("FLIGHT_MS", &FLIGHT_MS.to_string());
        app.load(nsh_platform_macos::Bundle::source(code).into());
        until("the tile's mount", || find(&root, "tile").is_some());
        until("the large view's mount", || {
            find(&root, "caption").is_some()
        });
        let opened = Instant::now();
        let caption = find(&root, "caption").unwrap();
        // The caption, at 136..160 of the 160 points the content is laid
        // out for, is in the moving bounds' scaled content from the start;
        // compared with them unscaled, only after 80% of the move.
        let early = Duration::from_secs_f32(FLIGHT_MS / 1000.0 * 0.4);
        while !drawn(&caption) {
            assert!(
                opened.elapsed() < early,
                "the caption was not drawn in the first 40% of the move"
            );
            spin(0.02);
        }
        app.stop();
        window.close();
        println!("draw_on_show: shared: ok");
    }

    /// An animated canvas mounted out of any window waits to draw until it
    /// enters one, and heals its static bands on the next animation frame if
    /// its content layer loses its whole-layer paint.
    fn canvas_window(mtm: MainThreadMarker) {
        let code = r##"
            import { element, append, prop } from "nsh:rt";
            import { mount, Canvas, createAnimatedValue, Animated } from "nsh";
            mount(() => {
                const x = createAnimatedValue(20);
                Animated.loop(Animated.sequence([
                    Animated.timing(x, { toValue: 60, duration: 160 }),
                    Animated.timing(x, { toValue: 20, duration: 160 }),
                ])).start();
                const root = element("view");
                prop(root, "style", { flex: 1, alignItems: "center", justifyContent: "center" });
                const c = Canvas({
                    testID: "mascot",
                    style: { width: 100, height: 100 },
                    draw: (cx) => {
                        cx.fillStyle = "#ff0000";
                        cx.fillRect(10, 4, 80, 16);
                        cx.fillStyle = "#0000ff";
                        cx.fillRect(10, 80, 80, 16);
                        cx.fillStyle = "#00aa00";
                        cx.fillRect(x, 44, 20, 12);
                    },
                });
                append(root, c);
                return root;
            });
        "##;

        let app = app_view(mtm);
        app.load(nsh_platform_macos::Bundle::source(code.to_owned()).into());
        let root = app.view();
        until("the canvas's mount", || find(&root, "mascot").is_some());
        let mascot = find(&root, "mascot").expect("the canvas");
        spin(0.2);
        assert!(
            content_scale(&mascot).is_none(),
            "the canvas made a content layer out of any window"
        );
        assert!(!drawn(&mascot), "the canvas was drawn out of any window");

        let window = window(mtm);
        window.setContentView(Some(&root));
        crate::test_window::show_invisible(&window);

        let bands_drawn = |view: &NSView| {
            let rep = view
                .bitmapImageRepForCachingDisplayInRect(view.bounds())
                .expect("a bitmap");
            let cx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).expect("a context");
            let layer = view.layer().expect("a layer-backed view");
            layer.renderInContext(&cx.CGContext());
            cx.flushGraphics();
            let (w, h, stride) = (
                rep.pixelsWide() as usize,
                rep.pixelsHigh() as usize,
                rep.bytesPerRow() as usize,
            );
            if w == 0 || h == 0 {
                return false;
            }
            let data = unsafe { std::slice::from_raw_parts(rep.bitmapData(), stride * h) };
            let opaque = |fx: f64, fy: f64| {
                let px = ((fx * w as f64) as usize).min(w - 1);
                let py = ((fy * h as f64) as usize).min(h - 1);
                let i = py * stride + px * 4;
                data[i..i + 4].iter().any(|&b| b != 0)
            };
            opaque(0.5, 0.12) && opaque(0.5, 0.88)
        };

        until("the canvas's initial whole paint", || bands_drawn(&mascot));

        // Drop the content layer's backing store at an unpainted scale so any
        // partial `setNeedsDisplayInRect` tick alone would leave only the
        // animated middle band (`y = 44..56`).
        let content = {
            let host = mascot.layer().expect("host layer");
            let sublayers = unsafe { host.sublayers() }.expect("sublayers");
            sublayers
                .iter()
                .find(|l| l.delegate().is_some())
                .expect("content layer")
                .retain()
        };
        unsafe { content.setContents(None) };
        content.setContentsScale(1.0);
        // Let several animation frames commit first so `content` holds what
        // the frame ticks asked Core Animation to draw (`Damage::Rect` alone
        // would populate the backing store with only the middle band).
        spin(0.1);
        until(
            "the canvas's whole repaint after a lost backing store",
            || bands_drawn(&mascot),
        );

        app.stop();
        window.close();
        println!("draw_on_show: canvas: ok");
    }

    /// A default-prop `<ShaderEffect>` inside a plain leaf-taking `<View>`
    /// (such as an animated activity caption without `testID`) stays in the
    /// `NSView` hierarchy and paints its text both on mount and after swaps,
    /// including when attached to an already-boxed leaf view in a later batch.
    #[cfg(feature = "shader")]
    fn shader_effect_window(mtm: MainThreadMarker) {
        let visible_pixels = |view: &NSView| -> usize {
            let rep = view
                .bitmapImageRepForCachingDisplayInRect(view.bounds())
                .expect("a bitmap");
            let cx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).expect("a context");
            let layer = view.layer().expect("a layer-backed view");
            layer.renderInContext(&cx.CGContext());
            cx.flushGraphics();
            let (w, h, stride) = (
                rep.pixelsWide() as usize,
                rep.pixelsHigh() as usize,
                rep.bytesPerRow() as usize,
            );
            if w == 0 || h == 0 {
                return 0;
            }
            // SAFETY: `rep` owns `stride * h` RGBA bytes for the call's scope.
            let data = unsafe { std::slice::from_raw_parts(rep.bitmapData(), stride * h) };
            let mut bright = 0usize;
            for y in 0..h {
                let row = &data[y * stride..y * stride + w * 4];
                for px in row.as_chunks::<4>().0 {
                    if px[3] > 0 && (px[0] > 30 || px[1] > 30 || px[2] > 30) {
                        bright += 1;
                    }
                }
            }
            bright
        };

        let code = r##"
            import { element, append, insert, prop } from "nsh:rt";
            import { mount, signal, createAnimatedValue } from "nsh";

            const ACTIVITY_SWEEP = `
            fn shade(uv: vec2f) -> vec4f {
              let ink = sample_content(uv);
              let center = fract(nsh.time / 2.4) * 1.8 - 0.4;
              let wave = 1.0 - smoothstep(0.0, 0.4, abs(uv.x - center));
              return vec4f(ink.rgb, ink.a * (0.72 + 0.28 * wave));
            }`;

            mount(() => {
                const current = signal("Checking build artifacts");
                const lateSource = signal("");
                const lateText = signal("Initial leaf text");
                const progress = createAnimatedValue(1);
                const riseIn = progress.interpolate({ inputRange: [0, 1], outputRange: [4, 0] });

                const root = element("view");
                prop(root, "style", { flex: 1, backgroundColor: "#141416", padding: 16, gap: 12 });

                const row = element("view");
                prop(row, "testID", "shader-activity-row");
                prop(row, "accessibilityLiveRegion", "polite");
                prop(row, "style", { width: 320, height: 24, overflow: "hidden" });

                const inner = element("view");
                prop(inner, "style", { minWidth: 0, opacity: progress, transform: [{ translateY: riseIn }] });

                const se = element("shadereffect");
                prop(se, "source", ACTIVITY_SWEEP);
                prop(se, "style", { alignSelf: "flex-start", maxWidth: "100%" });

                const t = element("text");
                prop(t, "style", { fontSize: 13, lineHeight: 18, fontWeight: "500", color: "#ffffff" });
                insert(t, () => current());
                append(se, t);
                append(inner, se);
                append(row, inner);
                append(root, row);

                const lateRow = element("view");
                prop(lateRow, "testID", "shader-late-row");
                prop(lateRow, "style", { width: 320, height: 24 });
                const lateInner = element("view");
                prop(lateInner, "style", { minWidth: 0 });
                const lateSe = element("shadereffect");
                prop(lateSe, "source", () => lateSource());
                prop(lateSe, "style", { alignSelf: "flex-start", maxWidth: "100%" });
                const lt = element("text");
                prop(lt, "style", { fontSize: 13, lineHeight: 18, color: "#ffffff" });
                insert(lt, () => lateText());
                append(lateSe, lt);
                append(lateInner, lateSe);
                append(lateRow, lateInner);
                append(root, lateRow);

                setTimeout(() => {
                    progress.set(0);
                    current.set("Inspecting bundle cleanup logic");
                    void progress.timing(1, { duration: 120, easing: "linear" });
                    lateSource.set(ACTIVITY_SWEEP);
                }, 250);
                setTimeout(() => {
                    lateText.set("Updated after late shader");
                }, 500);

                return root;
            });
        "##;

        let app = app_view(mtm);
        let root = app.view();
        let window = window(mtm);
        window.setContentView(Some(&root));
        crate::test_window::show_invisible(&window);
        app.load(nsh_platform_macos::Bundle::source(code.to_owned()).into());

        until("shader activity row mount", || {
            find(&root, "shader-activity-row").is_some() && find(&root, "shader-late-row").is_some()
        });
        let row = find(&root, "shader-activity-row").expect("shader-activity-row");
        let late_row = find(&root, "shader-late-row").expect("shader-late-row");

        until("initial shader effect caption pixels", || {
            visible_pixels(&row) > 0
        });
        until("initial late-shader leaf pixels", || {
            visible_pixels(&late_row) > 0
        });

        spin(0.7);
        until("post-swap shader effect caption pixels", || {
            visible_pixels(&row) > 0
        });
        until("post-attach late shader pixels", || {
            visible_pixels(&late_row) > 0
        });

        app.stop();
        window.close();
        println!("draw_on_show: shader_effect: ok");
    }
}
