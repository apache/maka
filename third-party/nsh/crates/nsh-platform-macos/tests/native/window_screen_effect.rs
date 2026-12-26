//! Screen shaders mounted in a `<Window>` on its first render must move from
//! the hidden host root onto the window's own root when the window opens.
//!
//! Covers:
//! - first-frame `ScreenEffect` inside a `<Window>`;
//! - opening a second `<Window>` with a first-frame `ScreenEffect` after the
//!   GPU device is already open;
//! - stacking two `ScreenEffect`s in one `<Window>` (layer order and settling);
//! - closing a `<Window>` with a `ScreenEffect` without masking the main window
//!   or the host root;
//! - triggering a first-frame `ScreenTransition` and restoring live content
//!   after it ends;
//! - opening a `<Window>` with a `ScreenEffect` from inside another one, which
//!   stays unmasked, also while an effect of its own keeps frames running;
//! - adding a `ScreenEffect` to a minimized `<Window>` while another window
//!   animates, then restoring it as the Dock does, without the app showing it;
//! - putting an embedded surface that rendered a `ScreenEffect` in no window
//!   into a window already on screen.

use std::{
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    time::{Duration, Instant},
};

use nsh_core::{element::desktop, prelude::*, shader::Shader};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEventMask, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize, NSString},
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetBytesPerRow, CGBitmapContextGetData, CGColorSpace,
    CGContext, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_quartz_core::CALayer;

const IDENTITY: &str = "fn shade(uv: vec2f) -> vec4f { return sample_content(uv); }";
const ANIMATED: &str =
    "fn shade(uv: vec2f) -> vec4f { return sample_content(uv) + vec4f(nsh.time * 0.0); }";
const FILL_MARKER: &str = "fn shade(uv: vec2f) -> vec4f { return vec4f(0.1, 0.2, 0.3, 1.0); }";
const STACK_BOTTOM: &str = "fn shade(uv: vec2f) -> vec4f { let c = sample_content(uv); return vec4f(0.0, c.r, 0.0, 1.0); }";
const STACK_TOP: &str = "fn shade(uv: vec2f) -> vec4f {
    let c = sample_content(uv);
    if (uv.x > 0.5) { return vec4f(0.0, 0.0, c.r, 1.0); }
    return vec4f(0.0, 0.0, 0.0, 0.0);
}";
const TRANSITION_MIX: &str =
    "fn shade(uv: vec2f) -> vec4f { return mix(sample_from(uv), sample_to(uv), nsh.progress); }";

const TITLE_A: &str = "NSH screen effect first frame";
const TITLE_B1: &str = "NSH screen effect warm first";
const TITLE_B2: &str = "NSH screen effect warm second";
const TITLE_C: &str = "NSH screen effect stacked";
const TITLE_D_MAIN: &str = "NSH screen effect close main";
const TITLE_D_CHILD: &str = "NSH screen effect close child";
const TITLE_E: &str = "NSH screen transition first frame";
const TITLE_F_OUTER: &str = "NSH screen effect nested outer";
const TITLE_F_INNER: &str = "NSH screen effect nested inner";
const TITLE_H_MINIMIZED: &str = "NSH screen effect minimized";
const TITLE_H_ANIMATED: &str = "NSH screen effect animated";

static OPEN_SECOND: AtomicBool = AtomicBool::new(false);
static SHOW_CHILD: AtomicBool = AtomicBool::new(true);
static TRANSITION_STEP: AtomicBool = AtomicBool::new(false);
static OUTER_ANIMATES: AtomicBool = AtomicBool::new(false);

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

fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what}");
        pump(5);
    }
}

fn find_window(app: &NSApplication, title: &str) -> Option<Retained<NSWindow>> {
    app.windows()
        .iter()
        .find(|w| w.title().to_string() == title && w.isVisible())
}

fn find_view(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|v| v.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|v| find_view(&v, id))
}

