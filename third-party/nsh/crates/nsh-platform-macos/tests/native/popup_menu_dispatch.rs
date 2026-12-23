//! Popup and context menu items run `on_select` only after AppKit's modal
//! menu tracking loop exits, so opening a modal or sheet (such as
//! `NSOpenPanel` from `FileDialog`) in `on_select` runs outside `NSMenu`
//! tracking rather than stalling inside it.
//!
//! Needs a desktop session with the screen unlocked. Runs on its own:
//! `NSH_POPUP_MENU_DISPATCH_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored`.

use std::{
    cell::RefCell,
    ptr::NonNull,
    rc::Rc,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    time::{Duration, Instant},
};

use block2::RcBlock;
use nsh_core::{
    element::{
        Answer,
        desktop::{MenuItem, popup_menu_at},
    },
    geometry::Point,
    prelude::*,
};
use nsh_platform_macos as platform;
use platform::{
    objc2::{MainThreadMarker, MainThreadOnly, rc::Retained},
    objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSMenu, NSMenuDidBeginTrackingNotification,
        NSMenuDidEndTrackingNotification, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{
        NSDate, NSNotification, NSNotificationCenter, NSPoint, NSRect, NSRunLoop, NSSize, NSString,
    },
};

const TOP_ITEM: &str = "Dispatch Top Action";
const SUBMENU_TITLE: &str = "Dispatch Submenu";
const NESTED_ITEM: &str = "Dispatch Nested Action";
const CANCEL_ITEM: &str = "Dispatch Cancel Action";

/// 1: top-level item + `NSOpenPanel`; 2: nested submenu item; 3: cancelled by core.
static CASE: AtomicU32 = AtomicU32::new(0);
static TRACKING: AtomicBool = AtomicBool::new(false);
static SAW_TRACKING: AtomicBool = AtomicBool::new(false);
static TRIGGERED: AtomicBool = AtomicBool::new(false);
static FIRED_DURING_TRACKING: AtomicBool = AtomicBool::new(false);
static SELECT_SAW_TRACKING: AtomicBool = AtomicBool::new(false);
static SELECT_BEFORE_SETTLE: AtomicBool = AtomicBool::new(false);
static SELECT_COUNT: AtomicU32 = AtomicU32::new(0);
static POPUP_SETTLED: AtomicBool = AtomicBool::new(false);
static CANCEL_NOW: AtomicBool = AtomicBool::new(false);

fn reset_state(case: u32) {
    CASE.store(case, Ordering::SeqCst);
    TRACKING.store(false, Ordering::SeqCst);
    SAW_TRACKING.store(false, Ordering::SeqCst);
    TRIGGERED.store(false, Ordering::SeqCst);
    FIRED_DURING_TRACKING.store(false, Ordering::SeqCst);
    SELECT_SAW_TRACKING.store(false, Ordering::SeqCst);
    SELECT_BEFORE_SETTLE.store(false, Ordering::SeqCst);
    SELECT_COUNT.store(0, Ordering::SeqCst);
    POPUP_SETTLED.store(false, Ordering::SeqCst);
    CANCEL_NOW.store(false, Ordering::SeqCst);
}

