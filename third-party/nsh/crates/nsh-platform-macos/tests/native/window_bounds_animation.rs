//! An animated `WindowRef::set_bounds` resizes the window outside the
//! batch that carried the request (#5213). AppKit's
//! `setFrame:display:animate:` runs the animation's run loop within the
//! call; in the batch, which holds the mounter and one Core Animation
//! transaction, no step reached the screen and none could wait for the
//! layout at its size, so the window jumped to the new size. Each step's
//! resize now waits for the layout (`Surface::await_layout`): the content
//! follows the frame while it animates. A request asked for after the
//! animated one in the same batch still applies after it.
//!
//! An animation runs all along, so the layout the engine sends after a
//! batch waits for the display link's next frame: only a resize that
//! waited for it has applied it by then.

use std::{
    cell::RefCell,
    ptr::NonNull,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use block2::RcBlock;
use nsh_core::{
    desktop::WindowFrame,
    element::desktop::{WindowRef, open_window, window},
    geometry::{Points, Size},
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained, runtime::AnyObject},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow,
        NSWindowDidResizeNotification, NSWindowStyleMask,
    },
    objc2_foundation::{
        NSDate, NSNotification, NSNotificationCenter, NSPoint, NSRect, NSRunLoop, NSSize,
    },
};

/// 1 opens the window, 2 animates it taller, 3 animates it shorter and
/// sets another height right after, 4 closes it.
static STEP: AtomicUsize = AtomicUsize::new(0);

/// The window's outer height step 2 animates to.
const TALL: f64 = 480.0;
/// The window's outer height step 3 animates to, then the one it sets
/// right after, without animation.
const SHORT: f64 = 360.0;
const LAST: f64 = 300.0;

fn height(points: f64) -> WindowFrame {
    WindowFrame {
        height: Some(Points(points as f32)),
        ..Default::default()
    }
}

/// The main window's content: steps through [`STEP`].
#[component]
fn Steps() -> impl IntoElement {
    let opened: Rc<RefCell<Option<WindowRef>>> = Rc::default();
    let done = Rc::new(RefCell::new(0));
    set_interval(Duration::from_millis(5), move || {
        let step = STEP.load(Ordering::SeqCst);
        if *done.borrow() >= step {
            return;
        }
        *done.borrow_mut() = step;
        match step {
            1 => {
                *opened.borrow_mut() = open_window(
                    window()
                        .id("bounds")
                        .title("Bounds")
                        .default_size(Size::new(Points(320.0), Points(240.0)))
                        .content(content),
                );
            }
            2 => {
                if let Some(w) = &*opened.borrow() {
                    w.set_bounds(WindowFrame {
                        animated: Some(true),
                        ..height(TALL)
                    });
                }
            }
            3 => {
                if let Some(w) = &*opened.borrow() {
                    w.set_bounds(WindowFrame {
                        animated: Some(true),
                        ..height(SHORT)
                    });
                    w.set_bounds(height(LAST));
                }
            }
            4 => {
                if let Some(w) = opened.borrow_mut().take() {
                    w.close();
                }
            }
            _ => {}
        }
    });
    view().test_id("main-content").flex_1()
}

/// The window's content: a view filling it, an animation running all
/// along.
fn content() -> impl IntoElement {
    let fade = animated_value(0.0);
    set_timeout(Duration::ZERO, move || {
        fade.timing(1.0, 600_000.0, Easing::EASE);
    });
    view()
        .test_id("bounds-root")
        .size_full()
        .child(
            view()
                .test_id("bounds-ready")
                .h(px(4.0))
                .bind_opacity(&fade),
        )
        .child(view().flex_1())
}

fn find_in(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|i| i.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|v| find_in(&v, id))
}

/// The window showing view `id`, and the view.
fn find(mtm: MainThreadMarker, id: &str) -> Option<(Retained<NSWindow>, Retained<NSView>)> {
    NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .filter(|w| w.isVisible())
        .find_map(|w| Some((w.clone(), find_in(&*w.contentView()?, id)?)))
}

/// Runs the main run loop until `done` holds, for at most 5 s.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.001));
    }
}

/// The content's height and the height the root was laid out at.
fn heights(window: &NSWindow, root: &NSView) -> (f64, f64) {
    let content = window.contentView().expect("content").frame().size.height;
    (content, root.frame().size.height)
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    STEP.store(0, Ordering::SeqCst);
    // SAFETY: created on the main thread.
    let main = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(200.0, 150.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: kept until after it closes.
    unsafe { main.setReleasedWhenClosed(false) };
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (200, 150),
            ..Default::default()
        },
    );
    main.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Steps>()));
    main.orderFront(None);
    until("the main window's content", || {
        find(mtm, "main-content").is_some()
    });

    STEP.store(1, Ordering::SeqCst);
    until("the window's content", || {
        find(mtm, "bounds-ready").is_some()
    });
    let (window, root) = find(mtm, "bounds-root").expect("the window's root");
    let (start, laid_out) = heights(&window, &root);
    assert_eq!(start, laid_out, "the window opens laid out at its size");

    // Every step of the resize: the content's height, and the root's then.
    let steps: Rc<RefCell<Vec<(f64, f64)>>> = Rc::default();
    let block = {
        let (window, root, steps) = (window.clone(), root.clone(), steps.clone());
        RcBlock::new(move |_: NonNull<NSNotification>| {
            steps.borrow_mut().push(heights(&window, &root));
        })
    };
    // SAFETY: an immutable constant; the block runs on the main thread
    // (no queue: where AppKit posts it), and the observer is removed below.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWindowDidResizeNotification),
            Some(AsRef::<AnyObject>::as_ref(&*window)),
            None,
            &block,
        )
    };

    STEP.store(2, Ordering::SeqCst);
    until("the animated resize", || window.frame().size.height == TALL);
    let tall = window.contentView().expect("content").frame().size.height;
    let taken = steps.take();
    let between: Vec<_> = taken
        .iter()
        .filter(|(content, _)| *content > start && *content < tall)
        .collect();
    assert!(
        !between.is_empty(),
        "the window went through sizes between {start} and {tall}: {taken:?}"
    );
    assert!(
        between.iter().any(|(content, root)| content == root),
        "the content followed the frame while it animated: {taken:?}"
    );
    assert_eq!(
        taken.last().map(|(content, root)| content == root),
        Some(true),
        "the content was laid out at the final size when the animation \
         ended: {taken:?}"
    );

    STEP.store(3, Ordering::SeqCst);
    until("both resizes", || window.frame().size.height == LAST);
    let last = window.contentView().expect("content").frame().size.height;
    let taken = steps.take();
    assert!(
        taken
            .iter()
            .any(|(content, _)| *content < tall && *content > last),
        "the animated resize ran before the one asked for after it: {taken:?}"
    );
    // Nothing still waiting moves the window back.
    let settled = Instant::now() + Duration::from_millis(300);
    until("a settled frame", || Instant::now() >= settled);
    assert_eq!(
        window.frame().size.height,
        LAST,
        "the request asked for last applied last"
    );

    // SAFETY: added above.
    unsafe { NSNotificationCenter::defaultCenter().removeObserver(observer.as_ref()) };
    STEP.store(4, Ordering::SeqCst);
    until("the window's close", || find(mtm, "bounds-root").is_none());
    surface.stop();
    main.close();
    println!("window bounds animation: ok");
}