fn host_root(surface: &platform::AppView) -> Retained<NSView> {
    surface
        .view()
        .subviews()
        .firstObject()
        .expect("surface root view")
}

fn window_root(window: &NSWindow) -> Retained<NSView> {
    window
        .contentView()
        .expect("window content view")
        .subviews()
        .lastObject()
        .expect("window root view")
}

fn outputs(view: &NSView) -> Vec<Retained<CALayer>> {
    // SAFETY: the main thread owns the layer tree.
    unsafe { view.layer().and_then(|l| l.sublayers()) }
        .map(|subs| subs.iter().filter(|l| l.zPosition() >= 1.0e6).collect())
        .unwrap_or_default()
}

/// Whether the `gpu-ready` shader under `root` has shown its first frame.
fn gpu_ready(root: &NSView) -> bool {
    find_view(root, "gpu-ready").is_some_and(|v| {
        // SAFETY: main thread owns the layer tree.
        unsafe { v.layer().and_then(|l| l.sublayers()) }
            .is_some_and(|subs| subs.iter().any(|l| unsafe { l.contents() }.is_some()))
    })
}

fn masked(view: &NSView) -> bool {
    view.subviews()
        .iter()
        .any(|sub| sub.layer().is_some_and(|l| l.mask().is_some()))
}

/// Renders `view`'s backing layer into an sRGB bitmap and returns `(r, g, b, a)`
/// at normalized coordinates `(fx, fy)` (top-left origin, y down).
fn sample_rgba(view: &NSView, fx: f64, fy: f64) -> (u8, u8, u8, u8) {
    let layer = view.layer().expect("view backing layer");
    let bounds = layer.bounds();
    assert!(
        bounds.size.width > 0.0 && bounds.size.height > 0.0,
        "layer has empty bounds: {bounds:?}"
    );
    let (w, h) = (32usize, 24usize);
    // SAFETY: immutable CoreGraphics color-space constant.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).unwrap();
    // SAFETY: CoreGraphics allocates and owns the bitmap while `context` lives.
    unsafe {
        let context = CGBitmapContextCreate(
            std::ptr::null_mut(),
            w,
            h,
            8,
            w * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
        .unwrap();
        CGContext::translate_ctm(Some(&context), 0.0, h as f64);
        CGContext::scale_ctm(
            Some(&context),
            w as f64 / bounds.size.width,
            -(h as f64) / bounds.size.height,
        );
        layer.renderInContext(&context);
        let stride = CGBitmapContextGetBytesPerRow(Some(&context));
        let data = CGBitmapContextGetData(Some(&context)).cast::<u8>();
        let px = ((w as f64 * fx) as usize).min(w - 1);
        let py = ((h as f64 * fy) as usize).min(h - 1);
        let off = py * stride + px * 4;
        (
            *data.add(off),
            *data.add(off + 1),
            *data.add(off + 2),
            *data.add(off + 3),
        )
    }
}

fn make_host(
    mtm: MainThreadMarker,
    title: &str,
    size: (i32, i32),
) -> (Retained<NSWindow>, std::rc::Rc<platform::AppView>) {
    // SAFETY: created on the main thread; retained until closed at the end of each check.
    let host = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(
                NSPoint::new(100.0, 100.0),
                NSSize::new(size.0 as f64, size.1 as f64),
            ),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: caller closes `host` explicitly.
    unsafe { host.setReleasedWhenClosed(false) };
    host.setTitle(&NSString::from_str(title));
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size,
            ..Default::default()
        },
    );
    host.setContentView(Some(&surface.view()));
    (host, surface)
}

fn is_blue((r, g, b, a): (u8, u8, u8, u8)) -> bool {
    r < 70 && (100..=160).contains(&g) && b > 175 && a > 240
}

fn is_green((r, g, b, a): (u8, u8, u8, u8)) -> bool {
    r < 70 && g > 145 && b < 90 && a > 240
}

fn is_red((r, g, b, a): (u8, u8, u8, u8)) -> bool {
    r > 170 && g < 80 && b < 80 && a > 240
}

