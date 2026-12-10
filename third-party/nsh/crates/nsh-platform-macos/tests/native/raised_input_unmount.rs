//! A page with an entering motion, holding an input, replaced under a
//! parent that stays lets go of its views (#4473). While the motion runs
//! the input's pad is lifted onto that parent, directly above the page
//! (`set_raised`); the parent's record of it must not keep the page, and
//! through it the input, alive once the page is deleted.
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{
    animation::{KeyframeTiming, MotionChannel, MotionSpec},
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message,
        rc::{Retained, Weak, autoreleasepool},
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
};

/// The page shown: each one is a new keyed view.
static PAGE: AtomicUsize = AtomicUsize::new(1);

#[component]
fn Pages() -> impl IntoElement {
    let page = signal(PAGE.load(Ordering::SeqCst));
    set_interval(Duration::from_millis(5), move || {
        let n = PAGE.load(Ordering::SeqCst);
        if page.get_untracked() != n {
            page.set(n);
        }
    });
    // The parent stays; only its keyed child is replaced.
    view().flex_1().p_4().child(dynamic(move || {
        let n = page.get();
        // It slides as it fades: an identity transform (opacity alone)
        // leaves the pad in the input, and only a moving page lifts it.
        let fade = MotionSpec::new(KeyframeTiming::new(400.0))
            .values(MotionChannel::Opacity, [0.0, 1.0])
            .values(MotionChannel::TranslateY, [16.0, 0.0]);
        view()
            .key(format!("page-{n}"))
            .test_id(&format!("page-{n}"))
            .flex_1()
            .bind_motion(&motion().entering(fade))
            .child(
                nsh_core::element::input()
                    .test_id(&format!("field-{n}"))
                    .w(px(200.0))
                    .h(px(28.0)),
            )
    }))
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

/// The input's pad (the view holding its editor) anywhere under `view`.
fn pad(view: &NSView) -> Option<Retained<NSView>> {
    if view.class().name().to_str() == Ok("NshInputPad") {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|v| pad(&v))
}

/// Runs the main run loop for `seconds`, draining what it autoreleases.
fn pump(seconds: f64) {
    autoreleasepool(|_| {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds));
    });
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !autoreleasepool(|_| done()) {
        assert!(Instant::now() < end, "{what}");
        pump(0.001);
    }
}

/// Shows page `n` and, while its motion runs, checks that the input's pad
/// is lifted out of the input onto the page's parent. Returns weak
/// references to the page and its input.
fn show(app: &platform::AppView, n: usize) -> [(String, Weak<NSView>); 2] {
    PAGE.store(n, Ordering::SeqCst);
    let (page, field) = (format!("page-{n}"), format!("field-{n}"));
    until(&format!("{page} mounted"), || {
        find(&app.view(), &field).is_some()
    });
    until(
        &format!("{page}: the pad is lifted above the fading page"),
        || {
            let root = app.view();
            let (Some(page_view), Some(field_view)) = (find(&root, &page), find(&root, &field))
            else {
                return false;
            };
            // Lifted, the pad is hosted beside the page, in its parent.
            let Some(pad) = pad(&root) else {
                return false;
            };
            // SAFETY: AppKit's getters on the main thread.
            let beside = unsafe { pad.superview() }
                .zip(unsafe { page_view.superview() })
                .is_some_and(|(a, b)| a == b);
            beside && !pad.isDescendantOf(&field_view)
        },
    );
    autoreleasepool(|_| {
        let root = app.view();
        [
            (
                page.clone(),
                Weak::from_retained(&find(&root, &page).unwrap()),
            ),
            (
                field.clone(),
                Weak::from_retained(&find(&root, &field).unwrap()),
            ),
        ]
    })
}

fn expect_freed(followed: &[(String, Weak<NSView>)], case: &str) {
    // The mounter frees deleted views over the frames after the batch.
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let alive: Vec<&str> = followed
            .iter()
            .filter(|(_, weak)| autoreleasepool(|_| weak.load().is_some()))
            .map(|(id, _)| id.as_str())
            .collect();
        if alive.is_empty() {
            return;
        }
        assert!(
            Instant::now() < end,
            "{case}: the replaced page is never freed (still alive: {alive:?})"
        );
        pump(0.01);
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    PAGE.store(1, Ordering::SeqCst);
    // SAFETY: created on the main thread and retained until after close.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(320.0, 240.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the window is closed and released by this function.
    unsafe { window.setReleasedWhenClosed(false) };
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (320, 240),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Pages>()));
    window.orderFront(None);

    // Replaced in the middle of its entrance, with the pad still lifted.
    let mut followed = show(&app, 1);
    for n in 2..=4 {
        let next = show(&app, n);
        expect_freed(
            &followed,
            &format!("page {} replaced while fading in", n - 1),
        );
        followed = next;
    }
    // Replaced after its entrance has ended.
    pump(0.6);
    PAGE.store(5, Ordering::SeqCst);
    until("page-5 mounted", || find(&app.view(), "field-5").is_some());
    expect_freed(&followed, "page 4 replaced at rest");

    app.stop();
    window.close();
    println!("raised_input_unmount: a replaced page under a lifted input's pad is freed");
}
