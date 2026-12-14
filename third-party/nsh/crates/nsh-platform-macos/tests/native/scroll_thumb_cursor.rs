//! The mouse over a scroll bar's thumb shows the arrow, not the content's
//! cursor under it, and keeps the arrow while it drags the thumb, even over
//! the content (#6001). The track past the thumb, which a press does not
//! grab, keeps the content's cursor. Read from a real `AppView` in a window.
//!
//! `NSH_SCROLL_THUMB_CURSOR_CHECK_ONLY=1` runs this check alone. A thumb
//! that is not showing takes no press, so with overlay scrollers (a
//! trackpad, or "Show scroll bars: When scrolling") the check covers the
//! hidden thumb only; pass `-AppleShowScrollBars Always` after `--ignored`
//! for the legacy scrollers that are always there.

use std::time::{Duration, Instant};

use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSCursor, NSEvent,
        NSEventModifierFlags, NSEventType, NSGraphicsContext, NSScroller, NSScrollerStyle, NSView,
        NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSRunLoop, NSSize},
};

/// The scroll view's size.
const W: f64 = 300.0;
const H: f64 = 240.0;

#[component]
fn Page() -> impl IntoElement {
    view().size_full().bg(rgb(0xffffff)).child(
        scroll()
            .test_id("lines")
            .w(px(W as f32))
            .h(px(H as f32))
            .child(view().cursor(Cursor::Text).children((0..200).map(|i| {
                view()
                    .h(px(20.0))
                    .child(text(format!("Line {i}")))
                    .into_element()
            }))),
    )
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
    // SAFETY: AppKit's immutable default run-loop mode, on the main thread.
    unsafe {
        NSRunLoop::currentRunLoop().runMode_beforeDate(NSDefaultRunLoopMode, &until);
    }
}

fn name(cursor: &NSCursor) -> &'static str {
    if *cursor == *NSCursor::arrowCursor() {
        "arrow"
    } else if *cursor == *NSCursor::IBeamCursor() {
        "I-beam"
    } else if *cursor == *NSCursor::closedHandCursor() {
        "closed hand"
    } else if *cursor == *NSCursor::pointingHandCursor() {
        "pointing hand"
    } else {
        "other"
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    let overlay = NSScroller::preferredScrollerStyle(mtm) == NSScrollerStyle::Overlay;
    // SAFETY: created and retained on the main thread until closed.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(W, H)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained window lives until closed below.
    unsafe { window.setReleasedWhenClosed(false) };
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (W as i32, H as i32),
            ..Default::default()
        },
    );
    let container = surface.view();
    window.setContentView(Some(&container));
    surface.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.orderFront(None);

    let deadline = Instant::now() + Duration::from_secs(5);
    while find(&container, "lines").is_none_or(|v| v.frame().size.height == 0.0) {
        assert!(Instant::now() < deadline, "the scroll view did not mount");
        pump_ms(10);
    }
    pump_ms(100);
    let root = container.subviews().firstObject().expect("surface root");
    let lines = find(&container, "lines").unwrap();

    // `(x, y)` in the scroll view's coordinates (y from its top).
    let send = |ty: NSEventType, x: f64, y: f64| {
        let at = lines.convertPoint_toView(NSPoint::new(x, y), None);
        // AppKit makes enter events with another constructor: a move
        // carries the same location.
        let kind = if ty == NSEventType::MouseEntered {
            NSEventType::MouseMoved
        } else {
            ty
        };
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            at,
            NSEventModifierFlags::empty(),
            0.0,
            window.windowNumber(),
            None::<&NSGraphicsContext>,
            0,
            1,
            1.0,
        )
        .expect("synthetic NSEvent");
        match ty {
            NSEventType::LeftMouseDown => root.mouseDown(&event),
            NSEventType::LeftMouseUp => root.mouseUp(&event),
            NSEventType::LeftMouseDragged => root.mouseDragged(&event),
            NSEventType::MouseMoved => root.mouseMoved(&event),
            NSEventType::MouseEntered => root.mouseEntered(&event),
            _ => unreachable!(),
        }
        pump_ms(30);
        name(&NSCursor::currentCursor())
    };

    // The thumb (200 lines of 20 pt in 240 pt: its shortest length) runs
    // along the right edge from the top; the track goes on below it.
    let content = (100.0, 100.0);
    let thumb = (W - 4.0, 8.0);
    let track = (W - 4.0, H - 20.0);
    let mut got = Vec::new();
    send(NSEventType::MouseEntered, content.0, content.1);
    got.push((
        "over the content",
        send(NSEventType::MouseMoved, content.0, content.1),
    ));
    got.push((
        "over the thumb",
        send(NSEventType::MouseMoved, thumb.0, thumb.1),
    ));
    got.push((
        "over the track below the thumb",
        send(NSEventType::MouseMoved, track.0, track.1),
    ));
    send(NSEventType::MouseMoved, thumb.0, thumb.1);
    send(NSEventType::LeftMouseDown, thumb.0, thumb.1);
    got.push(("pressing the thumb", name(&NSCursor::currentCursor())));
    send(
        NSEventType::LeftMouseDragged,
        thumb.0 - 40.0,
        thumb.1 + 20.0,
    );
    got.push((
        "dragging the thumb over the content",
        send(NSEventType::LeftMouseDragged, content.0, content.1),
    ));
    got.push((
        "after the release over the content",
        send(NSEventType::LeftMouseUp, content.0, content.1),
    ));
    let scroller = if overlay { "overlay" } else { "legacy" };
    for (when, cursor) in &got {
        println!("scroll_thumb_cursor ({scroller}): {when}: {cursor}");
    }
    let expected: &[&str] = if overlay {
        // The hidden thumb takes no press: the mouse selects the text.
        &["I-beam"; 6]
    } else {
        &["I-beam", "arrow", "I-beam", "arrow", "arrow", "I-beam"]
    };
    let cursors: Vec<_> = got.iter().map(|(_, c)| *c).collect();
    assert_eq!(cursors, expected, "{got:?}");

    NSCursor::arrowCursor().set();
    surface.stop();
    window.close();
    println!(
        "scroll_thumb_cursor: the arrow over and while dragging the thumb ({scroller} scrollers)"
    );
}
