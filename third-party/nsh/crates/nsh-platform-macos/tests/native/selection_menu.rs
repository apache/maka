//! A secondary click's Copy and Select All act on what was clicked, not on
//! text selected elsewhere, and no key binding of the focused view answers
//! for them (#7677): in a selectable view with the system's menu, in one
//! with a `context_menu` of its own, and on selectable text alone.
//!
//! ```sh
//! NSH_SELECTION_MENU_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
//! ```

use std::{
    cell::Cell,
    ptr::NonNull,
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use block2::RcBlock;
use nsh_core::{desktop::MenuRole, element::desktop::MenuItem, keymap::When, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, rc::Retained, runtime::Sel, sel},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent, NSEventMask,
        NSEventModifierFlags, NSEventType, NSMenu, NSMenuDidBeginTrackingNotification,
        NSPasteboard, NSPasteboardTypeString, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSNotification, NSNotificationCenter, NSPoint, NSProcessInfo,
        NSRect, NSSize, NSString,
    },
};

/// What each selectable view last told it has selected.
static SELECTED: Mutex<[String; 2]> = Mutex::new([String::new(), String::new()]);
/// How often the focused view's bindings of Cmd+C and Cmd+A ran.
static BOUND: AtomicU32 = AtomicU32::new(0);

/// The window's content size.
const SIZE: (f64, f64) = (400.0, 200.0);
/// The height of each row of the page.
const ROW: f64 = 40.0;

/// The rows of the page.
const SYSTEM: f64 = 0.0;
const OWN: f64 = 1.0;
const TEXT: f64 = 2.0;
const PAD: f64 = 3.0;

#[component]
fn Page() -> impl IntoElement {
    for key in ["mod+c", "mod+a"] {
        on_key_with(
            key,
            KeyOptions {
                when: When::NotEditing,
                ..Default::default()
            },
            |_| {
                BOUND.fetch_add(1, Ordering::SeqCst);
            },
        );
    }
    let row = || view().h(px(ROW as f32));
    let area = move |i: usize| {
        row()
            .selectable(true)
            .on_text_selection_change(move |e: &TextSelectionEvent| {
                SELECTED.lock().unwrap()[i].clone_from(&e.text);
            })
    };
    view()
        .flex_1()
        .child(area(0).child(text("alpha beta").select_text()))
        .child(
            area(1)
                .context_menu(vec![
                    MenuItem::role(MenuRole::Copy),
                    MenuItem::role(MenuRole::SelectAll),
                ])
                .child(text("gamma delta")),
        )
        .child(row().child(text("epsilon zeta").select_text()))
        .child(row().focusable(true).on_press(|| {}))
}

fn pump(ms: u64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let deadline = Instant::now() + Duration::from_millis(ms);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { NSDefaultRunLoopMode };
    while Instant::now() < deadline {
        if let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&NSDate::dateWithTimeIntervalSinceNow(0.005)),
            mode,
            true,
        ) {
            app.sendEvent(&event);
        }
    }
}

fn settles(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        pump(20);
    }
}

/// Sends a mouse event at `x` in row `row` through the application, whose
/// current event a context menu opens from.
fn mouse(window: &NSWindow, kind: NSEventType, x: f64, row: f64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let event: Retained<NSEvent> = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        NSPoint::new(x, SIZE.1 - row * ROW - 9.0),
        NSEventModifierFlags::empty(),
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        0,
        1,
        1.0,
    )
    .unwrap();
    app.postEvent_atStart(&event, false);
    pump(30);
}

fn click(window: &NSWindow, row: f64) {
    mouse(window, NSEventType::LeftMouseDown, 5.0, row);
    mouse(window, NSEventType::LeftMouseUp, 5.0, row);
}

/// Drags over the whole text of row `row`.
fn drag(window: &NSWindow, row: f64) {
    mouse(window, NSEventType::LeftMouseDown, 0.0, row);
    mouse(window, NSEventType::LeftMouseDragged, 100.0, row);
    mouse(window, NSEventType::LeftMouseDragged, 300.0, row);
    mouse(window, NSEventType::LeftMouseUp, 300.0, row);
}

/// A menu carried into a main queue step.
struct Open(Retained<NSMenu>);
// SAFETY: only touched on the main thread, where the main queue runs.
unsafe impl Send for Open {}

impl Open {
    fn get(self) -> Retained<NSMenu> {
        self.0
    }
}