#[component]
fn PopupApp() -> impl IntoElement {
    let cancel_answer: Rc<RefCell<Option<Answer<()>>>> = Rc::default();
    let cancel_slot = cancel_answer.clone();
    set_timeout(Duration::from_millis(20), move || {
        let case = CASE.load(Ordering::SeqCst);
        let items = match case {
            1 => vec![MenuItem::new(TOP_ITEM).on_select(|| {
                SELECT_SAW_TRACKING.store(TRACKING.load(Ordering::SeqCst), Ordering::SeqCst);
                SELECT_BEFORE_SETTLE.store(!POPUP_SETTLED.load(Ordering::SeqCst), Ordering::SeqCst);
                SELECT_COUNT.fetch_add(1, Ordering::SeqCst);
                spawn(async {
                    drop(FileDialog::new().open_files().await);
                });
            })],
            2 => vec![MenuItem::submenu(
                SUBMENU_TITLE,
                [MenuItem::new(NESTED_ITEM).on_select(|| {
                    SELECT_SAW_TRACKING.store(TRACKING.load(Ordering::SeqCst), Ordering::SeqCst);
                    SELECT_BEFORE_SETTLE
                        .store(!POPUP_SETTLED.load(Ordering::SeqCst), Ordering::SeqCst);
                    SELECT_COUNT.fetch_add(1, Ordering::SeqCst);
                })],
            )],
            _ => vec![MenuItem::new(CANCEL_ITEM).on_select(|| {
                SELECT_COUNT.fetch_add(1, Ordering::SeqCst);
            })],
        };
        let answer = popup_menu_at(items, Point::new(px(40.0), px(40.0)));
        if case == 3 {
            *cancel_slot.borrow_mut() = Some(answer);
        } else {
            spawn(async move {
                answer.await;
                POPUP_SETTLED.store(true, Ordering::SeqCst);
            });
        }
    });
    set_interval(Duration::from_millis(10), move || {
        if CANCEL_NOW.swap(false, Ordering::SeqCst) {
            drop(cancel_answer.borrow_mut().take());
        }
    });
    view().flex_1().child(text("Popup dispatch"))
}

/// The process's visible open and save panels (sheets included).
fn panels(mtm: MainThreadMarker) -> usize {
    NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .filter(|w| {
            let name = w.class().name().to_string_lossy().into_owned();
            w.isVisible() && (name.contains("OpenPanel") || name.contains("SavePanel"))
        })
        .count()
}

/// Runs the main run loop until `done` holds, for at most 5 s.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.01));
    }
}

/// Runs the main run loop for `seconds`.
fn pump(seconds: f64) {
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds));
}

/// Main-thread values carried into a main queue step.
struct Main<T>(T);
// SAFETY: only touched on the main thread, where the main queue runs.
unsafe impl<T> Send for Main<T> {}

impl<T> Main<T> {
    fn get(self) -> T {
        self.0
    }
}

/// Runs `step` on the main queue after `ms`.
fn after(ms: u64, step: impl FnOnce() + Send + 'static) {
    dispatch2::DispatchQueue::main()
        .after(
            dispatch2::DispatchTime::NOW.time((ms * 1_000_000) as i64),
            step,
        )
        .expect("a main queue step");
}

fn new_window(mtm: MainThreadMarker) -> Retained<NSWindow> {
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
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH popup menu dispatch"));
    window
}

