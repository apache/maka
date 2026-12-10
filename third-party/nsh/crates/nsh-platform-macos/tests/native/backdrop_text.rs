//! A box with a backdrop (glass, or a blur where AppKit has no glass) whose
//! only child is a text draws the text over the backdrop: the text is not a
//! leaf layer in the box's own layer, which AppKit draws below the backdrop
//! view in process (the scripts' screenshots), where glass hid it and a
//! blur veiled it.
//!
//! Also checks interactive `glassEffect` on macOS 27+: content hosting for
//! `overflow: visible`, real AppKit hit testing and single-callback presses on
//! children and empty padding, drag-out cancellation, Tab/Shift+Tab and Space
//! activation, runtime toggles and material switches, multi-button mid-press
//! detach, and dynamic popover dismissal mid-press.
use std::{
    sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_base::popover;
use nsh_core::{GlassEffect, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message, msg_send,
        rc::Retained,
        runtime::{AnyClass, Bool, NSObjectProtocol},
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags,
        NSEventType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSSize, NSString},
};

// Drive style changes on the same mounted pill from the native check.
static MODE: AtomicU8 = AtomicU8::new(0);
static GLASS_PRESSES: AtomicUsize = AtomicUsize::new(0);
static GLASS_PRESS_UPS: AtomicUsize = AtomicUsize::new(0);
static POP_OPEN: AtomicBool = AtomicBool::new(false);
static CLOSE_POP_ON_DOWN: AtomicBool = AtomicBool::new(false);
static POP_PRESSES: AtomicUsize = AtomicUsize::new(0);

fn pill(id: &'static str, glass: bool, label: &'static str) -> AnyElement {
    let v = view()
        .test_id(id)
        .flex_row()
        .items_center()
        .h(px(32.0))
        .px(px(14.0))
        .rounded(px(16.0))
        .bg(rgba(0xffffff40))
        .backdrop_blur(20.0);
    let v = if glass {
        let mode = signal(0u8);
        set_interval(Duration::from_millis(10), move || {
            let next = MODE.load(Ordering::Relaxed);
            if mode.get_untracked() != next {
                mode.set(next);
            }
        });
        v.glass_effect(GlassEffect::Regular)
            .style_with(move |style| match mode.get() {
                0 => style,
                1 => style.overflow_hidden(),
                2 => style.overflow_hidden().glass_effect(GlassEffect::None),
                3 => style.overflow_hidden(),
                4 => style.glass_effect(GlassEffect::Regular.interactive()),
                5 => style
                    .overflow_hidden()
                    .glass_effect(GlassEffect::Regular.interactive()),
                6 => style.glass_effect(GlassEffect::None.interactive()),
                7 => style.glass_effect(GlassEffect::Regular.interactive()),
                _ => style,
            })
            .macos_backdrop(move || matches!(mode.get(), 3 | 7).then(Default::default))
            .on_press(|| {
                GLASS_PRESSES.fetch_add(1, Ordering::Relaxed);
            })
            .on_press_up(|| {
                GLASS_PRESS_UPS.fetch_add(1, Ordering::Relaxed);
            })
    } else {
        v
    };
    // No `testID` on the text: it would keep the text a view anyway.
    v.child(text(label).text_size(px(13.0)).text_color(rgb(0x000000)))
        .into_element()
}

fn focus_stop(id: &'static str, label: &'static str) -> AnyElement {
    view()
        .test_id(id)
        .h(px(24.0))
        .px(px(10.0))
        .items_center()
        .justify_center()
        .bg(rgba(0xffffff80))
        .on_press(|| {})
        .child(text(label).text_size(px(12.0)).text_color(rgb(0x000000)))
        .into_element()
}