fn is_cyan((r, g, b, a): (u8, u8, u8, u8)) -> bool {
    r < 80 && g > 150 && b > 150 && a > 240
}

fn is_mid_blend(rgba @ (r, g, b, a): (u8, u8, u8, u8)) -> bool {
    a > 240
        && !is_red(rgba)
        && !is_cyan(rgba)
        && (55..=185).contains(&r)
        && (65..=175).contains(&g)
        && (65..=175).contains(&b)
}

fn is_orange((r, g, b, a): (u8, u8, u8, u8)) -> bool {
    r > 180 && (80..=150).contains(&g) && b < 70 && a > 240
}

fn is_purple((r, g, b, a): (u8, u8, u8, u8)) -> bool {
    (95..=165).contains(&r) && g < 85 && b > 150 && a > 240
}

// --- (a) First-frame ScreenEffect inside <Window> ---

#[component]
fn FirstFrameApp() -> impl IntoElement {
    desktop::window()
        .id("first-frame")
        .title(TITLE_A)
        .default_size(size(px(320.0), px(240.0)))
        .content(|| {
            view()
                .flex_1()
                .bg(rgb(0x2080d0))
                .child(screen_effect().source(Shader::compile(IDENTITY).unwrap()))
        })
}

fn check_first_frame(mtm: MainThreadMarker, app: &NSApplication) {
    let (host, surface) = make_host(mtm, "NSH screen effect host a", (320, 240));
    surface.load(platform::App::Rust(platform::Root::of::<FirstFrameApp>()));

    let win = until("window a must appear", || find_window(app, TITLE_A));
    let hroot = host_root(&surface);
    let wroot = window_root(&win);

    let px = until("window a must render its ScreenEffect content", || {
        let outs = outputs(&wroot);
        let ready = outs.len() == 1 && unsafe { outs[0].contents() }.is_some() && masked(&wroot);
        if !ready {
            return None;
        }
        let rgba = sample_rgba(&wroot, 0.5, 0.5);
        is_blue(rgba).then_some(rgba)
    });

    assert!(
        outputs(&hroot).is_empty(),
        "hidden host root must not keep the window's screen-effect layer"
    );
    assert!(
        !masked(&hroot),
        "hidden host root must not be masked by a window's screen effect"
    );
    assert_eq!(
        outputs(&wroot).len(),
        1,
        "window root must own the screen-effect layer"
    );
    println!("window_screen_effect [a]: first-frame ScreenEffect ok, rgba={px:?}");

    surface.stop();
    host.close();
    pump(50);
}

// --- (b) Second <Window> with first-frame ScreenEffect after GPU device is open ---

#[component]
fn WarmDeviceApp() -> impl IntoElement {
    let second = signal(false);
    set_interval(Duration::from_millis(10), move || {
        let want = OPEN_SECOND.load(SeqCst);
        if second.get_untracked() != want {
            second.set(want);
        }
    });
    view()
        .size_full()
        .child(
            desktop::window()
                .id("warm-1")
                .title(TITLE_B1)
                .default_size(size(px(320.0), px(240.0)))
                .content(|| {
                    view()
                        .flex_1()
                        .bg(rgb(0x2080d0))
                        .child(screen_effect().source(Shader::compile(IDENTITY).unwrap()))
                }),
        )
        .child(when(
            move || second.get(),
            || {
                desktop::window()
                    .id("warm-2")
                    .title(TITLE_B2)
                    .default_size(size(px(320.0), px(240.0)))
                    .content(|| {
                        view()
                            .flex_1()
                            .bg(rgb(0x20b040))
                            .child(screen_effect().source(Shader::compile(IDENTITY).unwrap()))
                    })
            },
        ))
}

