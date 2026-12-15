//! Glass on the popups of `nsh/base`: a popover, whose popup shows in a
//! panel of its own beyond the window (`popup.rs`), and a sheet's panel,
//! an overlay over the window's content, each draw `glassEffect` as an
//! `NSGlassEffectView` where AppKit has one (macOS 26), as any view does.
//! (A `Dialog`'s popup is a modal's view: `modal_fade.rs` keeps its glass.)
//! `NSH_GLASS_SHOTS=<dir>` also saves the composited pictures, in the dark
//! appearance with `NSH_GLASS_DARK=1`.

use std::time::{Duration, Instant};

use nsh_base::{popover, sheet};
use nsh_core::{GlassEffect, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message,
        rc::Retained,
        runtime::{AnyClass, NSObjectProtocol},
    },
    objc2_app_kit::{
        NSAccessibility, NSAppearanceCustomization, NSApplication, NSBackingStoreType, NSView,
        NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSSize, NSString},
};

const VIEWPORT: (f64, f64) = (520.0, 420.0);

/// Stripes and text behind the popups, for the glass to take in.
fn backdrop() -> impl IntoElement {
    let colors = [0xe8453c, 0xf6b026, 0x34a853, 0x4285f4, 0x9c27b0, 0x111111];
    let mut v = view().absolute().inset_0().flex_row();
    for c in colors {
        v = v.child(
            view()
                .flex_1()
                .bg(rgb(c))
                .child(text("Glass").text_size(px(28.0)).text_color(rgb(0xffffff))),
        );
    }
    v
}

fn glass_panel(id: &'static str, label: &'static str) -> impl IntoElement {
    view()
        .test_id(id)
        .w(px(220.0))
        .p(px(16.0))
        .rounded(px(18.0))
        .glass_effect(GlassEffect::Regular)
        .backdrop_blur(20.0)
        .child(text(label).text_size(px(15.0)))
}

#[component]
fn PopoverPage() -> impl IntoElement {
    view()
        .size_full()
        .child(backdrop())
        .p(px(24.0))
        .items_center()
        .child(
            popover()
                .default_open(true)
                .placement(Placement::Bottom)
                .trigger(
                    view()
                        .w(px(90.0))
                        .h(px(28.0))
                        .bg(rgb(0xffffff))
                        .child(text("Open")),
                )
                .child(glass_panel("glass-popover", "A glass popover")),
        )
}

#[component]
fn SheetPage() -> impl IntoElement {
    view().size_full().child(backdrop()).child(
        sheet().open(|| Some(true)).child(
            view()
                .test_id("glass-sheet")
                .h(px(200.0))
                .m(px(8.0))
                .p(px(20.0))
                .rounded(px(28.0))
                .glass_effect(GlassEffect::Regular)
                .backdrop_blur(20.0)
                .child(text("A glass sheet").text_size(px(17.0))),
        ),
    )
}

fn find(view: &NSView, matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    if matches(view) {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|c| find(&c, matches))
}

fn find_anywhere(matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    app.windows()
        .iter()
        .filter(|w| w.isVisible())
        .filter_map(|w| w.contentView())
        .find_map(|v| find(&v, matches))
}

fn view_with_id(id: &str) -> Option<Retained<NSView>> {
    find_anywhere(&|v| {
        v.accessibilityIdentifier()
            .is_some_and(|value| value.to_string() == id)
    })
}

fn pump(ms: u64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let deadline = Instant::now() + Duration::from_millis(ms);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { objc2_foundation::NSDefaultRunLoopMode };
    while Instant::now() < deadline {
        if let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            objc2_app_kit::NSEventMask::Any,
            Some(&NSDate::dateWithTimeIntervalSinceNow(0.005)),
            mode,
            true,
        ) {
            app.sendEvent(&e);
        }
        app.updateWindows();
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        pump(10);
    }
}

/// Whether a glass view is in `view`'s subtree.
fn has_glass(view: &NSView) -> bool {
    let Some(class) = AnyClass::get(c"NSGlassEffectView") else {
        return false;
    };
    find(view, &|v| v.isKindOfClass(class)).is_some()
}