/// Opens the menu of row `row` with a secondary click and chooses the item
/// of `action`; whether that item was enabled.
fn choose(window: &NSWindow, row: f64, action: Sel) -> bool {
    thread_local!(static ENABLED: Cell<Option<bool>> = const { Cell::new(None) });
    let center = NSNotificationCenter::defaultCenter();
    let block = RcBlock::new(move |note: NonNull<NSNotification>| {
        // SAFETY: AppKit passes a valid notification whose object is the menu.
        let menu = unsafe { note.as_ref().object() }
            .and_then(|o| o.downcast::<NSMenu>().ok())
            .expect("a menu");
        let open = Open(menu);
        // Once the menu tracks: a cancel before that is lost.
        let step = move || {
            let menu = open.get();
            let item = menu
                .itemArray()
                .iter()
                .position(|item| item.action() == Some(action))
                .expect("the item") as isize;
            let enabled = menu.itemAtIndex(item).unwrap().isEnabled();
            ENABLED.set(Some(enabled));
            if enabled {
                menu.performActionForItemAtIndex(item);
            }
            menu.cancelTracking();
        };
        dispatch2::DispatchQueue::main()
            .after(dispatch2::DispatchTime::NOW.time(50_000_000), step)
            .expect("a main queue step");
    });
    // SAFETY: the notification's name is a constant; removed below.
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSMenuDidBeginTrackingNotification),
            None,
            None,
            &block,
        )
    };
    mouse(window, NSEventType::RightMouseDown, 5.0, row);
    mouse(window, NSEventType::RightMouseUp, 5.0, row);
    pump(50);
    // SAFETY: added above.
    unsafe { center.removeObserver(observer.as_ref()) };
    ENABLED.take().expect("the click opened a menu")
}

fn selected(i: usize) -> String {
    SELECTED.lock().unwrap()[i].clone()
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(120.0, 120.0), NSSize::new(SIZE.0, SIZE.1)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH selection menu"));
    let surface = platform::AppView::new(mtm, platform::AppOptions::default());
    window.setContentView(Some(&surface.view()));
    window.makeKeyAndOrderFront(None);
    surface.load(platform::App::Rust(platform::Root::of::<Page>()));
    pump(500);

    let board = NSPasteboard::generalPasteboard();
    // SAFETY: AppKit's immutable pasteboard type.
    let string = unsafe { NSPasteboardTypeString };
    let saved = board.stringForType(string);
    let copied = || board.stringForType(string).map(|s| s.to_string());

    // Nothing was ever pressed: Select All selects what is clicked, Copy
    // has nothing to copy. The focused view binds both keys.
    click(&window, PAD);
    assert!(!choose(&window, SYSTEM, sel!(copy:)), "Copy of nothing");
    assert!(choose(&window, SYSTEM, sel!(selectAll:)));
    settles("Select All of the clicked view", || {
        selected(0) == "alpha beta"
    });
    assert!(choose(&window, SYSTEM, sel!(copy:)));
    assert_eq!(copied().as_deref(), Some("alpha beta"));

    // The first view keeps its selection as the second's menu opens, whose
    // Copy is not about it; Select All moves the selection.
    assert!(
        !choose(&window, OWN, sel!(copy:)),
        "Copy of another view's selection"
    );
    assert_eq!(selected(0), "alpha beta");
    assert!(choose(&window, OWN, sel!(selectAll:)));
    settles("Select All of the second view", || {
        selected(1) == "gamma delta" && selected(0).is_empty()
    });
    assert!(choose(&window, OWN, sel!(copy:)));
    assert_eq!(copied().as_deref(), Some("gamma delta"));

    // Selectable text alone.
    assert!(
        !choose(&window, TEXT, sel!(copy:)),
        "Copy of another view's selection on a text"
    );
    assert!(choose(&window, TEXT, sel!(selectAll:)));
    settles("the view's selection ends", || selected(1).is_empty());
    assert!(choose(&window, TEXT, sel!(copy:)));
    assert_eq!(copied().as_deref(), Some("epsilon zeta"));

    // A drag's selection copies too, and the bindings stayed out of it.
    drag(&window, SYSTEM);
    let dragged = selected(0);
    assert!(!dragged.is_empty(), "the drag selected nothing");
    assert!(choose(&window, SYSTEM, sel!(copy:)));
    assert_eq!(copied(), Some(dragged));
    assert_eq!(
        BOUND.load(Ordering::SeqCst),
        0,
        "a key binding of the focused view took a menu item"
    );

    board.clearContents();
    if let Some(saved) = saved {
        board.setString_forType(&saved, string);
    }
    surface.stop();
    window.close();
    println!("selection menu: Copy and Select All act on what was clicked");
}
