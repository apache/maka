//! A pointer swept along a toolbar shows each button's tooltip in the panel
//! of the one before, not in a window made for each, and what the panel kept
//! from the tooltip before (its size, its view) does not show.
//!
//! `NSH_TOOLTIP_PANEL_REUSE_CHECK_ONLY=1` runs it alone and prints how long
//! the main thread takes to handle each move.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use nsh_base::{popover, tooltip};
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventMask,
        NSEventModifierFlags, NSEventType, NSTrackingAreaOptions, NSView, NSWindow,
        NSWindowSharingType, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSProcessInfo, NSRect, NSSize},
};

const BUTTONS: usize = 6;

static POPOVER_OPEN: AtomicBool = AtomicBool::new(false);

#[component]
fn Toolbar() -> impl IntoElement {
    let popover_open = signal(false);
    set_interval(Duration::from_millis(5), move || {
        popover_open.set(POPOVER_OPEN.load(Ordering::SeqCst));
    });
    let mut row = view().size_full().p(px(24.0)).gap(px(4.0)).flex_row();
    for i in 0..BUTTONS {
        // Each tooltip has a size of its own.
        let bubble = view()
            .test_id(&format!("tip-{i}"))
            .w(px(40.0 + 20.0 * i as f32))
            .h(px(20.0 + 4.0 * i as f32))
            .bg(rgb(0x0f172a));
        row = row.child(
            view()
                .test_id(&format!("button-{i}"))
                .w(px(30.0))
                .h(px(34.0))
                .bg(rgb(0xe2e8f0))
                .hover(|s| s.bg(rgb(0xcbd5e1)))
                .tooltip(
                    tooltip()
                        .delay(0.0)
                        .placement(Placement::Bottom)
                        .offset(px(6.0))
                        .child(bubble),
                ),
        );
    }
    row.child(
        popover()
            .open(move || Some(popover_open.get()))
            .placement(Placement::Bottom)
            .trigger(view().w(px(60.0)).h(px(34.0)))
            .child(view().test_id("popover").w(px(80.0)).h(px(40.0))),
    )
}

/// Runs the event loop until `done`, at most three seconds.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let deadline = Instant::now() + Duration::from_secs(3);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { NSDefaultRunLoopMode };
    while !done() {
        assert!(
            Instant::now() < deadline,
            "tooltip_panel_reuse: {what} timed out"
        );
        if let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&NSDate::dateWithTimeIntervalSinceNow(0.002)),
            mode,
            true,
        ) {
            app.sendEvent(&event);
        }
    }
}

fn find(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|ident| ident.to_string() == id)
    {
        return Some(Retained::from(view));
    }
    view.subviews().iter().find_map(|child| find(&child, id))
}

/// The view around `target` that follows the pointer.
fn tracking_root(target: &NSView) -> Retained<NSView> {
    let mut view: Retained<NSView> = Retained::from(target);
    loop {
        if view.trackingAreas().iter().any(|area| {
            area.options()
                .contains(NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::MouseMoved)
        }) {
            return view;
        }
        // SAFETY: a mounted view's superview is alive on the main thread.
        view = unsafe { view.superview() }.expect("root view with tracking area");
    }
}

/// `owner`'s shown panel holding the view `id`.
fn panel_with(owner: &NSWindow, id: &str) -> Option<Retained<NSWindow>> {
    owner
        .childWindows()?
        .iter()
        .find(|w| w.isVisible() && w.contentView().is_some_and(|c| find(&c, id).is_some()))
}

fn move_to(root: &NSView, window: &NSWindow, at: NSPoint) {
    let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::MouseMoved,
        at,
        NSEventModifierFlags::empty(),
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        0,
        0,
        0.0,
    )
    .expect("synthetic mouse moved");
    root.mouseMoved(&event);
}

/// A view's frame on the screen.
fn on_screen(view: &NSView) -> NSRect {
    let window = view.window().expect("in a window");
    window.convertRectToScreen(view.convertRect_toView(view.bounds(), None))
}

