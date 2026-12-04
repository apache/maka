//! Stale deferred blur dismissals on macOS: when a `closeOnBlur` window
//! resigns key and regains key before the deferred main-queue check runs,
//! it must stay visible and must not report `blur`. When it genuinely loses
//! focus to another window, it still closes with `blur`.
//!
//! `NSH_WINDOW_BLUR_CHECK_ONLY=1` runs this check alone.

use std::{
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use dispatch2::DispatchQueue;
use nsh_core::{element::desktop::window, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSBackingStoreType,
        NSEventMask, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize, NSString},
};

static OPEN_A: AtomicBool = AtomicBool::new(false);
static OPEN_B: AtomicBool = AtomicBool::new(false);
static OPEN_CHILD: AtomicBool = AtomicBool::new(false);
static CLOSE_EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn record_close(reason: &str) {
    CLOSE_EVENTS.lock().unwrap().push(reason.to_owned());
}

fn close_events() -> Vec<String> {
    CLOSE_EVENTS.lock().unwrap().clone()
}

#[component]
fn BlurWindows() -> impl IntoElement {
    let open_a = signal(false);
    let open_b = signal(false);
    let open_child = signal(false);
    set_interval(Duration::from_millis(5), move || {
        let want_a = OPEN_A.load(Ordering::SeqCst);
        if open_a.get_untracked() != want_a {
            open_a.set(want_a);
        }
        let want_b = OPEN_B.load(Ordering::SeqCst);
        if open_b.get_untracked() != want_b {
            open_b.set(want_b);
        }
        let want_child = OPEN_CHILD.load(Ordering::SeqCst);
        if open_child.get_untracked() != want_child {
            open_child.set(want_child);
        }
    });
    view()
        .test_id("main-content")
        .flex_1()
        .child(text("Main"))
        .child(
            window()
                .id("blur-a")
                .title("Blur A")
                .open(open_a)
                .attributes({
                    let mut attrs = nsh_core::desktop::WindowAttributes::default();
                    attrs.close_on_blur = Some(true);
                    attrs
                })
                .on_open_change(move |e| {
                    if !e.open {
                        record_close(&format!("{:?}", e.reason));
                        OPEN_A.store(false, Ordering::SeqCst);
                        open_a.set(false);
                    }
                })
                .content(move || {
                    view().test_id("a-content").flex_1().child(text("A")).child(
                        window()
                            .id("blur-child")
                            .parent("blur-a")
                            .title("Blur Child")
                            .open(open_child)
                            .on_open_change(move |e| {
                                if !e.open {
                                    OPEN_CHILD.store(false, Ordering::SeqCst);
                                    open_child.set(false);
                                }
                            })
                            .content(|| {
                                view()
                                    .test_id("child-content")
                                    .flex_1()
                                    .child(text("Child"))
                            }),
                    )
                }),
        )
        .child(
            window()
                .id("blur-b")
                .title("Blur B")
                .open(open_b)
                .on_open_change(move |e| {
                    if !e.open {
                        OPEN_B.store(false, Ordering::SeqCst);
                        open_b.set(false);
                    }
                })
                .content(|| view().test_id("b-content").flex_1().child(text("B"))),
        )
}

fn find_in(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|value| value.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|child| find_in(&child, id))
}

fn find(mtm: MainThreadMarker, id: &str) -> Option<Retained<NSView>> {
    NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .filter(|w| w.isVisible())
        .find_map(|w| find_in(&*w.contentView()?, id))
}

fn pump(app: &NSApplication) {
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { NSDefaultRunLoopMode };
    if let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
        NSEventMask::Any,
        Some(&NSDate::dateWithTimeIntervalSinceNow(0.005)),
        mode,
        true,
    ) {
        app.sendEvent(&event);
    }
    app.updateWindows();
}

fn until(app: &NSApplication, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        pump(app);
    }
}

fn settle(app: &NSApplication, seconds: f64) {
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < deadline {
        pump(app);
    }
}

