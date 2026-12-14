//! An app that sets its tray in an `effect` sets it again while its menu
//! is open: the open menu shows the new items, and a click on one of them
//! runs its handler, once (#4667). AppKit goes on tracking the menu that
//! opened, so a new `NSMenu` for the item would leave the open one with the
//! old items, whose handlers the app let go.

use std::{
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{
    element::desktop::{MenuItem, set_tray, tray},
    prelude::*,
};
use nsh_platform_macos as platform;
use platform::{
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSMenu, NSStatusBarButton, NSView,
        NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
};

/// The tray's tick, shown in its first item; 0: no tray.
static TICK: AtomicU32 = AtomicU32::new(0);
/// The open menu showed the new items.
static SAW: AtomicBool = AtomicBool::new(false);
/// The times the Settings item ran.
static SETTINGS: AtomicU32 = AtomicU32::new(0);

#[component]
fn App() -> impl IntoElement {
    let shown = Cell::new(0);
    set_interval(Duration::from_millis(5), move || {
        let tick = TICK.load(Ordering::SeqCst);
        if tick == shown.replace(tick) {
            return;
        }
        set_tray((tick != 0).then(|| {
            tray()
                .tooltip("Ticks")
                .menu([
                    MenuItem::new(format!("Tick {tick}")).on_select(|| {}),
                    MenuItem::new("Settings").on_select(|| {
                        SETTINGS.fetch_add(1, Ordering::SeqCst);
                    }),
                ])
                // With an `onClick` the menu is the button's own, which
                // the test can reach.
                .on_click(|_| {})
        }));
    });
    view().flex_1()
}

/// The visible tray button whose label is `label`.
fn button(mtm: MainThreadMarker, label: &str) -> Option<Retained<NSStatusBarButton>> {
    fn find(view: &NSView) -> Option<Retained<NSStatusBarButton>> {
        if let Ok(button) = view.retain().downcast::<NSStatusBarButton>() {
            return Some(button);
        }
        view.subviews().iter().find_map(|child| find(&child))
    }
    NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .filter(|window| window.isVisible())
        .filter_map(|window| window.contentView().and_then(|view| find(&view)))
        .find(|button| {
            button
                .accessibilityLabel()
                .is_some_and(|l| l.to_string() == label)
        })
}

fn first_title(menu: &NSMenu) -> String {
    menu.itemAtIndex(0)
        .map(|item| item.title().to_string())
        .unwrap_or_default()
}

/// Runs the main run loop until `done` holds, for at most 5 s.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.01));
    }
}

/// Main-thread values carried into a main queue step.
struct Main<T>(T);
// SAFETY: only touched on the main thread, where the main queue runs.
unsafe impl<T> Send for Main<T> {}

impl<T> Main<T> {
    /// The value, taken whole: a closure destructuring the wrapper would
    /// capture its fields alone, which are not `Send`.
    fn get(self) -> T {
        self.0
    }
}

/// Runs `step` on the main queue after `ms`: it runs while a menu tracks.
fn after(ms: u64, step: impl FnOnce() + Send + 'static) {
    dispatch2::DispatchQueue::main()
        .after(
            dispatch2::DispatchTime::NOW.time((ms * 1_000_000) as i64),
            step,
        )
        .expect("a main queue step");
}

/// Polls, while the menu tracks, until its first item reads `want` (for at
/// most 2 s), then clicks Settings and closes the menu. Records in `SAW`
/// whether the open menu showed `want`.
fn click_when_shown(menu: Retained<NSMenu>, want: &'static str, polls: u32) {
    let main = Main(menu);
    after(10, move || {
        let menu = main.get();
        if first_title(&menu) == want {
            SAW.store(true, Ordering::SeqCst);
        } else if polls < 200 {
            return click_when_shown(menu, want, polls + 1);
        }
        // The item the user would click in the open menu.
        menu.performActionForItemAtIndex(1);
        menu.cancelTracking();
    });
}

/// Runs after `window_press::run`, which launched the application.
// `AppOptions` is non-exhaustive: its fields are set after `default()`.
#[allow(clippy::field_reassign_with_default)]
pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(700.0, 300.0), NSSize::new(300.0, 200.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    let mut options = platform::AppOptions::default();
    options.size = (300, 200);
    let app = platform::AppView::new(mtm, options);
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<App>()));
    window.makeKeyAndOrderFront(None);

    TICK.store(1, Ordering::SeqCst);
    until("the tray's first menu", || {
        button(mtm, "Ticks")
            .and_then(|b| b.menu())
            .is_some_and(|m| first_title(&m) == "Tick 1")
    });
    let button = button(mtm, "Ticks").unwrap();
    let open = button.menu().unwrap();

    // The app sets its tray again while the menu is open; the user then
    // clicks Settings in the menu that is open.
    let main = Main(open.clone());
    after(100, move || {
        TICK.store(2, Ordering::SeqCst);
        click_when_shown(main.get(), "Tick 2", 0);
    });
    // Tracks the menu as a Control-click on the button does; returns once
    // the menu closed.
    open.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0.0, 0.0), Some(&button));
    assert!(
        SAW.load(Ordering::SeqCst),
        "the open menu kept its old items after the app set its tray again: {:?}",
        first_title(&open)
    );
    until("the Settings click", || SETTINGS.load(Ordering::SeqCst) > 0);
    // Once: no stale or repeated report follows.
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.3));
    assert_eq!(SETTINGS.load(Ordering::SeqCst), 1, "Settings ran once");

    // Opened again, the menu is the latest one.
    TICK.store(3, Ordering::SeqCst);
    until("the third tray", || {
        button.menu().is_some_and(|m| first_title(&m) == "Tick 3")
    });

    TICK.store(0, Ordering::SeqCst);
    until("the tray's removal", || {
        button.window().is_none_or(|w| !w.isVisible())
    });
    println!("tray menu update: the open menu shows the new items and their clicks run once");
    app.stop();
    window.close();
}