fn check_second_window_warm_device(mtm: MainThreadMarker, app: &NSApplication) {
    OPEN_SECOND.store(false, SeqCst);
    let (host, surface) = make_host(mtm, "NSH screen effect host b", (320, 240));
    surface.load(platform::App::Rust(platform::Root::of::<WarmDeviceApp>()));

    let win1 = until("window b1 must appear", || find_window(app, TITLE_B1));
    let wroot1 = window_root(&win1);
    let px1_before = until("window b1 must render before opening window b2", || {
        let rgba = sample_rgba(&wroot1, 0.5, 0.5);
        (outputs(&wroot1).len() == 1 && masked(&wroot1) && is_blue(rgba)).then_some(rgba)
    });

    // GPU device is now open; mount window b2 with a first-frame ScreenEffect.
    OPEN_SECOND.store(true, SeqCst);
    let win2 = until("window b2 must appear", || find_window(app, TITLE_B2));
    let wroot2 = window_root(&win2);
    let px2 = until("window b2 must render its ScreenEffect content", || {
        let outs = outputs(&wroot2);
        let ready = outs.len() == 1 && unsafe { outs[0].contents() }.is_some() && masked(&wroot2);
        if !ready {
            return None;
        }
        let rgba = sample_rgba(&wroot2, 0.5, 0.5);
        is_green(rgba).then_some(rgba)
    });

    let hroot = host_root(&surface);
    assert!(
        outputs(&hroot).is_empty() && !masked(&hroot),
        "host root must have no stray layer or mask after opening window b2"
    );
    let px1_after = sample_rgba(&wroot1, 0.5, 0.5);
    assert!(
        outputs(&wroot1).len() == 1 && masked(&wroot1) && is_blue(px1_after),
        "window b1 must stay blue after opening window b2, before={px1_before:?} after={px1_after:?}"
    );
    assert_eq!(outputs(&wroot2).len(), 1);
    println!(
        "window_screen_effect [b]: warm-device second window ok, win1={px1_after:?}, win2={px2:?}"
    );

    surface.stop();
    host.close();
    pump(50);
}

// --- (c) Two stacked ScreenEffects in one <Window>: order and settle ---

#[component]
fn StackedApp() -> impl IntoElement {
    desktop::window()
        .id("stacked")
        .title(TITLE_C)
        .default_size(size(px(320.0), px(240.0)))
        .content(|| {
            view()
                .flex_1()
                .bg(rgb(0xc02020))
                .child(screen_effect().source(Shader::compile(STACK_BOTTOM).unwrap()))
                .child(screen_effect().source(Shader::compile(STACK_TOP).unwrap()))
        })
}

fn check_stacked_effects(mtm: MainThreadMarker, app: &NSApplication) {
    let (host, surface) = make_host(mtm, "NSH screen effect host c", (320, 240));
    surface.load(platform::App::Rust(platform::Root::of::<StackedApp>()));

    let win = until("window c must appear", || find_window(app, TITLE_C));
    let wroot = window_root(&win);

    let (left, right) = until("stacked screen effects must composite in order", || {
        let outs = outputs(&wroot);
        if outs.len() != 2
            || unsafe { outs[0].contents() }.is_none()
            || unsafe { outs[1].contents() }.is_none()
        {
            return None;
        }
        let left = sample_rgba(&wroot, 0.25, 0.5);
        let right = sample_rgba(&wroot, 0.75, 0.5);
        // Bottom effect renders opaque green everywhere from red content;
        // top effect is transparent on the left and opaque blue on the right.
        let left_ok = left.0 < 40 && left.1 > 150 && left.2 < 40 && left.3 > 240;
        let right_ok = right.0 < 40 && right.1 < 40 && right.2 > 150 && right.3 > 240;
        (left_ok && right_ok).then_some((left, right))
    });

    let hroot = host_root(&surface);
    assert!(
        outputs(&hroot).is_empty() && !masked(&hroot),
        "host root must have no stacked screen-effect layers"
    );

    // Wait for static effects to settle, then verify neither layer keeps redrawing.
    pump(400);
    let outs = outputs(&wroot);
    assert_eq!(outs.len(), 2);
    // SAFETY: retained layer contents on the main thread.
    let snap: Vec<Option<usize>> = outs
        .iter()
        .map(|l| unsafe { l.contents() }.map(|c| Retained::as_ptr(&c) as usize))
        .collect();
    pump(500);
    let after: Vec<Option<usize>> = outs
        .iter()
        .map(|l| unsafe { l.contents() }.map(|c| Retained::as_ptr(&c) as usize))
        .collect();
    assert_eq!(
        after, snap,
        "stacked static screen effects must settle without continuous redraw"
    );
    println!("window_screen_effect [c]: stacked order & settle ok, left={left:?}, right={right:?}");

    surface.stop();
    host.close();
    pump(50);
}

