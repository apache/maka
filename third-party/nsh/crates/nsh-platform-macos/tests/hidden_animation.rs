//! Frame demand of animations whose only consumers are hidden: an endless
//! native animation does not move its hidden view from frame to frame, while
//! a finite one still ends at its deadline and is already caught up when the
//! view shows again. AppKit views live on the main thread, so this test runs
//! without libtest's harness, on the process's own.

#[cfg(target_os = "macos")]
#[path = "support/display.rs"]
mod display;
#[path = "support/window.rs"]
#[cfg(target_os = "macos")]
mod test_window;

#[cfg(target_os = "macos")]
fn main() {
    if display::asleep() {
        println!("hidden_animation: skipped, the display is asleep");
        return;
    }
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::{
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
        objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
    };

    static SHOW: AtomicBool = AtomicBool::new(false);
    static STOP: AtomicBool = AtomicBool::new(false);

    /// An endless horizontal motion in a view the test hides and shows.
    #[component]
    fn HiddenLoop() -> impl IntoElement {
        let x = animated_value(0.0);
        let run = Animation::timing(&x, 100.0, Timing::new(2_000.0, Easing::Linear)).looped(None);
        run.start();
        stored(run);
        let hidden = signal(true);
        set_interval(Duration::from_millis(20), move || {
            let next = !SHOW.load(Ordering::SeqCst);
            if hidden.get_untracked() != next {
                hidden.set(next);
            }
        });
        view().child(
            view()
                .test_id("parent")
                .size_full()
                .style_when(move || hidden.get(), |s| s.invisible())
                .child(
                    view()
                        .test_id("target")
                        .absolute()
                        .left(px(20.0))
                        .top(px(20.0))
                        .w(px(40.0))
                        .h(px(20.0))
                        .bg(rgb(0x3366cc))
                        .bind_translate_x(&x),
                ),
        )
    }

    /// CSS `animate-spin` in a view the test hides and shows.
    #[component]
    fn HiddenSpin() -> impl IntoElement {
        let hidden = signal(true);
        set_interval(Duration::from_millis(20), move || {
            let next = !SHOW.load(Ordering::SeqCst);
            if hidden.get_untracked() != next {
                hidden.set(next);
            }
        });
        view().child(
            view()
                .test_id("parent")
                .size_full()
                .style_when(move || hidden.get(), |s| s.invisible())
                .child(
                    view()
                        .test_id("target")
                        .absolute()
                        .left(px(20.0))
                        .top(px(20.0))
                        .w(px(40.0))
                        .h(px(20.0))
                        .bg(rgb(0x3366cc))
                        .animate_spin(),
                ),
        )
    }

    /// A finite horizontal motion stopped while its view is hidden.
    #[component]
    fn HiddenStop() -> impl IntoElement {
        let x = animated_value(0.0);
        let run = Animation::timing(&x, 100.0, Timing::new(2_000.0, Easing::Linear));
        run.start();
        let run = stored(run);
        let hidden = signal(true);
        set_interval(Duration::from_millis(20), move || {
            if STOP.swap(false, Ordering::SeqCst) {
                run.with(|animation| animation.stop());
            }
            let next = !SHOW.load(Ordering::SeqCst);
            if hidden.get_untracked() != next {
                hidden.set(next);
            }
        });
        view().child(
            view()
                .test_id("parent")
                .size_full()
                .style_when(move || hidden.get(), |s| s.invisible())
                .child(
                    view()
                        .test_id("target")
                        .absolute()
                        .left(px(20.0))
                        .top(px(20.0))
                        .w(px(40.0))
                        .h(px(20.0))
                        .bg(rgb(0x3366cc))
                        .bind_translate_x(&x),
                ),
        )
    }

    /// A finite horizontal motion in a view hidden while it runs.
    #[component]
    fn HiddenFinite() -> impl IntoElement {
        let x = animated_value(0.0);
        let run = Animation::timing(&x, 100.0, Timing::new(100.0, Easing::Linear));
        run.start();
        stored(run);
        let hidden = signal(true);
        set_interval(Duration::from_millis(20), move || {
            let next = !SHOW.load(Ordering::SeqCst);
            if hidden.get_untracked() != next {
                hidden.set(next);
            }
        });
        view().child(
            view()
                .test_id("parent")
                .size_full()
                .style_when(move || hidden.get(), |s| s.invisible())
                .child(
                    view()
                        .test_id("target")
                        .absolute()
                        .left(px(20.0))
                        .top(px(20.0))
                        .w(px(40.0))
                        .h(px(20.0))
                        .bg(rgb(0x3366cc))
                        .bind_translate_x(&x),
                ),
        )
    }

    fn spin(seconds: f64) {
        let soon = NSDate::dateWithTimeIntervalSinceNow(seconds);
        NSRunLoop::currentRunLoop().runUntilDate(&soon);
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "{what} never happened");
            spin(0.02);
        }
    }

    fn find(view: &NSView, id: &str) -> Option<Retained<NSView>> {
        if view
            .accessibilityIdentifier()
            .is_some_and(|i| i.to_string() == id)
        {
            return Some(view.retain());
        }
        view.subviews().iter().find_map(|c| find(&c, id))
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

    fn mounted(
        mtm: MainThreadMarker,
        root: Root,
    ) -> (Retained<NSWindow>, std::rc::Rc<AppView>, Retained<NSView>) {
        let window = window(mtm);
        let app = AppView::new(
            mtm,
            AppOptions {
                size: (400, 300),
                ..AppOptions::default()
            },
        );
        let view = app.view();
        window.setContentView(Some(&view));
        crate::test_window::show_invisible(&window);
        app.load(root.into());
        until("the animated target", || find(&view, "target").is_some());
        let target = find(&view, "target").expect("the animated target");
        (window, app, target)
    }

    fn x(view: &NSView) -> f64 {
        view.frame().origin.x + view.layer().map_or(0.0, |layer| layer.transform().m41)
    }

    fn spin_sine(view: &NSView) -> f64 {
        view.layer().map_or(0.0, |layer| layer.transform().m12)
    }

    pub(super) fn run() {
        let mtm = MainThreadMarker::new().expect("the main thread");
        let _app = NSApplication::sharedApplication(mtm);

        SHOW.store(false, Ordering::SeqCst);
        let (window, app, target) = mounted(mtm, Root::of::<HiddenLoop>());
        spin(0.25);
        let before = x(&target);
        spin(0.25);
        let after = x(&target);
        assert_eq!(
            before,
            after,
            "a hidden endless animation moved its view by {} pt",
            after - before
        );
        SHOW.store(true, Ordering::SeqCst);
        spin(0.15);
        let shown = x(&target);
        assert!(
            shown != after,
            "the revealed endless animation did not resume (x stayed {shown})"
        );
        SHOW.store(false, Ordering::SeqCst);
        app.stop();
        window.close();
        println!("hidden_animation: endless loop parked: ok");

        SHOW.store(false, Ordering::SeqCst);
        let (window, app, target) = mounted(mtm, Root::of::<HiddenSpin>());
        spin(0.25);
        let before = spin_sine(&target);
        spin(0.25);
        let after = spin_sine(&target);
        assert_eq!(
            before,
            after,
            "hidden animate-spin moved by {} of phase",
            after - before
        );
        SHOW.store(true, Ordering::SeqCst);
        spin(0.15);
        let shown = spin_sine(&target);
        assert!(
            shown != after,
            "revealed animate-spin did not resume (phase sine stayed {shown})"
        );
        SHOW.store(false, Ordering::SeqCst);
        app.stop();
        window.close();
        println!("hidden_animation: animate-spin parked and woke: ok");

        SHOW.store(false, Ordering::SeqCst);
        STOP.store(false, Ordering::SeqCst);
        let (window, app, target) = mounted(mtm, Root::of::<HiddenStop>());
        spin(0.25);
        let before = x(&target);
        STOP.store(true, Ordering::SeqCst);
        spin(0.15);
        let stopped = x(&target);
        assert!(
            stopped > before + 1.0,
            "stopping a hidden animation used a stale value: before {before}, stopped {stopped}"
        );
        spin(0.15);
        assert_eq!(
            stopped,
            x(&target),
            "the stopped hidden animation kept moving after its stop"
        );
        SHOW.store(false, Ordering::SeqCst);
        app.stop();
        window.close();
        println!("hidden_animation: hidden stop caught up: ok");

        SHOW.store(false, Ordering::SeqCst);
        let (window, app, target) = mounted(mtm, Root::of::<HiddenFinite>());
        // The 100 ms animation ends while hidden. Its deadline timer, not a
        // display frame, completes it.
        spin(0.35);
        SHOW.store(true, Ordering::SeqCst);
        let root = app.view();
        until("the revealed parent", || {
            find(&root, "parent").is_some_and(|parent| !parent.isHidden())
        });
        assert!(
            x(&target) >= 119.0,
            "the finite animation was not caught up on reveal: x {}",
            x(&target)
        );
        SHOW.store(false, Ordering::SeqCst);
        app.stop();
        window.close();
        println!("hidden_animation: finite deadline caught up: ok");
    }
}