fn flush_main_queue(app: &NSApplication) {
    let flushed = Arc::new(AtomicBool::new(false));
    let flag = flushed.clone();
    DispatchQueue::main().exec_async(move || {
        flag.store(true, Ordering::SeqCst);
    });
    until(app, "main queue flush", || flushed.load(Ordering::SeqCst));
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    app.finishLaunching();
    CLOSE_EVENTS.lock().unwrap().clear();
    OPEN_A.store(false, Ordering::SeqCst);
    OPEN_B.store(false, Ordering::SeqCst);
    OPEN_CHILD.store(false, Ordering::SeqCst);

    // SAFETY: The window is created on the process main thread.
    let main = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(360.0, 240.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { main.setReleasedWhenClosed(false) };
    main.setTitle(&NSString::from_str("NSH window blur regression"));
    let options = platform::AppOptions {
        size: (360, 240),
        ..Default::default()
    };
    let surface: Rc<platform::AppView> = platform::AppView::new(mtm, options);
    main.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<BlurWindows>()));
    main.makeKeyAndOrderFront(None);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    until(&app, "the main window's content", || {
        find(mtm, "main-content").is_some()
    });

    // Open B first, then A (with closeOnBlur) so A starts key.
    OPEN_B.store(true, Ordering::SeqCst);
    until(&app, "window B", || find(mtm, "b-content").is_some());
    OPEN_A.store(true, Ordering::SeqCst);
    until(&app, "window A", || find(mtm, "a-content").is_some());
    let win_b = find(mtm, "b-content").unwrap().window().unwrap();
    let win_a = find(mtm, "a-content").unwrap().window().unwrap();
    win_a.makeKeyAndOrderFront(None);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    until(&app, "window A becomes key", || win_a.isKeyWindow());
    settle(&app, 0.1);

    // Resign key from A to B and immediately reclaim key on A before the
    // deferred main-queue blur check runs: A must stay visible and emit no blur.
    win_b.makeKeyWindow();
    assert!(win_b.isKeyWindow());
    win_a.makeKeyWindow();
    assert!(win_a.isKeyWindow());
    flush_main_queue(&app);
    assert!(
        win_a.isVisible(),
        "window A must remain visible when it regains key before deferred blur runs"
    );
    assert!(
        close_events().is_empty(),
        "window A must not report blur after regaining key: {:?}",
        close_events()
    );

    // Focusing an owned child window of A must keep A open and emit no blur.
    OPEN_CHILD.store(true, Ordering::SeqCst);
    until(&app, "child window", || {
        find(mtm, "child-content").is_some()
    });
    let win_child = find(mtm, "child-content").unwrap().window().unwrap();
    win_child.makeKeyAndOrderFront(None);
    until(&app, "child window becomes key", || win_child.isKeyWindow());
    flush_main_queue(&app);
    settle(&app, 0.05);
    assert!(
        win_a.isVisible(),
        "window A must remain visible while its owned child window is key"
    );
    assert!(
        close_events().is_empty(),
        "window A must not report blur when its owned child becomes key: {:?}",
        close_events()
    );
    OPEN_CHILD.store(false, Ordering::SeqCst);
    until(&app, "child window closes", || !win_child.isVisible());
    win_a.makeKeyAndOrderFront(None);
    until(&app, "window A regains key after child closes", || {
        win_a.isKeyWindow()
    });

    // Genuinely losing key to B must still dismiss A with blur.
    win_b.makeKeyWindow();
    until(&app, "window A closes on real blur", || !win_a.isVisible());
    until(&app, "blur close reason reported", || {
        !close_events().is_empty()
    });
    assert_eq!(close_events(), vec!["Blur".to_owned()]);

    OPEN_B.store(false, Ordering::SeqCst);
    settle(&app, 0.1);
    surface.stop();
    main.close();
    println!(
        "window_blur: stale deferred blur ignored, owned child preserved parent, real blur dismissed"
    );
}
