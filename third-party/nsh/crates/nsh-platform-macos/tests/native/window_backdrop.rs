//! A window's `backdrop` and `transparent` attributes are independent on
//! AppKit:
//! - setting `backdrop` alone adds an `NSVisualEffectView` behind the root
//!   and clears the container layer's background, while leaving `NSWindow`
//!   opaque with an opaque background color so a standard title bar stays
//!   opaque behind the traffic lights and title;
//! - clearing `backdrop` to `Backdrop::None` removes the effect view and
//!   restores the container layer's background without leaving the window
//!   stuck non-opaque or `clearColor`;
//! - updating the surface background while a backdrop is active keeps the
//!   container layer clear;
//! - an explicit `transparent: true` survives adding and clearing a backdrop,
//!   and setting `transparent: false` restores an opaque window background
//!   even when the surface has no opaque fallback color (as an embedded
//!   `AppView` does).

use std::{
    sync::atomic::{AtomicU8, Ordering::SeqCst},
    time::{Duration, Instant},
};

use nsh_core::{
    desktop::{Backdrop, TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::desktop,
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, rc::Retained},
    objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSColorSpace, NSEventMask, NSView,
        NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
        NSVisualEffectView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize, NSString},
};

const TITLE: &str = "NSH window backdrop";
const EMBEDDED_TITLE: &str = "NSH window backdrop embedded";

/// Which attribute transition the app applies next (0: initial).
static STEP: AtomicU8 = AtomicU8::new(0);
/// The last step the app applied.
static APPLIED: AtomicU8 = AtomicU8::new(0);

#[component]
fn Content() -> impl IntoElement {
    let window = desktop::current_window();
    set_interval(Duration::from_millis(10), move || {
        let want = STEP.load(SeqCst);
        if want == APPLIED.load(SeqCst) {
            return;
        }
        let mut attrs = WindowAttributes::default();
        match want {
            1 => attrs.backdrop = Some(Backdrop::Sidebar),
            2 => attrs.backdrop = Some(Backdrop::Popover),
            3 => attrs.backdrop = Some(Backdrop::None),
            4 => attrs.transparent = Some(true),
            5 => attrs.backdrop = Some(Backdrop::Hud),
            6 => attrs.backdrop = Some(Backdrop::None),
            7 => attrs.transparent = Some(false),
            8 => {
                let mut bar = TitleBarOptions::default();
                bar.style = TitleBarStyle::Hidden;
                attrs.title_bar = Some(bar);
                attrs.backdrop = Some(Backdrop::Sidebar);
            }
            9 => {
                let mut bar = TitleBarOptions::default();
                bar.style = TitleBarStyle::Default;
                attrs.title_bar = Some(bar);
            }
            _ => return,
        }
        window.set(attrs);
        APPLIED.store(want, SeqCst);
    });
    // Transparent content so any window background behind it shows through.
    view()
        .flex_1()
        .bg(rgba(0x00000000))
        .child(text("Backdrop check").text_size(px(14.0)))
}

/// Host with an opaque root fill (as a standalone surface has), so
/// `surface.background` is opaque and can also change while a backdrop is set.
#[component]
fn OpaqueSurfaceApp() -> impl IntoElement {
    let dark_bg = signal(false);
    set_interval(Duration::from_millis(10), move || {
        let want_dark = STEP.load(SeqCst) == 2;
        if dark_bg.get_untracked() != want_dark {
            dark_bg.set(want_dark);
        }
    });
    view()
        .size_full()
        .style_with(move |s| {
            if dark_bg.get() {
                s.bg(rgb(0x181a1f))
            } else {
                s.bg(rgb(0xf4f5f7))
            }
        })
        .child(
            desktop::window()
                .id("main")
                .title(TITLE)
                .default_size(size(px(400.0), px(240.0)))
                .content(content),
        )
}

/// Embedded host with no filling root view (`surface.background` falls back to
/// transparent `rgba(0, 0, 0, 0)`): its `<Window>` must still get an opaque
/// `NSWindow` background color.
#[component]
fn EmbeddedSurfaceApp() -> impl IntoElement {
    desktop::window()
        .id("embedded")
        .title(EMBEDDED_TITLE)
        .default_size(size(px(360.0), px(200.0)))
        .content(content)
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

fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        pump(10);
    }
}

fn apply_step(step: u8) {
    STEP.store(step, SeqCst);
    until(&format!("step {step}"), || {
        (APPLIED.load(SeqCst) == step).then_some(())
    });
    // Let the engine's mount batch reach the main queue and apply to AppKit.
    pump(120);
}

