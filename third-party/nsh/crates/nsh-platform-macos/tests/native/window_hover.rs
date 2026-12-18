//! Hover in the main surface and in `window()` content. Inspect AppKit's
//! tracking areas too: the test agent's hover bypasses those areas.
//! This check moves the system pointer and needs an unlocked desktop and
//! permission to post input events.

use std::{
    rc::Rc,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{
    access::{Capabilities, WindowsGrant},
    desktop::{WindowAttributes, WindowPointerEvents},
    element::desktop,
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSCursor, NSEvent, NSEventMask,
        NSEventModifierFlags, NSEventType, NSScreen, NSTrackingAreaOptions, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSSize, NSString,
    },
};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{CGEvent, CGEventTapLocation, CGEventType, CGMouseButton};

static ENTERS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static LEAVES: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static BOX_NONE: AtomicBool = AtomicBool::new(false);
static SHIFTED: AtomicBool = AtomicBool::new(false);
static OWN_HIDDEN: AtomicBool = AtomicBool::new(false);
static MAIN_PULSE: AtomicBool = AtomicBool::new(false);
static MAIN_MOVES: AtomicUsize = AtomicUsize::new(0);
static MAIN_CMD_MOVES: AtomicUsize = AtomicUsize::new(0);
static PRESS_DOWNS: AtomicUsize = AtomicUsize::new(0);

const CASES: [&str; 6] = [
    "ignored",
    "stale_exit",
    "hide_clears",
    "drag_exit_hide",
    "miniaturize_clears",
    "leave",
];

fn target() -> View {
    view()
        .absolute()
        .top(px(60.0))
        .w(px(200.0))
        .h(px(120.0))
        .test_id("hover-target")
        .bg(rgb(0xdbeafe))
}

fn observe_hover(index: usize, view: View) -> View {
    let hovered = signal(false);
    view.on_mouse_enter(move |_: &MouseEvent| {
        hovered.set(true);
        ENTERS[index].fetch_add(1, Ordering::SeqCst);
    })
    .on_mouse_leave(move |_: &MouseEvent| {
        hovered.set(false);
        LEAVES[index].fetch_add(1, Ordering::SeqCst);
    })
    .child(text(move || {
        if hovered.get() {
            "Pointer inside"
        } else {
            "Pointer outside"
        }
    }))
}

#[component]
fn HoverWindows() -> impl IntoElement {
    view()
        .size_full()
        .child(observe_hover(0, target().left(px(100.0))))
        .child(
            desktop::window()
                .id("hover-window")
                .title("NSH secondary hover")
                .default_size(size(px(400.0), px(240.0)))
                .content(|| {
                    view()
                        .size_full()
                        .child(observe_hover(1, target().left(px(100.0))))
                }),
        )
}

fn regression_target() -> impl IntoElement {
    let shifted = signal(false);
    set_interval(Duration::from_millis(5), move || {
        shifted.set(SHIFTED.load(Ordering::SeqCst));
    });
    let target = target()
        .left(move || px(if shifted.get() { 245.0 } else { 100.0 }))
        .cursor(Cursor::Pointer)
        .on_press_down(|| {
            PRESS_DOWNS.fetch_add(1, Ordering::SeqCst);
        });
    observe_hover(1, target)
}

#[component]
fn HoverRegressionWindows() -> impl IntoElement {
    let box_none = signal(false);
    let pulse = signal(false);
    set_interval(Duration::from_millis(5), move || {
        box_none.set(BOX_NONE.load(Ordering::SeqCst));
        pulse.set(MAIN_PULSE.load(Ordering::SeqCst));
    });
    let main = target()
        .left(px(100.0))
        .bg(move || {
            if pulse.get() {
                rgb(0xbfdbfe)
            } else {
                rgb(0xdbeafe)
            }
        })
        .cursor(Cursor::Text)
        .on_mouse_move(|e: &MouseEvent| {
            MAIN_MOVES.fetch_add(1, Ordering::SeqCst);
            if e.modifiers.cmd {
                MAIN_CMD_MOVES.fetch_add(1, Ordering::SeqCst);
            }
        });
    view().size_full().child(observe_hover(0, main)).child(
        desktop::window()
            .id("hover-window")
            .title("NSH secondary hover")
            .default_size(size(px(400.0), px(240.0)))
            .attributes(move || {
                let mut a = WindowAttributes::default();
                a.pointer_events = Some(if box_none.get() {
                    WindowPointerEvents::BoxNone
                } else {
                    WindowPointerEvents::Auto
                });
                a
            })
            .content(|| {
                let win = desktop::current_window();
                let was_hidden = std::cell::Cell::new(false);
                set_interval(Duration::from_millis(5), move || {
                    let hidden = OWN_HIDDEN.load(Ordering::SeqCst);
                    if hidden != was_hidden.replace(hidden) {
                        if hidden {
                            win.hide();
                        } else {
                            win.show();
                        }
                    }
                });
                view()
                    .size_full()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(regression_target())
            }),
    )
}