/// The window and its child windows as the window server composited them.
fn save_shot(window: &NSWindow, path: &std::path::Path) {
    use objc2_core_foundation::{CFArray, CFRetained, CGPoint, CGRect, CGSize};
    type Create =
        unsafe extern "C" fn(CGRect, *const CFArray, u32) -> *mut objc2_core_graphics::CGImage;
    // SAFETY: looks a symbol up.
    let symbol = unsafe {
        libc::dlsym(
            libc::RTLD_DEFAULT,
            c"CGWindowListCreateImageFromArray".as_ptr(),
        )
    };
    assert!(!symbol.is_null());
    // SAFETY: CoreGraphics' function of this signature.
    let create: Create = unsafe { std::mem::transmute(symbol) };
    let mtm = MainThreadMarker::from(window);
    let primary = objc2_app_kit::NSScreen::screens(mtm)
        .firstObject()
        .unwrap()
        .frame();
    let frame = window.frame();
    let rect = CGRect::new(
        CGPoint::new(
            frame.origin.x,
            primary.size.height - frame.origin.y - frame.size.height,
        ),
        CGSize::new(frame.size.width, frame.size.height),
    );
    let mut ids: Vec<*const std::ffi::c_void> = Vec::new();
    if let Some(children) = window.childWindows() {
        for child in children.to_vec().iter().rev() {
            if child.isVisible() {
                ids.push(child.windowNumber() as usize as *const _);
            }
        }
    }
    ids.push(window.windowNumber() as usize as *const _);
    // SAFETY: window numbers as values, no callbacks.
    let array =
        unsafe { CFArray::new(None, ids.as_mut_ptr(), ids.len() as isize, std::ptr::null()) }
            .unwrap();
    // SAFETY: as the function takes them; a +1 image or null.
    let image = unsafe { create(rect, &*array, 1 << 3) };
    let Some(image) = std::ptr::NonNull::new(image) else {
        println!("glass_overlays: no composited picture");
        return;
    };
    // SAFETY: a +1 image.
    let image = unsafe { CFRetained::from_raw(image) };
    let rep = objc2_app_kit::NSBitmapImageRep::initWithCGImage(
        <objc2_app_kit::NSBitmapImageRep as objc2::AnyThread>::alloc(),
        &image,
    );
    // SAFETY: AppKit's encoder.
    let data = unsafe {
        rep.representationUsingType_properties(
            objc2_app_kit::NSBitmapImageFileType::PNG,
            &objc2_foundation::NSDictionary::new(),
        )
    }
    .unwrap();
    std::fs::write(path, data.to_vec()).unwrap();
    println!("glass_overlays: saved {}", path.display());
}

fn check(
    window: &NSWindow,
    case: &str,
    id: &str,
    shots: Option<&std::path::Path>,
    failures: &mut Vec<String>,
) {
    until(&format!("{case}: the panel"), || {
        view_with_id(id).is_some_and(|v| v.frame().size.width > 0.0)
    });
    // Past the entrance.
    pump(800);
    let panel = view_with_id(id).unwrap();
    let glass_class = AnyClass::get(c"NSGlassEffectView");
    if case == "popover" && panel.window().as_deref() == Some(window) {
        failures.push(format!("{case}: the popup is not in a panel of its own"));
    }
    if glass_class.is_some() && !has_glass(&panel) {
        failures.push(format!("{case}: no NSGlassEffectView in the panel"));
    }
    println!(
        "glass_overlays: {case}: glass class {}, glass view {}, panel in {}",
        glass_class.is_some(),
        has_glass(&panel),
        if panel.window().as_deref() == Some(window) {
            "the window"
        } else {
            "a child window"
        }
    );
    if let Some(dir) = shots {
        let appearance = if window
            .effectiveAppearance()
            .name()
            .to_string()
            .contains("Dark")
        {
            "dark"
        } else {
            "light"
        };
        save_shot(window, &dir.join(format!("{case}-{appearance}.png")));
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    if std::env::var_os("NSH_GLASS_DARK").is_some() {
        // SAFETY: AppKit's appearance name constant.
        let name = unsafe { objc2_app_kit::NSAppearanceNameDarkAqua };
        app.setAppearance(objc2_app_kit::NSAppearance::appearanceNamed(name).as_deref());
    }
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(
                NSPoint::new(200.0, 200.0),
                NSSize::new(VIEWPORT.0, VIEWPORT.1),
            ),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH glass overlays"));
    let options = platform::AppOptions {
        size: (VIEWPORT.0 as i32, VIEWPORT.1 as i32),
        ..Default::default()
    };
    let surface: std::rc::Rc<platform::AppView> = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    let shots = std::env::var_os("NSH_GLASS_SHOTS").map(std::path::PathBuf::from);
    let mut failures = Vec::new();

    surface.load(platform::App::Rust(platform::Root::of::<PopoverPage>()));
    check(
        &window,
        "popover",
        "glass-popover",
        shots.as_deref(),
        &mut failures,
    );

    surface.load(platform::App::Rust(platform::Root::of::<SheetPage>()));
    pump(100);
    check(
        &window,
        "sheet",
        "glass-sheet",
        shots.as_deref(),
        &mut failures,
    );

    surface.stop();
    window.close();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!("glass_overlays: popups of nsh/base draw their glass");
}