pub(super) fn run() {
    POPOVER_OPEN.store(false, Ordering::SeqCst);
    let mtm = MainThreadMarker::new().expect("main thread");
    NSApplication::sharedApplication(mtm).finishLaunching();
    // SAFETY: created and retained on the main thread until closed below.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(160.0, 260.0), NSSize::new(420.0, 200.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the retained window lives until closed below.
    unsafe { window.setReleasedWhenClosed(false) };
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (420, 200),
            ..Default::default()
        },
    );
    let container = app.view();
    window.setContentView(Some(&container));
    app.load(platform::App::Rust(platform::Root::of::<Toolbar>()));
    window.orderFront(None);
    until("the toolbar mounting", || {
        find(&container, "button-0").is_some()
    });
    let buttons: Vec<Retained<NSView>> = (0..BUTTONS)
        .map(|i| find(&container, &format!("button-{i}")).expect("button"))
        .collect();
    let root = tracking_root(&buttons[0]);

    // Kept, so no two of them can have had one address.
    let mut panels: Vec<Retained<NSWindow>> = Vec::new();
    let mut took = Vec::new();
    // There and back twice.
    let sweep = (0..BUTTONS).chain((0..BUTTONS - 1).rev());
    for i in sweep.clone().chain(sweep) {
        let button = &buttons[i];
        let id = format!("tip-{i}");
        if panel_with(&window, &id).is_some() {
            continue;
        }
        let started = Instant::now();
        move_to(
            &root,
            &window,
            button.convertPoint_toView(button.bounds().mid(), None),
        );
        until(&format!("tooltip {i} showing"), || {
            panel_with(&window, &id).is_some()
        });
        took.push(started.elapsed());
        until(&format!("only tooltip {i} showing"), || {
            window
                .childWindows()
                .is_some_and(|w| w.iter().filter(|w| w.isVisible()).count() == 1)
        });
        let panel = panel_with(&window, &id).expect("its panel");
        assert!(
            panel.ignoresMouseEvents(),
            "tooltip {i}'s panel takes the pointer"
        );
        let content = panel.contentView().expect("content");
        assert_eq!(
            content.subviews().len(),
            1,
            "tooltip {i}'s panel holds only its view"
        );
        let tip = find(&content, &id).expect("the tooltip");
        let (tip, anchor) = (on_screen(&tip), on_screen(button));
        let expected = NSSize::new(40.0 + 20.0 * i as f64, 20.0 + 4.0 * i as f64);
        assert_eq!(tip.size, expected, "tooltip {i}'s size");
        let gap = anchor.origin.y - (tip.origin.y + tip.size.height);
        assert!(
            (gap - 6.0).abs() < 0.6,
            "tooltip {i} is {gap} points below its button, not 6"
        );
        if !panels.contains(&panel) {
            panels.push(panel);
        }
    }
    took.sort_unstable();
    println!(
        "tooltip_panel_reuse: {} tooltips, {} panels, shown in {:?} (median), {:?} (slowest)",
        took.len(),
        panels.len(),
        took[took.len() / 2],
        took[took.len() - 1],
    );
    // One leaving while the next shows may take a second.
    assert!(
        panels.len() <= 2,
        "{} tooltips showed in {} panels",
        took.len(),
        panels.len()
    );

    // Between two buttons no tooltip shows: the panel waits, empty, for the
    // next.
    let away = NSPoint::new(400.0, 10.0);
    let middle = |i: usize| {
        let button = &buttons[i];
        button.convertPoint_toView(button.bounds().mid(), None)
    };
    let leave = || {
        move_to(&root, &window, away);
        until("the tooltip hiding", || {
            (0..BUTTONS).all(|i| panel_with(&window, &format!("tip-{i}")).is_none())
        });
    };
    leave();
    // The host takes its window out of screen captures meanwhile.
    window.setSharingType(NSWindowSharingType::None);
    move_to(&root, &window, middle(2));
    until("tooltip 2 showing", || {
        panel_with(&window, "tip-2").is_some()
    });
    let again = panel_with(&window, "tip-2").expect("its panel");
    assert!(panels.contains(&again), "a gap took the panel away");
    assert_eq!(
        again.sharingType(),
        NSWindowSharingType::None,
        "a spare panel shows in captures, unlike its window"
    );

    // An overlay that takes the pointer has a panel of its own, and the next
    // tooltip shows over it, not in the panel under it.
    leave();
    POPOVER_OPEN.store(true, Ordering::SeqCst);
    until("the popover showing", || {
        panel_with(&window, "popover").is_some()
    });
    let popover = panel_with(&window, "popover").expect("its panel");
    assert!(
        !panels.contains(&popover),
        "a popover showed in a tooltip's panel"
    );
    move_to(&root, &window, middle(0));
    until("tooltip 0 showing", || {
        panel_with(&window, "tip-0").is_some()
    });
    let over = panel_with(&window, "tip-0").expect("its panel");
    // Bottom to top.
    let order = window.childWindows().expect("panels").to_vec();
    assert!(
        order.iter().position(|w| *w == over) > order.iter().position(|w| *w == popover),
        "the tooltip is under a popover that opened before it"
    );

    // Nothing showing, no panel stays.
    POPOVER_OPEN.store(false, Ordering::SeqCst);
    leave();
    until("the spare panels going", || {
        window.childWindows().is_none_or(|w| w.is_empty())
    });
    assert!(
        panels.iter().all(|p| !p.isVisible()) && !over.isVisible(),
        "a spare panel stayed"
    );

    app.stop();
    window.close();
}