fn dispatch(ms: u64) {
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
        app.updateWindows();
    }
}

fn find(view: &NSView) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|id| id.to_string() == "hover-target")
    {
        return Some(Retained::from(view));
    }
    view.subviews().iter().find_map(|child| find(&child))
}

fn move_mouse(window: &NSWindow, at: NSPoint) {
    let screen = window.convertPointToScreen(at);
    let height = NSScreen::screens(MainThreadMarker::from(window))
        .firstObject()
        .unwrap()
        .frame()
        .size
        .height;
    let event = CGEvent::new_mouse_event(
        None,
        CGEventType::MouseMoved,
        CGPoint::new(screen.x, height - screen.y),
        CGMouseButton::Left,
    )
    .unwrap();
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    dispatch(100);
}

fn target_in(window: &NSWindow) -> Retained<NSView> {
    find(&window.contentView().expect("window content")).expect("hover target")
}

fn center(window: &NSWindow) -> NSPoint {
    let view = target_in(window);
    view.convertPoint_toView(view.bounds().mid(), None)
}

fn tracking_root(window: &NSWindow) -> Retained<NSView> {
    let mut view = target_in(window);
    loop {
        if view.trackingAreas().iter().any(|area| {
            area.options()
                .contains(NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::MouseMoved)
        }) {
            return view;
        }
        // SAFETY: the mounted view's superview is alive on the main thread.
        view = unsafe { view.superview() }.expect("the NSH root owns a tracking area");
    }
}

fn mouse(window: &NSWindow, kind: NSEventType, at: NSPoint) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind, at, NSEventModifierFlags::empty(), NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(), None, 0, 1, 0.0,
    )
    .expect("synthetic mouse event")
}

fn crossing(window: &NSWindow, kind: NSEventType, at: NSPoint) -> Retained<NSEvent> {
    // SAFETY: synthetic tracking events have no tracking user data.
    unsafe {
        NSEvent::enterExitEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_trackingNumber_userData(
            kind, at, NSEventModifierFlags::empty(),
            NSProcessInfo::processInfo().systemUptime(), window.windowNumber(), None,
            0, 0, std::ptr::null_mut(),
        )
    }
    .expect("synthetic tracking event")
}