// --- (d) Closing a <Window> with ScreenEffect leaves main window unmasked ---

#[component]
fn CloseChildApp() -> impl IntoElement {
    let show_child = signal(true);
    set_interval(Duration::from_millis(10), move || {
        let want = SHOW_CHILD.load(SeqCst);
        if show_child.get_untracked() != want {
            show_child.set(want);
        }
    });
    view()
        .size_full()
        .bg(rgb(0xe07020))
        .child(
            desktop::window()
                .id("close-main")
                .title(TITLE_D_MAIN)
                .default_size(size(px(300.0), px(200.0)))
                .content(|| view().flex_1().bg(rgb(0x8030c0))),
        )
        .child(when(
            move || show_child.get(),
            || {
                desktop::window()
                    .id("close-child")
                    .title(TITLE_D_CHILD)
                    .default_size(size(px(300.0), px(200.0)))
                    .content(|| {
                        view()
                            .flex_1()
                            .bg(rgb(0x2080d0))
                            .child(screen_effect().source(Shader::compile(IDENTITY).unwrap()))
                    })
            },
        ))
}

fn check_close_window_leaves_main_visible(mtm: MainThreadMarker, app: &NSApplication) {
    SHOW_CHILD.store(true, SeqCst);
    let (host, surface) = make_host(mtm, "NSH screen effect host d", (300, 200));
    crate::test_window::show_invisible(&host);
    surface.load(platform::App::Rust(platform::Root::of::<CloseChildApp>()));

    let main_win = until("main window d must appear", || {
        find_window(app, TITLE_D_MAIN)
    });
    let child_win = until("child window d must appear", || {
        find_window(app, TITLE_D_CHILD)
    });
    let hroot = host_root(&surface);
    let mroot = window_root(&main_win);
    let croot = window_root(&child_win);

    until("child window d must render its ScreenEffect", || {
        let rgba = sample_rgba(&croot, 0.5, 0.5);
        (outputs(&croot).len() == 1 && masked(&croot) && is_blue(rgba)).then_some(())
    });
    assert!(!masked(&hroot) && outputs(&hroot).is_empty());
    assert!(!masked(&mroot) && outputs(&mroot).is_empty());

    // Close the child window that owns the ScreenEffect.
    SHOW_CHILD.store(false, SeqCst);
    until("child window d must close", || {
        find_window(app, TITLE_D_CHILD).is_none().then_some(())
    });
    pump(200);

    assert!(
        !masked(&hroot) && outputs(&hroot).is_empty(),
        "host root must have no residual mask or output layer after child window closes"
    );
    assert!(
        !masked(&mroot) && outputs(&mroot).is_empty(),
        "main window must have no residual mask or output layer after child window closes"
    );
    let host_rgba = sample_rgba(&hroot, 0.5, 0.5);
    let main_rgba = sample_rgba(&mroot, 0.5, 0.5);
    assert!(
        is_orange(host_rgba),
        "host root content must stay visible (orange), got {host_rgba:?}"
    );
    assert!(
        is_purple(main_rgba),
        "main window content must stay visible (purple), got {main_rgba:?}"
    );
    println!("window_screen_effect [d]: close window ok, host={host_rgba:?}, main={main_rgba:?}");

    surface.stop();
    host.close();
    pump(50);
}