#[component]
fn Pills() -> impl IntoElement {
    let pop_open = signal(false);
    set_interval(Duration::from_millis(10), move || {
        let next = POP_OPEN.load(Ordering::Relaxed);
        if pop_open.get_untracked() != next {
            pop_open.set(next);
        }
    });
    view()
        .flex_1()
        .p(px(20.0))
        .gap(px(12.0))
        .items_start()
        .bg(rgb(0x8ab4f8))
        .child(focus_stop("before", "Before"))
        .child(pill("glass", true, "Only text"))
        .child(pill("blur", false, "Blurred text"))
        .child(focus_stop("after", "After"))
        .child(
            popover()
                .open(move || Some(pop_open.get()))
                .placement(Placement::Bottom)
                .trigger(
                    view()
                        .test_id("pop-anchor")
                        .w(px(80.0))
                        .h(px(22.0))
                        .bg(rgb(0xffffff))
                        .child(text("Anchor").text_size(px(11.0)).text_color(rgb(0x000000))),
                )
                .child(
                    view()
                        .test_id("pop-glass")
                        .w(px(140.0))
                        .h(px(36.0))
                        .px(px(14.0))
                        .rounded(px(18.0))
                        .items_center()
                        .justify_center()
                        .glass_effect(GlassEffect::Regular.interactive())
                        .backdrop_blur(20.0)
                        .on_press_down(move || {
                            if CLOSE_POP_ON_DOWN.load(Ordering::Relaxed) {
                                POP_OPEN.store(false, Ordering::Relaxed);
                                pop_open.set(false);
                            }
                        })
                        .on_press(|| {
                            POP_PRESSES.fetch_add(1, Ordering::Relaxed);
                        })
                        .child(
                            text("Pop glass")
                                .text_size(px(12.0))
                                .text_color(rgb(0x000000)),
                        ),
                ),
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

fn find_in_windows(
    mtm: MainThreadMarker,
    id: &str,
) -> Option<(Retained<NSWindow>, Retained<NSView>)> {
    NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .filter(|w| w.isVisible())
        .find_map(|w| {
            let content = w.contentView()?;
            let view = find(&content, id)?;
            Some((w, view))
        })
}

fn pump(ms: u64) {
    NSRunLoop::currentRunLoop()
        .runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(ms as f64 / 1000.0));
}

fn until(what: impl FnOnce() -> String, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "{}", what());
        pump(2);
    }
}

fn mouse_event(window: &NSWindow, kind: NSEventType, point: NSPoint) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        point,
        NSEventModifierFlags::empty(),
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        0,
        1,
        1.0,
    )
    .expect("mouse event")
}

fn send_key(window: &NSWindow, chars: &str, key_code: u16, flags: NSEventModifierFlags) {
    let chars = NSString::from_str(chars);
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::new(0.0, 0.0),
            flags,
            NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            &chars,
            &chars,
            false,
            key_code,
        )
        .expect("key event");
        window.sendEvent(&event);
    }
}

fn tab(window: &NSWindow, backward: bool) {
    let (chars, flags) = if backward {
        ("\u{19}", NSEventModifierFlags::Shift)
    } else {
        ("\t", NSEventModifierFlags::empty())
    };
    send_key(window, chars, 48, flags);
}

fn focused_id(window: &NSWindow) -> Option<String> {
    let responder = window.firstResponder()?;
    let view = responder.downcast::<NSView>().ok()?;
    let id = view.accessibilityIdentifier()?.to_string();
    (!id.is_empty()).then_some(id)
}

fn focused_desc(window: &NSWindow) -> String {
    match window.firstResponder() {
        None => "None".into(),
        Some(r) => {
            let class = r.class().name().to_string_lossy().into_owned();
            let id = r
                .downcast::<NSView>()
                .ok()
                .and_then(|v| v.accessibilityIdentifier())
                .map(|s| s.to_string())
                .unwrap_or_default();
            format!("{class}(id={id:?}, key={})", window.isKeyWindow())
        }
    }
}

fn glass_is_interactive(glass: &NSView) -> bool {
    if !glass.respondsToSelector(nsh_platform_macos::objc2::sel!(effectIsInteractive)) {
        return false;
    }
    // SAFETY: `effectIsInteractive` is a BOOL property on NSGlassEffectView
    // (macOS 27+), guarded by `respondsToSelector:` above.
    let raw: Bool = unsafe { msg_send![glass, effectIsInteractive] };
    raw.as_bool()
}