/// Lets mount batches and events reach the Rust app without dispatching
/// the AppKit queue. The cases below choose when tracking callbacks arrive.
fn until(message: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !done() {
        assert!(Instant::now() < deadline, "{message}");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

fn send_move(window: &NSWindow, root: &NSView, at: NSPoint) {
    root.mouseMoved(&mouse(window, NSEventType::MouseMoved, at));
}

fn main_move(window: &NSWindow, root: &NSView, at: NSPoint) {
    let moves = MAIN_MOVES.load(Ordering::SeqCst);
    send_move(window, root, at);
    until("the main view heard the move", || {
        MAIN_MOVES.load(Ordering::SeqCst) > moves
    });
}

fn flags_changed(window: &NSWindow, flags: NSEventModifierFlags) -> Retained<NSEvent> {
    NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::FlagsChanged,
        NSPoint::new(0.0, 0.0),
        flags,
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        &NSString::new(),
        &NSString::new(),
        false,
        55, // Left Command
    )
    .expect("synthetic flagsChanged event")
}

fn check(app: &NSApplication, main: &NSWindow, own: &NSWindow, case: &str) {
    let a = tracking_root(own);
    let b = tracking_root(main);
    let a_on = center(own);
    let b_on = center(main);

    match case {
        "ignored" => {
            own.setIgnoresMouseEvents(true);
            main_move(main, &b, b_on);
            let enters = ENTERS[1].load(Ordering::SeqCst);
            let leaves = LEAVES[0].load(Ordering::SeqCst);
            let cursor = NSCursor::currentCursor();
            send_move(own, &a, a_on);
            a.mouseEntered(&crossing(own, NSEventType::MouseEntered, a_on));
            a.mouseExited(&crossing(own, NSEventType::MouseExited, a_on));
            a.cursorUpdate(&mouse(own, NSEventType::MouseMoved, a_on));
            let cursor_after = NSCursor::currentCursor();
            main_move(main, &b, b_on);
            assert_eq!(
                ENTERS[1].load(Ordering::SeqCst),
                enters,
                "ignored window entered"
            );
            assert_eq!(
                LEAVES[0].load(Ordering::SeqCst),
                leaves,
                "ignored move cleared the main hover"
            );
            assert_eq!(cursor_after, cursor, "ignored window changed the cursor");
            own.setIgnoresMouseEvents(false);
        }
        "stale_exit" => {
            let own_enters = ENTERS[1].load(Ordering::SeqCst);
            send_move(own, &a, a_on);
            until("the secondary view hovered", || {
                ENTERS[1].load(Ordering::SeqCst) > own_enters
            });
            a.cursorUpdate(&mouse(own, NSEventType::MouseMoved, a_on));
            assert_eq!(
                NSCursor::currentCursor(),
                NSCursor::pointingHandCursor(),
                "secondary target should show pointer cursor"
            );
            let own_leaves = LEAVES[1].load(Ordering::SeqCst);
            let main_enters = ENTERS[0].load(Ordering::SeqCst);
            b.mouseEntered(&crossing(main, NSEventType::MouseEntered, b_on));
            main_move(main, &b, b_on);
            until("the main view hovered", || {
                ENTERS[0].load(Ordering::SeqCst) > main_enters
            });
            until("the secondary view left on cross-window enter", || {
                LEAVES[1].load(Ordering::SeqCst) > own_leaves
            });
            b.cursorUpdate(&mouse(main, NSEventType::MouseMoved, b_on));
            assert_eq!(
                NSCursor::currentCursor(),
                NSCursor::IBeamCursor(),
                "main target should show text cursor after crossing"
            );
            // A delayed exit from the old window must not clear the new window's hover,
            // cursor, or Command-modifier hover updates.
            let main_leaves = LEAVES[0].load(Ordering::SeqCst);
            let cmd_moves = MAIN_CMD_MOVES.load(Ordering::SeqCst);
            a.mouseExited(&crossing(own, NSEventType::MouseExited, a_on));
            dispatch(50);
            assert_eq!(
                LEAVES[0].load(Ordering::SeqCst),
                main_leaves,
                "delayed exit from the old window cleared the new window's hover"
            );
            b.cursorUpdate(&mouse(main, NSEventType::MouseMoved, b_on));
            assert_eq!(
                NSCursor::currentCursor(),
                NSCursor::IBeamCursor(),
                "delayed exit must preserve the new window's cursor"
            );
            app.sendEvent(&flags_changed(main, NSEventModifierFlags::Command));
            until(
                "Command flagsChanged updated hover on the surviving window",
                || MAIN_CMD_MOVES.load(Ordering::SeqCst) > cmd_moves,
            );
            app.sendEvent(&flags_changed(main, NSEventModifierFlags::empty()));
        }
        "hide_clears" => {
            let own_enters = ENTERS[1].load(Ordering::SeqCst);
            let main_enters = ENTERS[0].load(Ordering::SeqCst);
            send_move(own, &a, a_on);
            until("the secondary view hovered", || {
                ENTERS[1].load(Ordering::SeqCst) > own_enters
            });
            let own_leaves = LEAVES[1].load(Ordering::SeqCst);
            OWN_HIDDEN.store(true, Ordering::SeqCst);
            until("hiding the secondary window ended its hover", || {
                LEAVES[1].load(Ordering::SeqCst) > own_leaves
            });
            // A commit in the main window must not repick the hidden window's saved point.
            MAIN_PULSE.store(true, Ordering::SeqCst);
            dispatch(250);
            assert_eq!(
                ENTERS[0].load(Ordering::SeqCst),
                main_enters,
                "a repick after hiding the secondary window hovered the main window"
            );
            OWN_HIDDEN.store(false, Ordering::SeqCst);
            MAIN_PULSE.store(false, Ordering::SeqCst);
            until("the secondary window returned", || own.isVisible());
        }
        "drag_exit_hide" => {
            let own_enters = ENTERS[1].load(Ordering::SeqCst);
            send_move(own, &a, a_on);
            until("the secondary view hovered", || {
                ENTERS[1].load(Ordering::SeqCst) > own_enters
            });
            let downs = PRESS_DOWNS.load(Ordering::SeqCst);
            a.mouseDown(&mouse(own, NSEventType::LeftMouseDown, a_on));
            until("the secondary view took the press", || {
                PRESS_DOWNS.load(Ordering::SeqCst) > downs
            });
            // Exit during active capture clears saved pointer coordinates while keeping hover.
            let own_leaves = LEAVES[1].load(Ordering::SeqCst);
            a.mouseExited(&crossing(own, NSEventType::MouseExited, a_on));
            dispatch(30);
            assert_eq!(
                LEAVES[1].load(Ordering::SeqCst),
                own_leaves,
                "exit during capture must keep hover until hide"
            );
            // Hiding the window must still clear the retained hover even though `last` is None.
            OWN_HIDDEN.store(true, Ordering::SeqCst);
            until("hiding after drag exit ended hover", || {
                LEAVES[1].load(Ordering::SeqCst) > own_leaves
            });
            a.mouseUp(&mouse(own, NSEventType::LeftMouseUp, a_on));
            OWN_HIDDEN.store(false, Ordering::SeqCst);
            until("the secondary window returned", || own.isVisible());
        }
        "miniaturize_clears" => {
            let own_enters = ENTERS[1].load(Ordering::SeqCst);
            let main_enters = ENTERS[0].load(Ordering::SeqCst);
            send_move(own, &a, a_on);
            until("the secondary view hovered", || {
                ENTERS[1].load(Ordering::SeqCst) > own_enters
            });
            let own_leaves = LEAVES[1].load(Ordering::SeqCst);
            // Minimize natively via NSWindow (same path as title-bar button / menu / double-click).
            own.miniaturize(None);
            until("miniaturizing ended hover", || {
                LEAVES[1].load(Ordering::SeqCst) > own_leaves
            });
            MAIN_PULSE.store(true, Ordering::SeqCst);
            dispatch(250);
            assert_eq!(
                ENTERS[0].load(Ordering::SeqCst),
                main_enters,
                "a repick after miniaturizing hovered the main window"
            );
            MAIN_PULSE.store(false, Ordering::SeqCst);
            own.deminiaturize(None);
            until("the secondary window deminiaturized", || {
                !own.isMiniaturized()
            });
        }
        "leave" => {
            let enters = ENTERS[1].load(Ordering::SeqCst);
            move_mouse(own, a_on);
            BOX_NONE.store(true, Ordering::SeqCst);
            send_move(own, &a, a_on);
            let downs = PRESS_DOWNS.load(Ordering::SeqCst);
            a.mouseDown(&mouse(own, NSEventType::LeftMouseDown, a_on));
            until("the secondary view took the press", || {
                PRESS_DOWNS.load(Ordering::SeqCst) > downs
            });
            assert!(
                ENTERS[1].load(Ordering::SeqCst) > enters,
                "the captured view hovered"
            );
            // An exit during the capture leaves hover in place but removes
            // its saved point, so no later layout repick can end it.
            a.mouseExited(&crossing(own, NSEventType::MouseExited, a_on));
            let leaves = LEAVES[1].load(Ordering::SeqCst);
            SHIFTED.store(true, Ordering::SeqCst);
            until("the secondary window became click-through", || {
                own.ignoresMouseEvents()
            });
            until("the click-through transition did not end hover", || {
                LEAVES[1].load(Ordering::SeqCst) > leaves
            });
        }
        _ => panic!("unknown window hover check: {case}"),
    }
}

pub(super) fn run() {
    assert!(
        objc2_core_graphics::CGPreflightPostEventAccess(),
        "native hover check needs permission to post input events"
    );
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let case = std::env::var("NSH_WINDOW_HOVER_CHECK_ONLY").ok();
    match case.as_deref() {
        Some("system") => system_hover(&app),
        Some("1") | None => {
            system_hover(&app);
            regressions(&app, &CASES);
        }
        Some(case) => regressions(&app, &[case]),
    }
}

#[allow(clippy::field_reassign_with_default)]
fn mount(
    app: &NSApplication,
    root: platform::Root,
) -> (
    Retained<NSWindow>,
    Retained<NSWindow>,
    Rc<platform::AppView>,
) {
    let mtm = MainThreadMarker::from(app);
    // SAFETY: The window is created on the process main thread.
    let main = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(50.0, 300.0), NSSize::new(400.0, 240.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { main.setReleasedWhenClosed(false) };
    main.setTitle(&NSString::from_str("NSH main hover"));
    let mut options = platform::AppOptions::default();
    options.size = (400, 240);
    let surface = platform::AppView::new(mtm, options);
    main.setContentView(Some(&surface.view()));
    main.makeFirstResponder(Some(&surface.view()));
    surface.load(platform::App::Rust(root));
    main.makeKeyAndOrderFront(None);
    let deadline = Instant::now() + Duration::from_secs(5);
    let own = loop {
        dispatch(10);
        if let Some(window) = app.windows().iter().find(|w| {
            w.title().to_string() == "NSH secondary hover"
                && w.contentView().is_some_and(|v| find(&v).is_some())
        }) {
            break window;
        }
        assert!(Instant::now() < deadline, "secondary content must mount");
    };
    dispatch(200);
    own.setFrameOrigin(NSPoint::new(650.0, 300.0));
    dispatch(300);
    (main, own, surface)
}

#[allow(clippy::field_reassign_with_default)]
fn regressions(app: &NSApplication, cases: &[&str]) {
    BOX_NONE.store(false, Ordering::SeqCst);
    SHIFTED.store(false, Ordering::SeqCst);
    OWN_HIDDEN.store(false, Ordering::SeqCst);
    MAIN_PULSE.store(false, Ordering::SeqCst);
    // Click-through windows require an explicit overlay grant.
    let mut windows = WindowsGrant::default();
    windows.overlay = true;
    let mut capabilities = Capabilities::default();
    capabilities.windows = Some(windows);
    let root = platform::Root::of::<HoverRegressionWindows>().capabilities(capabilities);
    let (main, own, surface) = mount(app, root);
    for &case in cases {
        own.makeKeyAndOrderFront(None);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        move_mouse(&main, NSPoint::new(10.0, 10.0));
        check(app, &main, &own, case);
        println!("window hover {case}: ok");
    }
    surface.stop();
    main.close();
}

fn system_hover(app: &NSApplication) {
    let (main, own, surface) = mount(app, platform::Root::of::<HoverWindows>());
    for (index, window) in [(1, &*own), (0, &*main)] {
        window.makeKeyAndOrderFront(None);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        dispatch(100);
        let target = find(&window.contentView().unwrap()).unwrap();
        let mut ancestor = Some(target.clone());
        let mut areas = Vec::new();
        while let Some(view) = ancestor {
            areas.extend(view.trackingAreas().iter().map(|area| area.options()));
            // SAFETY: The mounted view's superview is alive on the main thread.
            ancestor = unsafe { view.superview() };
        }
        println!("hover window={index} native_tracking_options={areas:?}");
        move_mouse(window, NSPoint::new(10.0, 10.0));
        ENTERS[index].store(0, Ordering::SeqCst);
        LEAVES[index].store(0, Ordering::SeqCst);
        let rect = target.convertRect_toView(target.bounds(), None);
        move_mouse(window, NSPoint::new(rect.mid().x, rect.mid().y));
        dispatch(2000);
        move_mouse(window, NSPoint::new(10.0, 10.0));
        println!(
            "hover window={index} system_pointer enters={} leaves={}",
            ENTERS[index].load(Ordering::SeqCst),
            LEAVES[index].load(Ordering::SeqCst),
        );
    }
    surface.stop();
    main.close();
    for index in 0..2 {
        assert_eq!(
            ENTERS[index].load(Ordering::SeqCst),
            1,
            "window {index}: enter"
        );
        assert_eq!(
            LEAVES[index].load(Ordering::SeqCst),
            1,
            "window {index}: leave"
        );
    }
    println!("window hover system: ok");
}