// --- (e) First-frame ScreenTransition triggered once, live content visible after ---

#[component]
fn TransitionApp() -> impl IntoElement {
    let step = signal(false);
    set_interval(Duration::from_millis(10), move || {
        let want = TRANSITION_STEP.load(SeqCst);
        if step.get_untracked() != want {
            step.set(want);
        }
    });
    desktop::window()
        .id("transition")
        .title(TITLE_E)
        .default_size(size(px(320.0), px(240.0)))
        .content(move || {
            view()
                .flex_1()
                .style_with(move |s| {
                    if step.get() {
                        s.bg(rgb(0x20c0c0))
                    } else {
                        s.bg(rgb(0xd03030))
                    }
                })
                // Tiny corner marker so the test can wait deterministically for
                // GPU device readiness before starting the transition.
                .child(
                    shader()
                        .test_id("gpu-ready")
                        .source(Shader::compile(FILL_MARKER).unwrap())
                        .w(px(4.0))
                        .h(px(4.0)),
                )
                .child(
                    screen_transition()
                        .source(Shader::compile(TRANSITION_MIX).unwrap())
                        .value(move || nsh_core::shader::TransitionKey::Bool(step.get()))
                        .duration(Duration::from_millis(500)),
                )
        })
}

fn check_first_frame_screen_transition(mtm: MainThreadMarker, app: &NSApplication) {
    TRANSITION_STEP.store(false, SeqCst);
    let (host, surface) = make_host(mtm, "NSH screen effect host e", (320, 240));
    surface.load(platform::App::Rust(platform::Root::of::<TransitionApp>()));

    let win = until("window e must appear", || find_window(app, TITLE_E));
    let hroot = host_root(&surface);
    let wroot = window_root(&win);

    // Wait for GPU device open (marker shader presented its first frame).
    until("GPU device must be ready for window e", || {
        gpu_ready(&wroot).then_some(())
    });

    assert!(
        outputs(&hroot).is_empty(),
        "host root must not keep window e's ScreenTransition layer"
    );
    assert_eq!(
        outputs(&wroot).len(),
        1,
        "window e root must own the first-frame ScreenTransition layer"
    );
    assert!(
        !masked(&wroot),
        "idle ScreenTransition must not mask window e before trigger"
    );
    let before = sample_rgba(&wroot, 0.5, 0.5);
    assert!(
        is_red(before),
        "window e must show red before transition, got {before:?}"
    );

    // Trigger one transition and verify a blended mid-transition frame renders
    // on window e's root layer, then settles to live cyan content.
    TRANSITION_STEP.store(true, SeqCst);
    let during = until(
        "ScreenTransition must render blended frame on window e",
        || {
            let outs = outputs(&wroot);
            let running =
                masked(&wroot) && outs.len() == 1 && unsafe { outs[0].contents() }.is_some();
            if !running {
                return None;
            }
            let rgba = sample_rgba(&wroot, 0.5, 0.5);
            is_mid_blend(rgba).then_some(rgba)
        },
    );

    let after = until("ScreenTransition must finish and show cyan content", || {
        let outs = outputs(&wroot);
        let done = !masked(&wroot) && outs.len() == 1 && unsafe { outs[0].contents() }.is_none();
        if !done {
            return None;
        }
        let rgba = sample_rgba(&wroot, 0.5, 0.5);
        is_cyan(rgba).then_some(rgba)
    });

    assert!(
        outputs(&hroot).is_empty() && !masked(&hroot),
        "host root must remain clean after ScreenTransition finishes"
    );
    println!(
        "window_screen_effect [e]: ScreenTransition ok, before={before:?}, during={during:?}, after={after:?}"
    );

    surface.stop();
    host.close();
    pump(50);
}

// --- (f, g) A <Window> with a ScreenEffect declared inside an open <Window> ---