fn glass_supports_interactive(class: &AnyClass) -> bool {
    // SAFETY: `instancesRespondToSelector:` is an NSObject class method
    // returning BOOL on a valid runtime class.
    unsafe {
        msg_send![
            class,
            instancesRespondToSelector: nsh_platform_macos::objc2::sel!(setEffectIsInteractive:)
        ]
    }
}

struct BackdropParts {
    host: Retained<NSView>,
    glass: Option<Retained<NSView>>,
    content: Option<Retained<NSView>>,
}

fn glass_parts(pill: &NSView, glass_class: &AnyClass) -> Option<BackdropParts> {
    let host = pill.subviews().firstObject()?;
    let glass = host
        .subviews()
        .firstObject()
        .filter(|v| v.isKindOfClass(glass_class));
    let content = glass.as_ref().and_then(|g| {
        // SAFETY: `g` was checked with `isKindOfClass(NSGlassEffectView)` above.
        let c: Option<Retained<NSView>> = unsafe { msg_send![&**g, contentView] };
        c
    });
    Some(BackdropParts {
        host,
        glass,
        content,
    })
}

/// Calls `target.hitTest(_:)` with `point` converted from `source` into
/// `target.superview()`'s coordinate system, matching AppKit's `NSView hitTest:`
/// contract (which expects superview / frame-view coordinates, not `target`'s own).
fn hit_test_at(target: &NSView, source: &NSView, point: NSPoint) -> Option<Retained<NSView>> {
    // SAFETY: reading superview on the main thread.
    let superview = unsafe { target.superview() };
    let in_superview = source.convertPoint_toView(point, superview.as_deref());
    target.hitTest(in_superview)
}

fn click_point(window: &NSWindow, pt: NSPoint) {
    window.sendEvent(&mouse_event(window, NSEventType::LeftMouseDown, pt));
    pump(30);
    window.sendEvent(&mouse_event(window, NSEventType::LeftMouseUp, pt));
}

/// Pixels in `pill` (drawn in process with the rest of `root`) dark enough
/// to be the black text: none where a backdrop covers it.
fn dark_pixels(root: &NSView, pill: &NSView) -> usize {
    root.displayIfNeeded();
    let bounds = root.bounds();
    let rep = root
        .bitmapImageRepForCachingDisplayInRect(bounds)
        .expect("bitmap");
    root.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    let scale = rep.pixelsWide() as f64 / bounds.size.width;
    let r = pill.convertRect_toView(pill.bounds(), Some(root));
    let top = if root.isFlipped() {
        r.origin.y
    } else {
        bounds.size.height - r.origin.y - r.size.height
    };
    let (x0, x1) = (
        (r.origin.x * scale) as isize,
        ((r.origin.x + r.size.width) * scale) as isize,
    );
    let (y0, y1) = (
        (top * scale) as isize,
        ((top + r.size.height) * scale) as isize,
    );
    let mut dark = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let Some(c) = rep.colorAtX_y(x, y) else {
                continue;
            };
            let luma =
                0.299 * c.redComponent() + 0.587 * c.greenComponent() + 0.114 * c.blueComponent();
            if luma < 0.25 {
                dark += 1;
            }
        }
    }
    dark
}