fn effect_views(container: &NSView) -> Vec<Retained<NSVisualEffectView>> {
    container
        .subviews()
        .iter()
        .filter_map(|v| v.downcast::<NSVisualEffectView>().ok())
        .collect()
}

fn window_bg_rgba(window: &NSWindow) -> (f64, f64, f64, f64) {
    let color = window.backgroundColor();
    let srgb = color
        .colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())
        .unwrap_or(color);
    (
        srgb.redComponent(),
        srgb.greenComponent(),
        srgb.blueComponent(),
        srgb.alphaComponent(),
    )
}

fn window_bg_alpha(window: &NSWindow) -> f64 {
    window_bg_rgba(window).3
}

fn container_layer_has_bg(container: &NSView) -> bool {
    container
        .layer()
        .is_some_and(|layer| layer.backgroundColor().is_some())
}

/// Samples the alpha of the top title-bar strip (right side, away from the
/// traffic lights and title text) from the window server's composited image
/// of `window` alone. Returns `None` if WindowServer capture is unavailable
/// or blank (for example on a locked screen, where the whole image is clear).
fn title_bar_right_alpha(window: &NSWindow) -> Option<f64> {
    use objc2_core_foundation::{CFArray, CFRetained, CGPoint, CGRect, CGSize};
    type Create =
        unsafe extern "C" fn(CGRect, *const CFArray, u32) -> *mut objc2_core_graphics::CGImage;
    // SAFETY: looking up a CoreGraphics symbol in the current process.
    let symbol = unsafe {
        libc::dlsym(
            libc::RTLD_DEFAULT,
            c"CGWindowListCreateImageFromArray".as_ptr(),
        )
    };
    if symbol.is_null() {
        return None;
    }
    // SAFETY: CoreGraphics' function with this C signature.
    let create: Create = unsafe { std::mem::transmute(symbol) };
    let mtm = MainThreadMarker::from(window);
    let primary = objc2_app_kit::NSScreen::screens(mtm).firstObject()?.frame();
    let frame = window.frame();
    let rect = CGRect::new(
        CGPoint::new(
            frame.origin.x,
            primary.size.height - frame.origin.y - frame.size.height,
        ),
        CGSize::new(frame.size.width, frame.size.height),
    );
    let mut ids: Vec<*const std::ffi::c_void> = vec![window.windowNumber() as usize as *const _];
    // SAFETY: window numbers as raw pointer-sized values, no callbacks.
    let array =
        unsafe { CFArray::new(None, ids.as_mut_ptr(), ids.len() as isize, std::ptr::null()) }?;
    // SAFETY: valid CGRect and CFArray; returns a +1 retained CGImage or null.
    let image = std::ptr::NonNull::new(unsafe { create(rect, &*array, 1 << 3) })?;
    // SAFETY: adopting the +1 retained CGImage.
    let image = unsafe { CFRetained::from_raw(image) };
    let rep = objc2_app_kit::NSBitmapImageRep::initWithCGImage(
        <objc2_app_kit::NSBitmapImageRep as objc2::AnyThread>::alloc(),
        &image,
    );
    let sample_alpha = |fx: f64, fy: f64| -> Option<f64> {
        let x = (rep.pixelsWide() as f64 * fx) as isize;
        let y = (rep.pixelsHigh() as f64 * fy) as isize;
        let color = rep.colorAtX_y(x, y)?;
        let srgb = color
            .colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())
            .unwrap_or(color);
        Some(srgb.alphaComponent())
    };
    // On a locked screen WindowServer returns a completely transparent image;
    // only check the title bar when the window body itself composited.
    if sample_alpha(0.5, 0.6)? < 0.99 {
        return None;
    }
    sample_alpha(0.85, 0.05)
}