#[component]
fn NestedApp() -> impl IntoElement {
    let open = signal(false);
    set_interval(Duration::from_millis(10), move || {
        let want = OPEN_SECOND.load(SeqCst);
        if open.get_untracked() != want {
            open.set(want);
        }
    });
    desktop::window()
        .id("nested-outer")
        .title(TITLE_F_OUTER)
        .default_size(size(px(320.0), px(240.0)))
        .content(move || {
            view()
                .flex_1()
                .bg(rgb(0x8030c0))
                // Its first frame shows that the GPU device is open.
                .child(
                    shader()
                        .test_id("gpu-ready")
                        .source(Shader::compile(FILL_MARKER).unwrap())
                        .w(px(4.0))
                        .h(px(4.0)),
                )
                // Keeps frames running while the inner window opens.
                .child(when(
                    || OUTER_ANIMATES.load(SeqCst),
                    || screen_effect().source(Shader::compile(ANIMATED).unwrap()),
                ))
                .child(when(
                    move || open.get(),
                    || {
                        desktop::window()
                            .id("nested-inner")
                            .title(TITLE_F_INNER)
                            .default_size(size(px(300.0), px(200.0)))
                            .content(|| {
                                view().flex_1().bg(rgb(0x20b040)).child(
                                    screen_effect().source(Shader::compile(IDENTITY).unwrap()),
                                )
                            })
                    },
                ))
        })
}

fn check_nested_window(mtm: MainThreadMarker, app: &NSApplication, animates: bool) {
    OUTER_ANIMATES.store(animates, SeqCst);
    OPEN_SECOND.store(false, SeqCst);
    let (host, surface) = make_host(mtm, "NSH screen effect host f", (320, 240));
    surface.load(platform::App::Rust(platform::Root::of::<NestedApp>()));

    let outer = until("outer window f must appear", || {
        find_window(app, TITLE_F_OUTER)
    });
    let oroot = window_root(&outer);
    until("GPU device must be ready for window f", || {
        gpu_ready(&oroot).then_some(())
    });

    if animates {
        until("outer window must render its animated ScreenEffect", || {
            (masked(&oroot) && is_purple(sample_rgba(&oroot, 0.5, 0.5))).then_some(())
        });
    }

    OPEN_SECOND.store(true, SeqCst);
    let inner = until("inner window f must appear", || {
        find_window(app, TITLE_F_INNER)
    });
    let iroot = window_root(&inner);
    let inner_rgba = until("inner window f must render its ScreenEffect", || {
        if outputs(&iroot).len() != 1 || !masked(&iroot) {
            return None;
        }
        let rgba = sample_rgba(&iroot, 0.5, 0.5);
        is_green(rgba).then_some(rgba)
    });

    // The inner window's view was a dialog over the outer one until it opened.
    assert_eq!(
        outputs(&oroot).len(),
        usize::from(animates),
        "outer window must have only its own output layer"
    );
    assert_eq!(
        masked(&oroot),
        animates,
        "outer window must be masked by its own effect alone"
    );
    let outer_rgba = sample_rgba(&oroot, 0.5, 0.5);
    assert!(
        is_purple(outer_rgba),
        "outer window must keep its color, got {outer_rgba:?}"
    );
    let case = if animates { 'g' } else { 'f' };
    println!(
        "window_screen_effect [{case}]: nested window ok, outer={outer_rgba:?}, inner={inner_rgba:?}"
    );

    surface.stop();
    host.close();
    pump(50);
}

// --- (h) A ScreenEffect added to a minimized <Window>, which AppKit restores ---

