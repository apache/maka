//! What an accessibility client finds under the pointer where siblings
//! overlap: the one drawn on top.

use nsh_core::{element::Root, prelude::*};
use nsh_platform_macos::{
    AppOptions, AppView,
    objc2::{MainThreadMarker, MainThreadOnly},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSObjectNSAccessibility, NSView,
        NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};

/// Three squares over (65, 65) in a scroll view, which reads them top to
/// bottom: the middle one is drawn on top. Two texts shown as leaf layers
/// (#2066), the second over the first at (250, 30).
#[component]
fn Screen() -> impl IntoElement {
    let square = |name: &'static str, at: f32| {
        view()
            .label(name)
            .absolute()
            .left(px(at))
            .top(px(at))
            .w(px(60.))
            .h(px(60.))
    };
    let line =
        |name: &'static str, top: f32| text(name).absolute().top(px(top)).w(px(100.)).h(px(40.));
    view()
        .flex_row()
        .child(
            scroll()
                .w(px(200.))
                .h(px(200.))
                .child(square("first", 10.))
                .child(square("middle", 30.).z_index(2))
                .child(square("last", 50.).z_index(1)),
        )
        .child(
            view()
                .w(px(100.))
                .child(line("under", 0.))
                .child(line("over", 20.)),
        )
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let _application = NSApplication::sharedApplication(mtm);
    // SAFETY: ordinary AppKit window, kept alive until the app stops.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(40., 30.), NSSize::new(300., 200.)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let app = AppView::new(
        mtm,
        AppOptions {
            size: (300, 200),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    crate::test_window::show_background(&window);
    app.load(Root::of::<Screen>().into());
    let root = app.view();
    let content = window.convertRectToScreen(root.convertRect_toView(root.bounds(), None));
    // The name of what a client finds at (x, y) from the root's top left.
    let hit = |x: f64, y: f64| -> Option<String> {
        let at = NSPoint::new(
            content.origin.x + x,
            content.origin.y + content.size.height - y,
        );
        let hit = window.accessibilityHitTest(at)?.downcast::<NSView>().ok()?;
        let value = hit
            .accessibilityValue()
            .and_then(|v| v.downcast::<NSString>().ok());
        Some(hit.accessibilityLabel().or(value)?.to_string())
    };
    until(|| hit(250., 50.).as_deref() == Some("over"));
    assert_eq!(hit(65., 65.).as_deref(), Some("middle"));
    assert_eq!(hit(250., 30.).as_deref(), Some("over"));

    app.stop();
    window.close();
    println!("accessibility overlap: ok");
}

fn until(mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.02));
    }
}
