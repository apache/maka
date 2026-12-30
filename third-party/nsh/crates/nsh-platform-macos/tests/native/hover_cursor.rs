//! Hover cursors across nested views inside overlays and popovers stay
//! synchronized with tracking-area cursor updates and style/prop commits
//! without requiring Accessibility permission.
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSCursor, NSEvent, NSEventMask,
        NSEventModifierFlags, NSEventType, NSGraphicsContext, NSTrackingAreaOptions, NSView,
        NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSRunLoop, NSSize, NSString,
    },
};

static POPOVER_STYLE_DEFAULT: AtomicBool = AtomicBool::new(false);
static CHILD_BLOCKED: AtomicBool = AtomicBool::new(false);

#[component]
fn Scene() -> impl IntoElement {
    let default_cursor = signal(false);
    let child_blocked = signal(false);
    let panning = signal(false);
    // A terminal-like view: Command held over it opens the hand, its own
    // press handler closes it (no `active` style, so it tracks no PRESSED).
    let hand = signal(Cursor::Text);
    set_interval(Duration::from_millis(5), move || {
        default_cursor.set(POPOVER_STYLE_DEFAULT.load(Ordering::SeqCst));
        child_blocked.set(CHILD_BLOCKED.load(Ordering::SeqCst));
    });
    view().size_full().bg(rgb(0xffffff)).child(
        nsh_core::element::overlay().child(
            view()
                .absolute()
                .left(px(40.0))
                .top(px(40.0))
                .w(px(280.0))
                .h(px(160.0))
                .bg(rgb(0xf8fafc))
                // Outer link container with nested child + label + dynamic badge.
                .child(
                    view()
                        .test_id("popover-link")
                        .w(px(260.0))
                        .h(px(56.0))
                        .p_2()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .cursor(Cursor::Pointer)
                        .style_when(move || default_cursor.get(), |s| s.cursor(Cursor::Default))
                        .hover(|s| s.bg(rgb(0xe2e8f0)))
                        .child(
                            view()
                                .w(px(28.0))
                                .h(px(28.0))
                                .hover(|s| s.bg(rgb(0xcbd5e1))),
                        )
                        .child(
                            view()
                                .flex_1()
                                .h(px(28.0))
                                .justify_center()
                                .child(text("Nested popover link")),
                        )
                        .child(
                            view()
                                .w(px(48.0))
                                .h(px(24.0))
                                .cursor(Cursor::Grab)
                                .active(|s| s.cursor(Cursor::Grabbing))
                                .on_press(|| {})
                                .child(
                                    view()
                                        .test_id("grab-action")
                                        .absolute()
                                        .right(px(0.0))
                                        .w(px(12.0))
                                        .h_full()
                                        .cursor(Cursor::Pointer)
                                        .on_press(|| {}),
                                )
                                .pointer_events(move || {
                                    if child_blocked.get() {
                                        PointerEvents::None
                                    } else {
                                        PointerEvents::Auto
                                    }
                                }),
                        ),
                )
                // A native pan that closes the hand only once it starts.
                .child(
                    view()
                        .test_id("pan-grab")
                        .w(px(120.0))
                        .h(px(40.0))
                        .bg(rgb(0xe2e8f0))
                        .style_when(move || panning.get(), |s| s.cursor(Cursor::Grabbing))
                        .on_pan_start(move |_: &PanEvent| panning.set(true))
                        .on_pan_end(move |_: &PanEvent| panning.set(false)),
                )
                .child(
                    view()
                        .test_id("handler-grab")
                        .w(px(120.0))
                        .h(px(40.0))
                        .bg(rgb(0xcbd5e1))
                        .cursor(move || hand.get())
                        .on_mouse_move(move |e: &MouseEvent| {
                            if e.pressed_button.is_none() {
                                hand.set(if e.modifiers.cmd {
                                    Cursor::Grab
                                } else {
                                    Cursor::Text
                                });
                            }
                        })
                        .on_press_down(move |e: &PressEvent| {
                            if e.modifiers.cmd {
                                hand.set(Cursor::Grabbing);
                            }
                        })
                        .on_mouse_up(move |e: &MouseEvent| {
                            hand.set(if e.modifiers.cmd {
                                Cursor::Grab
                            } else {
                                Cursor::Text
                            });
                        }),
                ),
        ),
    )
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("main thread");
    NSApplication::sharedApplication(mtm).finishLaunching();

    // SAFETY: created and retained on the main thread until closed.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(160.0, 200.0), NSSize::new(420.0, 300.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained window lives until closed below.
    unsafe { window.setReleasedWhenClosed(false) };
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (420, 300),
            ..Default::default()
        },
    );
    let container = app.view();
    window.setContentView(Some(&container));
    app.load(platform::App::Rust(platform::Root::of::<Scene>()));
    window.orderFront(None);

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        pump_ms(10);
        if let Some(root) = container.subviews().firstObject() {
            let areas = root.trackingAreas();
            let has_cursor_update = (0..areas.count()).any(|i| {
                areas
                    .objectAtIndex(i)
                    .options()
                    .contains(NSTrackingAreaOptions::CursorUpdate)
            });
            if has_cursor_update {
                break;
            }
        }
    }
    let root = container.subviews().firstObject().expect("surface root");
    let areas = root.trackingAreas();
    assert!(
        (0..areas.count()).any(|i| areas
            .objectAtIndex(i)
            .options()
            .contains(NSTrackingAreaOptions::CursorUpdate)),
        "root tracking area must opt into AppKit CursorUpdate notifications"
    );

    let win_point = |x: f64, y_from_top: f64| -> NSPoint {
        let local = NSPoint::new(x, y_from_top);
        root.convertPoint_toView(local, None)
    };
    let send_mouse_with = |ty: NSEventType, x: f64, y: f64, flags: NSEventModifierFlags| {
        let event_ty = match ty {
            NSEventType::LeftMouseDown
            | NSEventType::LeftMouseUp
            | NSEventType::LeftMouseDragged => ty,
            _ => NSEventType::MouseMoved,
        };
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            event_ty,
            win_point(x, y),
            flags,
            0.0,
            window.windowNumber(),
            None::<&NSGraphicsContext>,
            0,
            0,
            0.0,
        )
        .expect("synthetic NSEvent");
        match ty {
            NSEventType::LeftMouseDown => root.mouseDown(&event),
            NSEventType::LeftMouseUp => root.mouseUp(&event),
            NSEventType::LeftMouseDragged => root.mouseDragged(&event),
            NSEventType::MouseMoved => root.mouseMoved(&event),
            NSEventType::MouseEntered => root.mouseEntered(&event),
            NSEventType::CursorUpdate => root.cursorUpdate(&event),
            _ => unreachable!(),
        }
    };
    let send_mouse =
        |ty: NSEventType, x: f64, y: f64| send_mouse_with(ty, x, y, NSEventModifierFlags::empty());
    // A modifier key's `flagsChanged`, through the application's queue as
    // AppKit delivers it (its local monitors see it there).
    let flags_changed = |flags: NSEventModifierFlags| {
        let app = NSApplication::sharedApplication(mtm);
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::FlagsChanged,
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            window.windowNumber(),
            None::<&NSGraphicsContext>,
            &NSString::new(),
            &NSString::new(),
            false,
            55,
        )
        .expect("synthetic flagsChanged");
        app.postEvent_atStart(&event, false);
        let until = NSDate::dateWithTimeIntervalSinceNow(0.05);
        // SAFETY: drains the event just posted on the main thread.
        while let Some(event) = unsafe {
            app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&until),
                NSDefaultRunLoopMode,
                true,
            )
        } {
            app.sendEvent(&event);
        }
    };

    let mount_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < mount_deadline {
        if let Some(link) = find(&root, "popover-link")
            && link.frame().size.width > 0.0
        {
            break;
        }
        pump_ms(10);
    }
    assert!(
        find(&root, "popover-link").is_some_and(|v| v.frame().size.width > 0.0),
        "popover link did not mount in time"
    );

    let pointer = NSCursor::pointingHandCursor();
    let grab = NSCursor::openHandCursor();
    let arrow = NSCursor::arrowCursor();

    send_mouse(NSEventType::MouseEntered, 56.0, 62.0);
    assert_eq!(NSCursor::currentCursor(), pointer);
    for (x, y) in [(58.0, 62.0), (140.0, 62.0), (80.0, 62.0), (200.0, 62.0)] {
        send_mouse(NSEventType::MouseMoved, x, y);
        assert_eq!(
            NSCursor::currentCursor(),
            pointer,
            "nested move to ({x}, {y}) must keep pointingHandCursor"
        );
        // Simulate AppKit resetting cursor rects to arrow before delivering cursorUpdate:.
        arrow.set();
        send_mouse(NSEventType::CursorUpdate, x, y);
        assert_eq!(
            NSCursor::currentCursor(),
            pointer,
            "cursorUpdate: at ({x}, {y}) must restore pointingHandCursor"
        );
    }

    POPOVER_STYLE_DEFAULT.store(true, Ordering::SeqCst);
    let style_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < style_deadline && NSCursor::currentCursor() != arrow {
        pump_ms(10);
    }
    assert_eq!(
        NSCursor::currentCursor(),
        arrow,
        "ViewStyle cursor change under pointer must update immediately"
    );
    POPOVER_STYLE_DEFAULT.store(false, Ordering::SeqCst);
    let restore_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < restore_deadline && NSCursor::currentCursor() != pointer {
        pump_ms(10);
    }
    assert_eq!(NSCursor::currentCursor(), pointer);

    send_mouse(NSEventType::MouseMoved, 260.0, 62.0);
    assert_eq!(NSCursor::currentCursor(), grab);
    // A stationary press must show the active cursor without a drag or a JS responder.
    for (event, expected) in [
        (NSEventType::LeftMouseDown, NSCursor::closedHandCursor()),
        (NSEventType::LeftMouseUp, NSCursor::openHandCursor()),
    ] {
        send_mouse(event, 260.0, 62.0);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && NSCursor::currentCursor() != expected {
            pump_ms(10);
        }
        assert_eq!(NSCursor::currentCursor(), expected, "after {event:?}");
    }
    // A button inside the pressed grab view keeps its own cursor.
    let child = find(&root, "grab-action").expect("nested button");
    let point = child.convertPoint_toView(NSPoint::new(5.0, 6.0), Some(&root));
    send_mouse(NSEventType::MouseMoved, point.x, point.y);
    send_mouse(NSEventType::LeftMouseDown, point.x, point.y);
    let deadline = Instant::now() + Duration::from_millis(100);
    while Instant::now() < deadline {
        pump_ms(10);
        assert_eq!(NSCursor::currentCursor(), pointer, "pressed nested button");
    }
    send_mouse(NSEventType::LeftMouseUp, point.x, point.y);
    send_mouse(NSEventType::MouseMoved, 260.0, 62.0);
    CHILD_BLOCKED.store(true, Ordering::SeqCst);
    let props_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < props_deadline && NSCursor::currentCursor() != pointer {
        pump_ms(10);
    }
    assert_eq!(
        NSCursor::currentCursor(),
        pointer,
        "ViewProps pointerEvents change under pointer must refresh cursor immediately"
    );

    // A native pan whose view switches to the closed hand from
    // `on_pan_start` shows it during the pan, even away from the view, and
    // the release shows the cursor underneath again.
    let closed = NSCursor::closedHandCursor();
    let wait_for = |expected: &Retained<NSCursor>, when: &str| {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && NSCursor::currentCursor() != *expected {
            pump_ms(10);
        }
        assert_eq!(NSCursor::currentCursor(), *expected, "{when}");
    };
    let pan = find(&root, "pan-grab").expect("pan view");
    let start = pan.convertPoint_toView(NSPoint::new(20.0, 20.0), Some(&root));
    send_mouse(NSEventType::MouseMoved, start.x, start.y);
    assert_eq!(NSCursor::currentCursor(), arrow, "hovering the pan view");
    send_mouse(NSEventType::LeftMouseDown, start.x, start.y);
    for dx in [4.0, 8.0, 12.0, 16.0] {
        send_mouse(NSEventType::LeftMouseDragged, start.x + dx, start.y);
        pump_ms(10);
    }
    wait_for(&closed, "during the pan");
    // Off the pan view, an AppKit cursor update keeps the pan's hand.
    send_mouse(NSEventType::LeftMouseDragged, start.x + 200.0, start.y);
    arrow.set();
    send_mouse(NSEventType::CursorUpdate, start.x + 200.0, start.y);
    assert_eq!(NSCursor::currentCursor(), closed, "pan away from its view");
    send_mouse(NSEventType::LeftMouseDragged, start.x + 16.0, start.y);
    send_mouse(NSEventType::LeftMouseUp, start.x + 16.0, start.y);
    wait_for(&arrow, "after the pan");

    // A view whose own handlers switch its cursor (Command held: open hand,
    // its press: closed hand) without an `active` style: the closed hand
    // shows for the whole press, even off the view, and the release shows
    // the open hand again (Nex's pane drag).
    let ibeam = NSCursor::IBeamCursor();
    let handler = find(&root, "handler-grab").expect("handler view");
    let start = handler.convertPoint_toView(NSPoint::new(20.0, 20.0), Some(&root));
    let cmd = NSEventModifierFlags::Command;
    send_mouse_with(
        NSEventType::MouseMoved,
        start.x,
        start.y,
        NSEventModifierFlags::empty(),
    );
    wait_for(&ibeam, "hovering the handler view");
    // Command going down with the mouse still opens the hand.
    flags_changed(cmd);
    wait_for(&grab, "Command pressed with the mouse still");
    flags_changed(NSEventModifierFlags::empty());
    wait_for(&ibeam, "Command let go with the mouse still");
    send_mouse_with(NSEventType::MouseMoved, start.x + 2.0, start.y, cmd);
    wait_for(&grab, "Command held over the handler view");
    send_mouse_with(NSEventType::LeftMouseDown, start.x + 2.0, start.y, cmd);
    wait_for(&closed, "pressed with Command");
    for dx in [4.0, 8.0, 40.0, 200.0] {
        send_mouse_with(NSEventType::LeftMouseDragged, start.x + dx, start.y, cmd);
        pump_ms(10);
        assert_eq!(
            NSCursor::currentCursor(),
            closed,
            "dragged {dx} with Command"
        );
    }
    arrow.set();
    send_mouse_with(NSEventType::CursorUpdate, start.x + 200.0, start.y, cmd);
    assert_eq!(
        NSCursor::currentCursor(),
        closed,
        "cursor update during the drag"
    );
    send_mouse_with(NSEventType::LeftMouseDragged, start.x + 10.0, start.y, cmd);
    send_mouse_with(NSEventType::LeftMouseUp, start.x + 10.0, start.y, cmd);
    wait_for(&grab, "released with Command");
    send_mouse_with(
        NSEventType::MouseMoved,
        start.x + 12.0,
        start.y,
        NSEventModifierFlags::empty(),
    );
    wait_for(&ibeam, "Command let go");

    send_mouse(NSEventType::CursorUpdate, 10.0, 10.0);
    assert_eq!(NSCursor::currentCursor(), arrow);

    arrow.set();
    window.close();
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

fn pump_ms(ms: u64) {
    let until = NSDate::dateWithTimeIntervalSinceNow(ms as f64 / 1000.0);
    unsafe {
        NSRunLoop::currentRunLoop().runMode_beforeDate(NSDefaultRunLoopMode, &until);
    }
}