#[allow(clippy::field_reassign_with_default)]
fn check_opaque_surface(mtm: MainThreadMarker, app: &NSApplication) {
    STEP.store(0, SeqCst);
    APPLIED.store(0, SeqCst);

    // SAFETY: created on the main thread and retained until closed below.
    let host = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(120.0, 120.0), NSSize::new(400.0, 240.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained until `host.close()` below.
    unsafe { host.setReleasedWhenClosed(false) };
    host.setTitle(&NSString::from_str("NSH window backdrop host"));

    let mut options = platform::AppOptions::default();
    options.size = (400, 240);
    let surface = platform::AppView::new(mtm, options);
    host.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<OpaqueSurfaceApp>()));

    let window: Retained<NSWindow> = until("the app's window", || {
        app.windows()
            .iter()
            .find(|w| w.title().to_string() == TITLE && w.isVisible())
    });
    pump(120);
    let container = window.contentView().expect("window content view");

    // 0. Initial default window: opaque, opaque background, no backdrop view.
    assert!(window.isOpaque(), "default window must be opaque");
    assert!(
        window_bg_alpha(&window) >= 0.99,
        "default window must have an opaque backgroundColor, got alpha={}",
        window_bg_alpha(&window)
    );
    assert!(
        container_layer_has_bg(&container),
        "default window must paint container layer background from opaque surface"
    );
    assert!(
        effect_views(&container).is_empty(),
        "default window must not have a backdrop view"
    );

    // 1. Setting `backdrop: Sidebar` on a standard-titlebar window adds an
    //    NSVisualEffectView below the root and clears the container layer,
    //    while keeping the NSWindow itself opaque so the native title bar is
    //    not made hollow/transparent.
    apply_step(1);
    let views = effect_views(&container);
    assert_eq!(
        views.len(),
        1,
        "sidebar backdrop must install one effect view"
    );
    assert_eq!(views[0].material(), NSVisualEffectMaterial::Sidebar);
    assert_eq!(
        views[0].blendingMode(),
        NSVisualEffectBlendingMode::BehindWindow
    );
    assert_eq!(
        views[0].state(),
        NSVisualEffectState::FollowsWindowActiveState
    );
    assert!(
        container.subviews().firstObject().as_deref() == Some(views[0].as_ref()),
        "backdrop view must sit below the root view"
    );
    assert!(
        !container_layer_has_bg(&container),
        "container layer background must be cleared under a backdrop"
    );
    assert!(
        window.isOpaque(),
        "setting backdrop alone must keep NSWindow opaque"
    );
    assert!(
        window_bg_alpha(&window) >= 0.99,
        "setting backdrop alone must keep an opaque window backgroundColor, got alpha={}",
        window_bg_alpha(&window)
    );
    if let Some(alpha) = title_bar_right_alpha(&window) {
        assert!(
            alpha >= 0.99,
            "standard title bar must stay opaque with backdrop, got composited alpha={alpha}"
        );
    }

    // 2. Switching to `backdrop: Popover` while `surface.background` changes
    //    reuses the view, updates state, keeps the window opaque, and leaves
    //    the container layer clear behind the backdrop view.
    apply_step(2);
    let views = effect_views(&container);
    assert_eq!(
        views.len(),
        1,
        "switching backdrop must reuse the effect view"
    );
    assert_eq!(views[0].material(), NSVisualEffectMaterial::Popover);
    assert_eq!(views[0].state(), NSVisualEffectState::Active);
    assert!(
        window.isOpaque(),
        "popover backdrop alone keeps NSWindow opaque"
    );
    let (r, _, _, a) = window_bg_rgba(&window);
    assert!(
        a >= 0.99 && r < 0.2,
        "surface background change while backdrop is active must update opaque window backgroundColor to dark (0x181a1f), got r={r:.3} a={a:.3}"
    );
    assert!(
        !container_layer_has_bg(&container),
        "updating surface background while a backdrop is active must keep container layer clear"
    );

    // 3. Clearing `backdrop: None` (without mentioning `transparent`) must
    //    remove the effect view, stay opaque, and restore container layer bg.
    apply_step(3);
    assert!(
        effect_views(&container).is_empty(),
        "clearing backdrop must remove the effect view"
    );
    assert!(
        window.isOpaque(),
        "clearing backdrop must not leave NSWindow stuck non-opaque"
    );
    let (r, _, _, a) = window_bg_rgba(&window);
    assert!(
        a >= 0.99 && r > 0.9,
        "clearing backdrop must restore light surface backgroundColor (0xf4f5f7), got r={r:.3} a={a:.3}"
    );
    assert!(
        container_layer_has_bg(&container),
        "clearing backdrop must restore container layer background"
    );

    // 4. Explicit `transparent: true` makes the window non-opaque with clearColor.
    apply_step(4);
    assert!(
        !window.isOpaque(),
        "transparent: true must make NSWindow non-opaque"
    );
    assert!(
        window_bg_alpha(&window) <= 0.01,
        "transparent: true must set clearColor, got alpha={}",
        window_bg_alpha(&window)
    );
    assert!(
        !container_layer_has_bg(&container),
        "transparent: true must clear container layer background"
    );

    // 5 & 6. Adding then clearing `backdrop` while `transparent: true` preserves
    //        the explicit transparency.
    apply_step(5);
    let views = effect_views(&container);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].material(), NSVisualEffectMaterial::HUDWindow);
    assert_eq!(views[0].state(), NSVisualEffectState::Active);
    assert!(
        !window.isOpaque(),
        "explicit transparent: true stays non-opaque with backdrop"
    );

    apply_step(6);
    assert!(effect_views(&container).is_empty());
    assert!(
        !window.isOpaque(),
        "clearing backdrop must preserve explicit transparent: true"
    );
    assert!(
        window_bg_alpha(&window) <= 0.01,
        "clearing backdrop must preserve clearColor when transparent: true, got alpha={}",
        window_bg_alpha(&window)
    );

    // 7. Explicit `transparent: false` restores opacity, non-clear window bg,
    //    and container layer background.
    apply_step(7);
    assert!(
        window.isOpaque(),
        "transparent: false must restore NSWindow opacity"
    );
    assert!(
        window_bg_alpha(&window) >= 0.99,
        "transparent: false must restore an opaque backgroundColor, got alpha={}",
        window_bg_alpha(&window)
    );
    assert!(
        container_layer_has_bg(&container),
        "transparent: false without backdrop must restore container layer background"
    );

    // 8 & 9. Hidden title bar with backdrop, then back to standard title bar.
    apply_step(8);
    assert!(
        window
            .styleMask()
            .contains(NSWindowStyleMask::FullSizeContentView),
        "hidden title bar enables FullSizeContentView"
    );
    assert!(window.titlebarAppearsTransparent());
    let views = effect_views(&container);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].frame().size, container.bounds().size);
    assert!(window.isOpaque());

    apply_step(9);
    assert!(
        !window
            .styleMask()
            .contains(NSWindowStyleMask::FullSizeContentView),
        "standard title bar clears FullSizeContentView"
    );
    assert!(!window.titlebarAppearsTransparent());
    assert!(window.isOpaque());
    assert!(window_bg_alpha(&window) >= 0.99);
    if let Some(alpha) = title_bar_right_alpha(&window) {
        assert!(
            alpha >= 0.99,
            "returning to standard title bar with backdrop must stay opaque, got alpha={alpha}"
        );
    }

    surface.stop();
    host.close();
}