#[component]
fn MinimizedApp() -> impl IntoElement {
    let effect = signal(false);
    set_interval(Duration::from_millis(10), move || {
        let want = OPEN_SECOND.load(SeqCst);
        if effect.get_untracked() != want {
            effect.set(want);
        }
    });
    view()
        .size_full()
        .child(
            desktop::window()
                .id("minimized")
                .title(TITLE_H_MINIMIZED)
                .default_size(size(px(320.0), px(240.0)))
                .content(move || {
                    view().flex_1().bg(rgb(0x2080d0)).child(when(
                        move || effect.get(),
                        || screen_effect().source(Shader::compile(IDENTITY).unwrap()),
                    ))
                }),
        )
        // Keeps frames running while the other window is off screen.
        .child(
            desktop::window()
                .id("animated")
                .title(TITLE_H_ANIMATED)
                .default_size(size(px(200.0), px(150.0)))
                .content(|| {
                    view()
                        .flex_1()
                        .bg(rgb(0x8030c0))
                        .child(screen_effect().source(Shader::compile(ANIMATED).unwrap()))
                }),
        )
}

fn check_restored_window(mtm: MainThreadMarker, app: &NSApplication) {
    OPEN_SECOND.store(false, SeqCst);
    let (host, surface) = make_host(mtm, "NSH screen effect host h", (320, 240));
    surface.load(platform::App::Rust(platform::Root::of::<MinimizedApp>()));

    let win = until("window h must appear", || {
        find_window(app, TITLE_H_MINIMIZED)
    });
    let wroot = window_root(&win);
    let animated = until("animated window h must appear", || {
        find_window(app, TITLE_H_ANIMATED)
    });
    let aroot = window_root(&animated);
    until("animated window h must render its ScreenEffect", || {
        (masked(&aroot) && is_purple(sample_rgba(&aroot, 0.5, 0.5))).then_some(())
    });

    win.miniaturize(None);
    until("window h must leave the screen", || {
        (!win.isVisible()).then_some(())
    });
    pump(300);
    OPEN_SECOND.store(true, SeqCst);
    until("window h must get its ScreenEffect while minimized", || {
        (outputs(&wroot).len() == 1 && masked(&wroot)).then_some(())
    });
    pump(300);
    assert!(!win.isVisible(), "window h must still be minimized");

    // As the Dock restores it: the app does not show it, and nothing in it
    // changes.
    win.deminiaturize(None);
    let rgba = until("restored window h must render its ScreenEffect", || {
        let rgba = sample_rgba(&wroot, 0.5, 0.5);
        is_blue(rgba).then_some(rgba)
    });
    println!("window_screen_effect [h]: restored window ok, rgba={rgba:?}");

    surface.stop();
    host.close();
    pump(50);
}

// --- (i) An embedded surface that rendered in no window joins a visible one ---

#[component]
fn DetachedApp() -> impl IntoElement {
    view()
        .size_full()
        .bg(rgb(0x2080d0))
        .child(screen_effect().source(Shader::compile(IDENTITY).unwrap()))
}

fn check_detached_surface(mtm: MainThreadMarker) {
    let (host, surface) = make_host(mtm, "NSH screen effect host i", (320, 240));
    host.setContentView(Some(&NSView::new(mtm)));
    crate::test_window::show_invisible(&host);
    surface.load(platform::App::Rust(platform::Root::of::<DetachedApp>()));
    let hroot = host_root(&surface);
    until("detached surface i must mount its ScreenEffect", || {
        (outputs(&hroot).len() == 1 && masked(&hroot)).then_some(())
    });
    pump(300);

    host.setContentView(Some(&surface.view()));
    let rgba = until("attached surface i must render its ScreenEffect", || {
        let rgba = sample_rgba(&hroot, 0.5, 0.5);
        is_blue(rgba).then_some(rgba)
    });
    println!("window_screen_effect [i]: attached surface ok, rgba={rgba:?}");

    surface.stop();
    host.close();
    pump(50);
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();

    check_first_frame(mtm, &app);
    check_second_window_warm_device(mtm, &app);
    check_stacked_effects(mtm, &app);
    check_close_window_leaves_main_visible(mtm, &app);
    check_first_frame_screen_transition(mtm, &app);
    check_nested_window(mtm, &app, false);
    check_nested_window(mtm, &app, true);
    check_restored_window(mtm, &app);
    check_detached_surface(mtm);
}