pub(super) fn run() {
    MODE.store(0, Ordering::Relaxed);
    GLASS_PRESSES.store(0, Ordering::Relaxed);
    GLASS_PRESS_UPS.store(0, Ordering::Relaxed);
    POP_OPEN.store(false, Ordering::Relaxed);
    CLOSE_POP_ON_DOWN.store(false, Ordering::Relaxed);
    POP_PRESSES.store(0, Ordering::Relaxed);

    let mtm = MainThreadMarker::new().unwrap();
    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.finishLaunching();
    // SAFETY: created on the main thread and retained until after close.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(320.0, 260.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained until `window.close()` below.
    unsafe { window.setReleasedWhenClosed(false) };
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (320, 260),
            background: true,
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Pills>()));
    // The test sends keys to this window directly, so it can stay in the background.
    window.orderBack(None);
    let root = app.view();
    until(
        || "pills and focus stops mounted".into(),
        || {
            find(&root, "before").is_some()
                && find(&root, "glass").is_some()
                && find(&root, "blur").is_some()
                && find(&root, "after").is_some()
        },
    );
    pump(200);
    for id in ["glass", "blur"] {
        let pill = find(&root, id).unwrap();
        assert!(
            pill.subviews().count() >= 2,
            "{id}: the text starts beside the backdrop"
        );
        until(
            || format!("{id}: text drawn over the backdrop"),
            || dark_pixels(&root, &pill) > 20,
        );
    }

    if let Some(glass_class) = AnyClass::get(c"NSGlassEffectView") {
        let before = find(&root, "before").unwrap();
        let pill = find(&root, "glass").unwrap();
        let text = pill.subviews().lastObject().expect("visible text");

        let wait_sibling = |mode: u8, expect_glass: bool| {
            MODE.store(mode, Ordering::Relaxed);
            until(
                || format!("mode {mode}: sibling structure (expect_glass={expect_glass})"),
                || {
                    let Some(BackdropParts { glass, .. }) = glass_parts(&pill, glass_class) else {
                        return false;
                    };
                    let children = pill.subviews();
                    glass.is_some() == expect_glass
                        && glass.as_ref().is_none_or(|g| !glass_is_interactive(g))
                        && children.count() == 2
                        && children.lastObject().as_deref() == Some(&*text)
                },
            );
        };

        let wait_hosted = |mode: u8,
                           want_interactive: bool|
         -> (Retained<NSView>, Retained<NSView>, Retained<NSView>) {
            MODE.store(mode, Ordering::Relaxed);
            let mut found = None;
            until(
                || format!("mode {mode}: hosted glass (interactive={want_interactive})"),
                || {
                    let Some(BackdropParts {
                        host,
                        glass: Some(glass),
                        content: Some(content),
                    }) = glass_parts(&pill, glass_class)
                    else {
                        return false;
                    };
                    if pill.subviews().count() != 1
                        || content.subviews().count() != 1
                        || content.subviews().firstObject().as_deref() != Some(&*text)
                        || glass_is_interactive(&glass) != want_interactive
                    {
                        return false;
                    }
                    found = Some((host, glass, content));
                    true
                },
            );
            found.unwrap()
        };

        // Part 1 transitions: visible -> clipped -> blur -> clipped -> material -> clipped -> visible.
        for mode in [1u8, 2, 1, 3, 1, 0] {
            if mode == 1 {
                let (host, _, _) = wait_hosted(1, false);
                let center = NSPoint::new(
                    text.bounds().size.width / 2.0,
                    text.bounds().size.height / 2.0,
                );
                assert_eq!(hit_test_at(&host, &text, center).as_deref(), Some(&*text));
                assert!(
                    hit_test_at(&host, &pill, NSPoint::new(1.0, 1.0)).is_none(),
                    "static clipped decoration took the hit"
                );
            } else {
                wait_sibling(mode, mode == 0);
            }
        }

        if glass_supports_interactive(glass_class) {
            // Adjacent Tab/Shift+Tab traversal via real `window.sendEvent` and `firstResponder`
            // (matches upstream native tests without requiring global key-window activation).
            let check_tab_loop = |label: &str| {
                assert!(
                    window.makeFirstResponder(Some(&before)),
                    "{label}: before stop refused firstResponder"
                );
                until(
                    || {
                        format!(
                            "{label}: before stop active (actual={})",
                            focused_desc(&window)
                        )
                    },
                    || focused_id(&window).as_deref() == Some("before"),
                );
                for (backward, target) in [
                    (false, "glass"),
                    (false, "after"),
                    (true, "glass"),
                    (true, "before"),
                ] {
                    tab(&window, backward);
                    until(
                        || {
                            format!(
                                "{label}: {}Tab -> {target} (actual={})",
                                if backward { "Shift+" } else { "" },
                                focused_desc(&window)
                            )
                        },
                        || focused_id(&window).as_deref() == Some(target),
                    );
                }
            };

            check_tab_loop("static glass (mode 0)");

            // Enable interactive glass on overflow: visible -> moves text into contentView.
            let (host, glass, content) = wait_hosted(4, true);

            // Real hitTest through host and root on both child text and empty padding.
            let text_center = NSPoint::new(
                text.bounds().size.width / 2.0,
                text.bounds().size.height / 2.0,
            );
            let pad_local = NSPoint::new(4.0, pill.bounds().size.height / 2.0);
            assert_eq!(
                hit_test_at(&host, &text, text_center).as_deref(),
                Some(&*text)
            );
            assert_eq!(
                hit_test_at(&host, &pill, pad_local).as_deref(),
                Some(&*content)
            );
            let root_text_hit = hit_test_at(&root, &text, text_center).expect("root hit on text");
            let root_pad_hit = hit_test_at(&root, &pill, pad_local).expect("root hit on padding");
            assert!(root_text_hit.isDescendantOf(&glass));
            assert!(root_pad_hit.isDescendantOf(&glass));

            // Single-callback clicks on child text and empty padding, plus drag-out cancel.
            let text_win = text.convertPoint_toView(text_center, None);
            let pad_win = pill.convertPoint_toView(pad_local, None);
            let outside_win = root.convertPoint_toView(NSPoint::new(280.0, 220.0), None);
            click_point(&window, text_win);
            until(
                || "child click fires on_press once".into(),
                || GLASS_PRESSES.load(Ordering::Relaxed) == 1,
            );
            pump(40);
            assert_eq!(GLASS_PRESSES.load(Ordering::Relaxed), 1);

            click_point(&window, pad_win);
            until(
                || "padding click fires on_press once".into(),
                || GLASS_PRESSES.load(Ordering::Relaxed) == 2,
            );
            pump(40);
            assert_eq!(GLASS_PRESSES.load(Ordering::Relaxed), 2);

            window.sendEvent(&mouse_event(&window, NSEventType::LeftMouseDown, pad_win));
            pump(25);
            window.sendEvent(&mouse_event(
                &window,
                NSEventType::LeftMouseDragged,
                outside_win,
            ));
            pump(25);
            window.sendEvent(&mouse_event(&window, NSEventType::LeftMouseUp, outside_win));
            pump(60);
            assert_eq!(GLASS_PRESSES.load(Ordering::Relaxed), 2);

            // Tab/Shift+Tab and Space activation on interactive glass.
            check_tab_loop("interactive glass (mode 4)");
            tab(&window, false);
            until(
                || format!("Tab -> glass for Space (actual={})", focused_desc(&window)),
                || focused_id(&window).as_deref() == Some("glass"),
            );
            send_key(&window, " ", 49, NSEventModifierFlags::empty());
            until(
                || "Space activates interactive glass once".into(),
                || GLASS_PRESSES.load(Ordering::Relaxed) == 3,
            );
            pump(40);
            assert_eq!(GLASS_PRESSES.load(Ordering::Relaxed), 3);

            // Multi-button mid-press detach: hold Left on interactive glass,
            // turn off interactive glass (detaching `content`), press+release
            // Right on `content`, then release Left -> left press still ends
            // cleanly and does not stick.
            let ups_before = GLASS_PRESS_UPS.load(Ordering::Relaxed);
            window.sendEvent(&mouse_event(&window, NSEventType::LeftMouseDown, pad_win));
            pump(25);
            wait_sibling(0, true);
            assert!(
                content.window().is_none() && !content.isDescendantOf(&root),
                "detached glass content container must have no window and leave root"
            );
            let r_down = mouse_event(&window, NSEventType::RightMouseDown, pad_win);
            let r_up = mouse_event(&window, NSEventType::RightMouseUp, pad_win);
            content.rightMouseDown(&r_down);
            content.rightMouseUp(&r_up);
            let l_up = mouse_event(&window, NSEventType::LeftMouseUp, pad_win);
            content.mouseUp(&l_up);
            until(
                || "detached left release still reaches root after right click".into(),
                || GLASS_PRESS_UPS.load(Ordering::Relaxed) > ups_before,
            );
            // Subsequent click still works cleanly once.
            let before_after_detach = GLASS_PRESSES.load(Ordering::Relaxed);
            click_point(&window, pad_win);
            until(
                || "click after mid-press detach works once".into(),
                || GLASS_PRESSES.load(Ordering::Relaxed) == before_after_detach + 1,
            );

            // Material switches from interactive visible glass: blur (6) and material (7).
            let _ = wait_hosted(4, true);
            wait_sibling(6, false);
            let _ = wait_hosted(4, true);
            wait_sibling(7, false);
            let _ = wait_hosted(4, true);
            wait_sibling(0, true);

            // Already-clipped glass (overflow: hidden) reuses NSGlassEffectView
            // and contentView in place while toggling interactive glass.
            let (_, clipped_glass, clipped_content) = wait_hosted(1, false);
            for (mode, want_interactive) in [(5u8, true), (1u8, false)] {
                let (host, glass, content) = wait_hosted(mode, want_interactive);
                assert!(std::ptr::eq(&*glass, &*clipped_glass));
                assert!(std::ptr::eq(&*content, &*clipped_content));
                assert_eq!(host.layer().unwrap().masksToBounds(), !want_interactive);
            }

            // Popover interactive glass + dynamic close mid-press.
            POP_OPEN.store(true, Ordering::Relaxed);
            let mut pop_found = None;
            until(
                || "popover interactive glass mounted in panel".into(),
                || {
                    let Some((panel, pop_view)) = find_in_windows(mtm, "pop-glass") else {
                        return false;
                    };
                    if panel == window {
                        return false;
                    }
                    let Some(BackdropParts {
                        glass: Some(g),
                        content: Some(_),
                        ..
                    }) = glass_parts(&pop_view, glass_class)
                    else {
                        return false;
                    };
                    if !glass_is_interactive(&g) {
                        return false;
                    }
                    pop_found = Some((panel, pop_view, g));
                    true
                },
            );
            let (panel, pop_view, pop_glass) = pop_found.unwrap();
            let panel_content = panel.contentView().expect("popup host");
            let pop_pad_local = NSPoint::new(10.0, 18.0);
            let pop_hit = hit_test_at(&panel_content, &pop_view, pop_pad_local)
                .expect("popover hit on padding");
            assert!(
                pop_hit.isDescendantOf(&pop_glass),
                "popover hit on interactive glass padding must land inside NSGlassEffectView"
            );
            let pop_pt_win = pop_view.convertPoint_toView(pop_pad_local, None);
            click_point(&panel, pop_pt_win);
            until(
                || "popover interactive glass click fires once".into(),
                || POP_PRESSES.load(Ordering::Relaxed) == 1,
            );
            pump(40);
            assert_eq!(POP_PRESSES.load(Ordering::Relaxed), 1);

            // Dynamic close mid-press: LeftMouseDown triggers on_press_down which
            // closes the popover before LeftMouseUp arrives.
            CLOSE_POP_ON_DOWN.store(true, Ordering::Relaxed);
            let glass_before_pop_close = GLASS_PRESSES.load(Ordering::Relaxed);
            panel.sendEvent(&mouse_event(&panel, NSEventType::LeftMouseDown, pop_pt_win));
            until(
                || "popover closes during press".into(),
                || find_in_windows(mtm, "pop-glass").is_none(),
            );
            panel.sendEvent(&mouse_event(&panel, NSEventType::LeftMouseUp, pop_pt_win));
            pump(60);
            assert_eq!(
                POP_PRESSES.load(Ordering::Relaxed),
                1,
                "closing popover mid-press must not fire on_press"
            );
            assert_eq!(
                GLASS_PRESSES.load(Ordering::Relaxed),
                glass_before_pop_close,
                "closing popover mid-press must not trigger underlying window"
            );
            click_point(&window, pad_win);
            until(
                || "main window glass click works cleanly after popover closed mid-press".into(),
                || GLASS_PRESSES.load(Ordering::Relaxed) == glass_before_pop_close + 1,
            );
            pump(40);
            assert_eq!(
                GLASS_PRESSES.load(Ordering::Relaxed),
                glass_before_pop_close + 1
            );
        }
    }
    app.stop();
    window.close();
    println!("backdrop_text: a lone text draws over glass and blur");
}
