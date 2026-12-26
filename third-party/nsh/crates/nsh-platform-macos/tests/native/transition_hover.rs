//! Settling a geometry animation (`LayoutAnimation`, CSS `transition` on
//! `transform`, or an `AnimatedValue` bound to `translateX`) re-evaluates hover
//! under a stationary pointer once the animation lands, without firing hover
//! changes mid-motion.
//!
//! `NSH_TRANSITION_HOVER_CHECK_ONLY=1` runs this check alone.

use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{LayoutCurve, LayoutTransition, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSCursor, NSEvent,
        NSEventModifierFlags, NSEventType, NSTrackingAreaOptions, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSSize, NSString},
};

static STAGE: AtomicUsize = AtomicUsize::new(0);
static ITEM1_ENTERS: AtomicUsize = AtomicUsize::new(0);
static BTN1_ENTERS: AtomicUsize = AtomicUsize::new(0);
static ITEM2_ENTERS: AtomicUsize = AtomicUsize::new(0);
static BTN2_ENTERS: AtomicUsize = AtomicUsize::new(0);
static TRANSFORM_ENTERS: AtomicUsize = AtomicUsize::new(0);
static TRANSFORM_LEAVES: AtomicUsize = AtomicUsize::new(0);
static ANIM_ENTERS: AtomicUsize = AtomicUsize::new(0);

#[component]
fn Scene() -> impl IntoElement {
    let items = signal(vec![1u32, 2u32]);
    let row_ref = element_ref();
    let transform_in = signal(false);
    let anim_x = animated_value(120.0_f32);
    let applied = std::cell::Cell::new(0usize);

    set_interval(Duration::from_millis(5), move || {
        let stage = STAGE.load(Ordering::SeqCst);
        if stage == applied.get() {
            return;
        }
        applied.set(stage);
        match stage {
            1 => {
                // Remove item-1 with a LayoutAnimation so item-2 and its inner
                // button slide under the stationary pointer at (80, 20).
                row_ref.animate_layout(LayoutTransition::new(LayoutCurve::Linear, 120.0));
                items.set(vec![2u32]);
            }
            2 => {
                transform_in.set(true);
            }
            3 => {
                transform_in.set(false);
            }
            4 => {
                let _ = anim_x.timing(0.0, 100.0, Easing::Linear);
            }
            _ => {}
        }
    });

    let layout_row = view()
        .element_ref(&row_ref)
        .test_id("layout-row")
        .w(px(240.0))
        .h(px(40.0))
        .flex_row()
        .child(each(
            move || items.get(),
            |id| *id,
            move |id_sig, _| {
                let id = id_sig.get_untracked();
                view()
                    .test_id(&format!("item-{id}"))
                    .w(px(100.0))
                    .h(px(40.0))
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .pr(px(10.0))
                    .bg(rgb(0xe2e8f0))
                    .hover(|s| s.bg(rgb(0xbfdbfe)))
                    .on_mouse_enter(move |_: &MouseEvent| {
                        if id == 1 {
                            ITEM1_ENTERS.fetch_add(1, Ordering::SeqCst);
                        } else {
                            ITEM2_ENTERS.fetch_add(1, Ordering::SeqCst);
                        }
                    })
                    .child(
                        view()
                            .test_id(&format!("btn-{id}"))
                            .w(px(20.0))
                            .h(px(20.0))
                            .bg(rgb(0x94a3b8))
                            .hover(|s| s.bg(rgb(0xef4444)))
                            .on_mouse_enter(move |_: &MouseEvent| {
                                if id == 1 {
                                    BTN1_ENTERS.fetch_add(1, Ordering::SeqCst);
                                } else {
                                    BTN2_ENTERS.fetch_add(1, Ordering::SeqCst);
                                }
                            }),
                    )
            },
        ));

    let transform_row = view().w(px(240.0)).h(px(40.0)).mt(px(20.0)).child(
        view()
            .test_id("transform-box")
            .w(px(100.0))
            .h(px(40.0))
            .bg(rgb(0xdbeafe))
            .cursor(Cursor::Pointer)
            .hover(|s| s.bg(rgb(0x3b82f6)))
            .transition_transform()
            .duration(100.0)
            .translate_x(move || {
                if transform_in.get() {
                    px(0.0)
                } else {
                    px(120.0)
                }
            })
            .on_mouse_enter(|_: &MouseEvent| {
                TRANSFORM_ENTERS.fetch_add(1, Ordering::SeqCst);
            })
            .on_mouse_leave(|_: &MouseEvent| {
                TRANSFORM_LEAVES.fetch_add(1, Ordering::SeqCst);
            }),
    );

    let anim_row = view().w(px(240.0)).h(px(40.0)).mt(px(20.0)).child(
        view()
            .test_id("anim-box")
            .w(px(100.0))
            .h(px(40.0))
            .bg(rgb(0xdcfce7))
            .hover(|s| s.bg(rgb(0x22c55e)))
            .bind_translate_x(&anim_x)
            .on_mouse_enter(|_: &MouseEvent| {
                ANIM_ENTERS.fetch_add(1, Ordering::SeqCst);
            }),
    );

    view()
        .test_id("scene-root")
        .size_full()
        .flex_col()
        .bg(rgb(0xffffff))
        .child(layout_row)
        .child(transform_row)
        .child(anim_row)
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

fn tracking_root(view: &NSView) -> Retained<NSView> {
    let mut cur = view.retain();
    loop {
        if cur.trackingAreas().iter().any(|area| {
            area.options()
                .contains(NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::MouseMoved)
        }) {
            return cur;
        }
        // SAFETY: mounted view's superview is alive on the main thread.
        cur = unsafe { cur.superview() }.expect("NSH root owns a tracking area");
    }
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
        1,
        0.0,
    )
    .expect("synthetic mouse event")
}

