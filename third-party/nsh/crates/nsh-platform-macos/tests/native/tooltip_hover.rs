//! Click-through tooltip `PopupPanel`s stay `ignoresMouseEvents = true` from
//! open without letting their tracking-area exits clear root hover, and app or
//! window deactivation clears retained pointer ownership so subsequent commits
//! (`content_moved` / `repick`) cannot re-hover stale coordinates.

use std::{
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_base::{popover, tooltip};
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSApplicationDidResignActiveNotification,
        NSBackingStoreType, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType,
        NSTrackingAreaOptions, NSView, NSWindow, NSWindowDidResignKeyNotification,
        NSWindowStyleMask,
    },
    objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSNotificationCenter, NSPoint, NSProcessInfo, NSRect,
        NSRunLoop, NSSize,
    },
};

static HOVERED: AtomicBool = AtomicBool::new(false);
static ENTERS: AtomicUsize = AtomicUsize::new(0);
static LEAVES: AtomicUsize = AtomicUsize::new(0);
static PULSE: AtomicBool = AtomicBool::new(false);
static POPOVER_OPEN: AtomicBool = AtomicBool::new(false);
static FOCUS_POPOVER_ITEM: AtomicBool = AtomicBool::new(false);

#[component]
fn Scene() -> impl IntoElement {
    let pulse = signal(false);
    let popover_open = signal(false);
    let popover_item = element_ref();
    set_interval(Duration::from_millis(5), move || {
        pulse.set(PULSE.load(Ordering::SeqCst));
        popover_open.set(POPOVER_OPEN.load(Ordering::SeqCst));
        if FOCUS_POPOVER_ITEM.swap(false, Ordering::SeqCst) {
            popover_item.focus();
        }
    });
    view()
        .size_full()
        .p(px(24.0))
        .gap(px(16.0))
        .bg(move || {
            if pulse.get() {
                rgb(0xf1f5f9)
            } else {
                rgb(0xffffff)
            }
        })
        .child(
            view()
                .test_id("tooltip-trigger")
                .w(px(120.0))
                .h(px(32.0))
                .bg(rgb(0xe2e8f0))
                .hover(|s| s.bg(rgb(0xcbd5e1)))
                .on_mouse_enter(|_: &MouseEvent| {
                    HOVERED.store(true, Ordering::SeqCst);
                    ENTERS.fetch_add(1, Ordering::SeqCst);
                })
                .on_mouse_leave(|_: &MouseEvent| {
                    HOVERED.store(false, Ordering::SeqCst);
                    LEAVES.fetch_add(1, Ordering::SeqCst);
                })
                .tooltip(
                    tooltip()
                        .delay(0.0)
                        .placement(Placement::Bottom)
                        .child(view().px(px(8.0)).py(px(4.0)).child(text("Tooltip hint"))),
                )
                .child(text("Hover me")),
        )
        .child(
            popover()
                .open(move || Some(popover_open.get()))
                .placement(Placement::Bottom)
                .trigger(
                    view()
                        .test_id("popover-trigger")
                        .w(px(120.0))
                        .h(px(32.0))
                        .child(text("Popover")),
                )
                .child(
                    view().p(px(8.0)).bg(rgb(0xffffff)).child(
                        view()
                            .element_ref(&popover_item)
                            .test_id("popover-item")
                            .focusable(true)
                            .w(px(120.0))
                            .h(px(28.0))
                            .child(text("Item")),
                    ),
                ),
        )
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
        app.updateWindows();
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !done() {
        assert!(Instant::now() < deadline, "tooltip_hover: {what}");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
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

fn tracking_root(target: &NSView) -> Retained<NSView> {
    let mut view: Retained<NSView> = Retained::from(target);
    loop {
        if view.trackingAreas().iter().any(|area| {
            area.options()
                .contains(NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::MouseMoved)
        }) {
            return view;
        }
        // SAFETY: mounted view's superview is alive on the main thread.
        view = unsafe { view.superview() }.expect("root view with tracking area");
    }
}

fn child_panels(owner: &NSWindow) -> Vec<Retained<NSWindow>> {
    let mtm = MainThreadMarker::from(owner);
    NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .filter(|w| w.isVisible() && w.parentWindow().as_deref() == Some(owner))
        .collect()
}

fn mouse_move(window: &NSWindow, at: NSPoint) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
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
    .expect("synthetic mouse moved")
}

fn mouse_exit(window: &NSWindow, at: NSPoint) -> Retained<NSEvent> {
    // SAFETY: synthetic tracking exit has no tracking user data.
    unsafe {
        NSEvent::enterExitEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_trackingNumber_userData(
            NSEventType::MouseExited,
            at,
            NSEventModifierFlags::empty(),
            NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            0,
            0,
            std::ptr::null_mut(),
        )
    }
    .expect("synthetic mouse exited")
}

pub(super) fn run() {
    HOVERED.store(false, Ordering::SeqCst);
    ENTERS.store(0, Ordering::SeqCst);
    LEAVES.store(0, Ordering::SeqCst);
    PULSE.store(false, Ordering::SeqCst);
    POPOVER_OPEN.store(false, Ordering::SeqCst);
    FOCUS_POPOVER_ITEM.store(false, Ordering::SeqCst);

    let mtm = MainThreadMarker::new().expect("main thread");
    NSApplication::sharedApplication(mtm).finishLaunching();

    // SAFETY: created and retained on the main thread until closed below.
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

    until("trigger mounted", || {
        find(&container, "tooltip-trigger").is_some()
    });
    let trigger = find(&container, "tooltip-trigger").expect("trigger");
    let root = tracking_root(&trigger);
    let trigger_center = trigger.convertPoint_toView(trigger.bounds().mid(), None);

    // 1. Hover trigger -> Tooltip PopupPanel opens already click-through, and
    //    its tracking-area mouseExited: must not clear root hover.
    root.mouseMoved(&mouse_move(&window, trigger_center));
    until("tooltip panel opened", || {
        HOVERED.load(Ordering::SeqCst) && !child_panels(&window).is_empty()
    });
    let tooltip_panel = child_panels(&window)
        .into_iter()
        .next()
        .expect("tooltip panel");
    assert!(
        tooltip_panel.ignoresMouseEvents(),
        "non-interactive Tooltip PopupPanel must ignore mouse events from open"
    );
    let leaves_before_panel_exit = LEAVES.load(Ordering::SeqCst);
    if let Some(host) = tooltip_panel.contentView() {
        let exit = mouse_exit(&tooltip_panel, NSPoint::new(0.0, 0.0));
        host.mouseExited(&exit);
    }
    pump(60);
    assert!(
        HOVERED.load(Ordering::SeqCst),
        "mouseExited on a click-through Tooltip PopupPanel must not clear root hover"
    );
    assert_eq!(
        LEAVES.load(Ordering::SeqCst),
        leaves_before_panel_exit,
        "mouseExited on a click-through Tooltip PopupPanel must not emit MouseLeave"
    );
    assert!(
        !child_panels(&window).is_empty(),
        "Tooltip must remain shown after its click-through panel receives mouseExited"
    );

    // 2. App deactivation clears retained hover/pointer so subsequent UI
    //    commits (content_moved / repick) do not re-hover stale coordinates.
    let enters_before_resign = ENTERS.load(Ordering::SeqCst);
    let center = NSNotificationCenter::defaultCenter();
    // SAFETY: immutable AppKit notification name.
    unsafe {
        center.postNotificationName_object(NSApplicationDidResignActiveNotification, None);
    }
    until("app deactivation cleared hover and hid tooltip", || {
        !HOVERED.load(Ordering::SeqCst) && child_panels(&window).is_empty()
    });
    PULSE.store(true, Ordering::SeqCst);
    pump(180);
    assert!(
        !HOVERED.load(Ordering::SeqCst),
        "commits after app deactivation must not re-hover stale pointer coordinates"
    );
    assert_eq!(
        ENTERS.load(Ordering::SeqCst),
        enters_before_resign,
        "repick after app deactivation must not emit a fresh MouseEnter"
    );
    assert!(
        child_panels(&window).is_empty(),
        "tooltip must not reopen during commits after app deactivation"
    );

    // 3. Window resigning key clears retained hover/tooltip when no popup panel
    //    of that window owns key focus, and commits do not re-hover.
    root.mouseMoved(&mouse_move(&window, trigger_center));
    until("tooltip re-opened on fresh hover", || {
        HOVERED.load(Ordering::SeqCst) && !child_panels(&window).is_empty()
    });
    let enters_before_window_resign = ENTERS.load(Ordering::SeqCst);
    // SAFETY: immutable AppKit notification name and live window object.
    unsafe {
        center.postNotificationName_object(NSWindowDidResignKeyNotification, Some(&window));
    }
    until("window resignKey cleared hover and hid tooltip", || {
        !HOVERED.load(Ordering::SeqCst) && child_panels(&window).is_empty()
    });
    PULSE.store(false, Ordering::SeqCst);
    pump(180);
    assert!(
        !HOVERED.load(Ordering::SeqCst),
        "commits after windowDidResignKey must not re-hover stale coordinates"
    );
    assert_eq!(
        ENTERS.load(Ordering::SeqCst),
        enters_before_window_resign,
        "repick after windowDidResignKey must not emit MouseEnter"
    );

    // 4. When key focus moves to an interactive PopupPanel owned by the same
    //    window, windowDidResignKey on the owner must NOT clear root hover.
    POPOVER_OPEN.store(true, Ordering::SeqCst);
    until("interactive popover opened", || {
        !child_panels(&window).is_empty()
    });
    let popover_panel = child_panels(&window)
        .into_iter()
        .next()
        .expect("popover panel");
    FOCUS_POPOVER_ITEM.store(true, Ordering::SeqCst);
    pump(80);
    root.mouseMoved(&mouse_move(&window, trigger_center));
    until("trigger hovered while popover panel owns focus", || {
        HOVERED.load(Ordering::SeqCst)
    });
    // SAFETY: immutable AppKit notification name and live window object.
    unsafe {
        center.postNotificationName_object(NSWindowDidResignKeyNotification, Some(&window));
    }
    pump(60);
    assert!(
        HOVERED.load(Ordering::SeqCst),
        "windowDidResignKey while the window's own popover panel owns focus must keep hover"
    );
    let _ = popover_panel;

    POPOVER_OPEN.store(false, Ordering::SeqCst);
    app.stop();
    window.close();
}
