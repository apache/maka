//! A window of the app's own that AppKit resizes as it shows is laid out
//! at the size it shows at (#4389). Opened while a window is in full
//! screen, a window joins it as a tab and AppKit resizes it to the tab's
//! size in `orderFront`; the content stayed at the size it opened at.
//! Full screen needs an unlocked desktop session, so this joins the same
//! path with the user's "always prefer tabs" setting: the second window
//! opens at another size than the first and joins it as a tab, resized to
//! the first one's size as it shows.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{
    element::desktop::{WindowRef, open_window, window},
    geometry::{Points, Size},
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained, runtime::AnyObject},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{
        NSArgumentDomain, NSDate, NSDictionary, NSPoint, NSRect, NSRunLoop, NSSize, NSString,
        NSUserDefaults,
    },
};

/// 1 opens the first window, 2 the second (a tab of the first), 3 closes
/// both.
static STEP: AtomicUsize = AtomicUsize::new(0);

/// The windows: id and the size each opens at.
const FIRST: (&str, f32, f32) = ("tab-first", 520.0, 420.0);
const SECOND: (&str, f32, f32) = ("tab-second", 300.0, 200.0);

/// The view filling window `id`.
fn fill_of(id: &str) -> &'static str {
    if id == FIRST.0 {
        "tab-first-fill"
    } else {
        "tab-second-fill"
    }
}

/// The main window's content: steps through [`STEP`].
#[component]
fn Steps() -> impl IntoElement {
    let opened: Rc<RefCell<Vec<WindowRef>>> = Rc::default();
    let done = Rc::new(RefCell::new(0));
    set_interval(Duration::from_millis(5), move || {
        let step = STEP.load(Ordering::SeqCst);
        if *done.borrow() >= step {
            return;
        }
        *done.borrow_mut() = step;
        match step {
            1 | 2 => {
                let (id, w, h) = if step == 1 { FIRST } else { SECOND };
                opened.borrow_mut().extend(open_window(
                    window()
                        .id(id)
                        .title(id)
                        .default_size(Size::new(Points(w), Points(h)))
                        .content(move || content(id)),
                ));
            }
            3 => {
                for w in opened.borrow_mut().drain(..) {
                    w.close();
                }
            }
            _ => {}
        }
    });
    view().test_id("tab-main").flex_1()
}

/// A window's content: a view filling it (colored, to show in a capture
/// how much of the window it fills).
fn content(id: &'static str) -> impl IntoElement {
    view()
        .size_full()
        .bg(rgb(0xffffff))
        .child(view().test_id(fill_of(id)).flex_1().bg(rgb(0x8b3dff)))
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

/// Runs the main run loop for `ms`.
fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the main thread");
    // The user's "Prefer tabs when opening documents: Always", for this
    // process only (the argument domain is not saved).
    let defaults = NSUserDefaults::standardUserDefaults();
    let always_value = NSString::from_str("always");
    let value: &AnyObject = &always_value;
    let always = NSDictionary::<NSString, AnyObject>::from_slices(
        &[&*NSString::from_str("AppleWindowTabbingMode")],
        &[value],
    );
    // SAFETY: an immutable Foundation constant; the dictionary holds
    // strings, as a defaults domain does.
    let arguments = unsafe {
        let arguments = defaults.volatileDomainForName(NSArgumentDomain);
        defaults.setVolatileDomain_forName(&always, NSArgumentDomain);
        arguments
    };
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
    // The main window is no tab of the app's windows.
    main.setTabbingMode(objc2_app_kit::NSWindowTabbingMode::Disallowed);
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
        find(mtm, "tab-main").is_some()
    });

    let (first_fill, second_fill) = (fill_of(FIRST.0), fill_of(SECOND.0));
    STEP.store(1, Ordering::SeqCst);
    until("the first window", || find(mtm, first_fill).is_some());
    let (first, _) = find(mtm, first_fill).expect("the first window");

    STEP.store(2, Ordering::SeqCst);
    until("the second window", || find(mtm, second_fill).is_some());
    let (second, fill) = find(mtm, second_fill).expect("the second window");
    let tabbed = second
        .tabbedWindows()
        .is_some_and(|tabs| tabs.iter().any(|w| *w == *first));
    assert!(tabbed, "the second window joins the first as a tab");
    let content = second.contentView().expect("content").frame().size;
    assert_ne!(
        (content.width as f32, content.height as f32),
        (SECOND.1, SECOND.2),
        "AppKit resized the tab"
    );
    // The frames after: what was left behind would stay.
    pump(300);
    let content = second.contentView().expect("content").frame().size;
    let laid_out = fill.frame().size;
    assert_eq!(
        (laid_out.width, laid_out.height),
        (content.width, content.height),
        "the tab's content fills it, not the size it opened at"
    );

    STEP.store(3, Ordering::SeqCst);
    until("the windows' close", || find(mtm, second_fill).is_none());
    surface.stop();
    main.close();
    // The checks after open windows as they would.
    // SAFETY: as above.
    unsafe { defaults.setVolatileDomain_forName(&arguments, NSArgumentDomain) };
    println!("window tab layout: ok");
}