#[allow(clippy::field_reassign_with_default)]
fn check_embedded_surface(mtm: MainThreadMarker, app: &NSApplication) {
    STEP.store(0, SeqCst);
    APPLIED.store(0, SeqCst);

    // SAFETY: created on the main thread and retained until closed below.
    let host = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(160.0, 160.0), NSSize::new(360.0, 200.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained until `host.close()` below.
    unsafe { host.setReleasedWhenClosed(false) };
    host.setTitle(&NSString::from_str("NSH window backdrop embedded host"));

    let mut options = platform::AppOptions::default();
    options.size = (360, 200);
    let surface = platform::AppView::new(mtm, options);
    host.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(
        platform::Root::of::<EmbeddedSurfaceApp>(),
    ));

    let window: Retained<NSWindow> = until("the embedded app's window", || {
        app.windows()
            .iter()
            .find(|w| w.title().to_string() == EMBEDDED_TITLE && w.isVisible())
    });
    pump(120);

    // Even when the embedded surface's own fallback background is transparent
    // (`rgba(0, 0, 0, 0)`), an opaque `<Window>` must get an opaque NSWindow
    // backgroundColor (`windowBackgroundColor`), never clear.
    assert!(window.isOpaque(), "embedded app's <Window> must be opaque");
    assert!(
        window_bg_alpha(&window) >= 0.99,
        "embedded app's opaque <Window> must not get clear backgroundColor, got alpha={}",
        window_bg_alpha(&window)
    );
    if let Some(alpha) = title_bar_right_alpha(&window) {
        assert!(
            alpha >= 0.99,
            "embedded app's opaque <Window> title bar must stay opaque, got alpha={alpha}"
        );
    }

    // Switching transparent: true -> false restores an opaque window background
    // even without an opaque `surface.background`.
    apply_step(4);
    assert!(!window.isOpaque());
    assert!(window_bg_alpha(&window) <= 0.01);

    apply_step(7);
    assert!(window.isOpaque());
    assert!(
        window_bg_alpha(&window) >= 0.99,
        "transparent: false without opaque surface.background must restore windowBackgroundColor, got alpha={}",
        window_bg_alpha(&window)
    );

    surface.stop();
    host.close();
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();

    check_opaque_surface(mtm, &app);
    check_embedded_surface(mtm, &app);
    println!("window_backdrop: all backdrop/transparent transitions passed");
}