fn run_case(mtm: MainThreadMarker, case: u32, marker_title: &'static str) {
    reset_state(case);
    let center = NSNotificationCenter::defaultCenter();
    let begin_block = RcBlock::new(move |note: NonNull<NSNotification>| {
        // SAFETY: AppKit passes a valid NSNotification whose object is the tracking NSMenu.
        let obj = unsafe { note.as_ref().object() };
        let Some(menu) = obj.and_then(|o| o.downcast::<NSMenu>().ok()) else {
            return;
        };
        if menu.indexOfItemWithTitle(&NSString::from_str(marker_title)) < 0 {
            return;
        }
        TRACKING.store(true, Ordering::SeqCst);
        SAW_TRACKING.store(true, Ordering::SeqCst);
        if TRIGGERED.swap(true, Ordering::SeqCst) {
            return;
        }
        if case == 3 {
            after(30, || {
                CANCEL_NOW.store(true, Ordering::SeqCst);
            });
            return;
        }
        let target_menu = Main(menu.clone());
        after(30, move || {
            let menu = target_menu.get();
            if case == 2 {
                let sub = menu
                    .itemAtIndex(0)
                    .and_then(|item| item.submenu())
                    .expect("popup submenu");
                let idx = sub.indexOfItemWithTitle(&NSString::from_str(NESTED_ITEM));
                assert!(idx >= 0, "nested item missing");
                sub.performActionForItemAtIndex(idx);
            } else {
                let idx = menu.indexOfItemWithTitle(&NSString::from_str(TOP_ITEM));
                assert!(idx >= 0, "top item missing");
                menu.performActionForItemAtIndex(idx);
            }
        });
        let close_menu = Main(menu);
        after(150, move || {
            let menu = close_menu.get();
            if TRACKING.load(Ordering::SeqCst) && SELECT_COUNT.load(Ordering::SeqCst) > 0 {
                FIRED_DURING_TRACKING.store(true, Ordering::SeqCst);
            }
            menu.cancelTracking();
        });
    });
    let end_block = RcBlock::new(move |note: NonNull<NSNotification>| {
        // SAFETY: AppKit passes a valid NSNotification whose object is the tracking NSMenu.
        let obj = unsafe { note.as_ref().object() };
        let Some(menu) = obj.and_then(|o| o.downcast::<NSMenu>().ok()) else {
            return;
        };
        if menu.indexOfItemWithTitle(&NSString::from_str(marker_title)) < 0 {
            return;
        }
        TRACKING.store(false, Ordering::SeqCst);
    });
    // SAFETY: AppKit notification names are static constants; observers are removed below.
    let (begin_obs, end_obs) = unsafe {
        (
            center.addObserverForName_object_queue_usingBlock(
                Some(NSMenuDidBeginTrackingNotification),
                None,
                None,
                &begin_block,
            ),
            center.addObserverForName_object_queue_usingBlock(
                Some(NSMenuDidEndTrackingNotification),
                None,
                None,
                &end_block,
            ),
        )
    };

    let window = new_window(mtm);
    let surface = platform::AppView::new(mtm, platform::AppOptions::default());
    window.setContentView(Some(&surface.view()));
    window.makeKeyAndOrderFront(None);
    surface.load(platform::App::Rust(platform::Root::of::<PopupApp>()));

    if case == 3 {
        until("cancelled popup tracking exit", || {
            SAW_TRACKING.load(Ordering::SeqCst) && !TRACKING.load(Ordering::SeqCst)
        });
        pump(0.1);
        assert_eq!(
            SELECT_COUNT.load(Ordering::SeqCst),
            0,
            "cancelled popup menu must not dispatch a selection"
        );
    } else {
        until("popup tracking and selection", || {
            SAW_TRACKING.load(Ordering::SeqCst)
                && !TRACKING.load(Ordering::SeqCst)
                && SELECT_COUNT.load(Ordering::SeqCst) == 1
                && POPUP_SETTLED.load(Ordering::SeqCst)
                && (case != 1 || panels(mtm) == 1)
        });
        assert!(
            !FIRED_DURING_TRACKING.load(Ordering::SeqCst),
            "on_select ran while NSMenu was still in modal tracking (case {case})"
        );
        assert!(
            !SELECT_SAW_TRACKING.load(Ordering::SeqCst),
            "NSMenu tracking was still active when on_select ran (case {case})"
        );
        assert!(
            SELECT_BEFORE_SETTLE.load(Ordering::SeqCst),
            "on_select must run before popup_menu_at resolves (case {case})"
        );
        assert_eq!(
            SELECT_COUNT.load(Ordering::SeqCst),
            1,
            "on_select ran more than once (case {case})"
        );
        if case == 1 {
            assert_eq!(panels(mtm), 1, "NSOpenPanel did not open from on_select");
        }
    }

    // SAFETY: registered above in this function.
    unsafe {
        center.removeObserver(begin_obs.as_ref());
        center.removeObserver(end_obs.as_ref());
    }
    surface.stop();
    if case == 1 {
        until("the panel gone after stop", || panels(mtm) == 0);
    }
    window.close();
}

/// Runs after `window_press::run`, which launched the application.
pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    run_case(mtm, 1, TOP_ITEM);
    run_case(mtm, 2, SUBMENU_TITLE);
    run_case(mtm, 3, CANCEL_ITEM);
    println!("popup menu dispatch: items run after AppKit menu tracking exits");
}