fn pump(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.002));
    }
}

fn until(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + timeout;
    while !done() {
        assert!(Instant::now() < end, "{what} never happened");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.002));
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    NSApplication::sharedApplication(mtm).finishLaunching();
    STAGE.store(0, Ordering::SeqCst);
    ITEM1_ENTERS.store(0, Ordering::SeqCst);
    BTN1_ENTERS.store(0, Ordering::SeqCst);
    ITEM2_ENTERS.store(0, Ordering::SeqCst);
    BTN2_ENTERS.store(0, Ordering::SeqCst);
    TRANSFORM_ENTERS.store(0, Ordering::SeqCst);
    TRANSFORM_LEAVES.store(0, Ordering::SeqCst);
    ANIM_ENTERS.store(0, Ordering::SeqCst);

    // SAFETY: created on the main thread and retained until closed.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(220.0, 220.0), NSSize::new(320.0, 240.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained until closed below.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH transition hover"));
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (320, 240),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Scene>()));
    crate::test_window::show_invisible_interactive(&window);

    let content = app.view();
    until("scene mount", Duration::from_secs(5), || {
        find(&content, "scene-root").is_some() && find(&content, "btn-1").is_some()
    });
    let scene = find(&content, "scene-root").unwrap();
    let root = tracking_root(&scene);

    // 1. LayoutAnimation: hover btn-1 at (80, 20), then remove item-1 with a
    //    120 ms layout animation. Without moving the pointer, both item-2 and
    //    its nested btn-2 must become hovered once item-2 settles into slot 0.
    let btn1_pt = scene.convertPoint_toView(NSPoint::new(80.0, 20.0), None);
    root.mouseMoved(&mouse_move(&window, btn1_pt));
    until("item-1 and btn-1 hovered", Duration::from_secs(2), || {
        ITEM1_ENTERS.load(Ordering::SeqCst) == 1 && BTN1_ENTERS.load(Ordering::SeqCst) == 1
    });

    STAGE.store(1, Ordering::SeqCst);
    pump(30);
    assert_eq!(
        BTN2_ENTERS.load(Ordering::SeqCst),
        0,
        "btn-2 must not be prematurely hovered before layout animation settles"
    );
    until(
        "settled LayoutAnimation hovered item-2 and btn-2",
        Duration::from_secs(2),
        || ITEM2_ENTERS.load(Ordering::SeqCst) == 1 && BTN2_ENTERS.load(Ordering::SeqCst) == 1,
    );

    // 2. CSS transform transition: rest pointer at (50, 80) while box starts at
    //    translateX(120). Transition to 0 -> MouseEnter and pointer cursor on
    //    settle. Transition back to 120 -> MouseLeave and arrow cursor on settle.
    let arrow = NSCursor::arrowCursor();
    let pointer = NSCursor::pointingHandCursor();
    let transform_pt = scene.convertPoint_toView(NSPoint::new(50.0, 80.0), None);
    root.mouseMoved(&mouse_move(&window, transform_pt));
    pump(20);
    assert_eq!(TRANSFORM_ENTERS.load(Ordering::SeqCst), 0);
    assert_eq!(NSCursor::currentCursor(), arrow);

    STAGE.store(2, Ordering::SeqCst);
    until(
        "settled transform transition hovered transform-box with pointer cursor",
        Duration::from_secs(2),
        || TRANSFORM_ENTERS.load(Ordering::SeqCst) == 1 && NSCursor::currentCursor() == pointer,
    );
    assert_eq!(TRANSFORM_LEAVES.load(Ordering::SeqCst), 0);

    STAGE.store(3, Ordering::SeqCst);
    until(
        "settled transform transition unhovered transform-box and restored arrow cursor",
        Duration::from_secs(2),
        || TRANSFORM_LEAVES.load(Ordering::SeqCst) == 1 && NSCursor::currentCursor() == arrow,
    );

    // 3. AnimatedValue transform timing: rest pointer at (50, 140) while box
    //    starts at anim_x = 120. Timing to 0 -> MouseEnter on finish.
    let anim_pt = scene.convertPoint_toView(NSPoint::new(50.0, 140.0), None);
    root.mouseMoved(&mouse_move(&window, anim_pt));
    pump(20);
    assert_eq!(ANIM_ENTERS.load(Ordering::SeqCst), 0);

    STAGE.store(4, Ordering::SeqCst);
    until(
        "finished AnimatedValue timing hovered anim-box",
        Duration::from_secs(2),
        || ANIM_ENTERS.load(Ordering::SeqCst) == 1,
    );

    app.stop();
    window.close();
    println!(
        "transition_hover: LayoutAnimation, transform transition, and AnimatedValue timing repicked hover under stationary pointer"
    );
}
