//! Plain rows with a rule are shown as layers in their parent (#2066). They
//! are no elements: a client reads the texts in them in their place, in
//! reading order.

use nsh_core::{element::Root, prelude::*};
use nsh_platform_macos::{
    AppOptions, AppView,
    objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained, runtime::AnyObject},
    objc2_app_kit::{NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask},
    objc2_foundation::{NSArray, NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};

fn row() -> View {
    view()
        .flex_row()
        .w(px(180.))
        .h(px(30.))
        .border_b_1()
        .border_color(rgba(0x22c55eff))
}

/// Nothing here has a role, a label or a listener: any of those makes its
/// row a view, which AppKit reads through by itself.
#[component]
fn Rows() -> impl IntoElement {
    view()
        .child(
            view()
                .child(row().child(text("Name")).child(text("Value")))
                .child(row())
                .child(row().child(row().child(text("Nested")))),
        )
        .child(view().child(row().child(text("Last"))))
}

/// Rows whose order in the tree is not theirs on screen, as in a list that
/// recycles its cells.
#[component]
fn Scrolled() -> impl IntoElement {
    let at = |top: f32, name: &'static str| row().absolute().top(px(top)).child(text(name));
    scroll()
        .w(px(200.))
        .h(px(200.))
        .child(at(60., "Third"))
        .child(at(0., "First"))
        .child(at(30., "Second"))
}

pub(super) fn run() {
    check(
        Root::of::<Rows>(),
        &["Name", "Value", "Nested", "Last"].map(|t| ("AXStaticText", t)),
    );
    check(
        Root::of::<Scrolled>(),
        &["First", "Second", "Third"].map(|t| ("AXStaticText", t)),
    );
    println!("accessibility ruled rows: ok");
}

/// Mounts `root` and compares every element below it, in order.
fn check(root: Root, expected: &[(&str, &str)]) {
    let mtm = MainThreadMarker::new().unwrap();
    let _application = NSApplication::sharedApplication(mtm);
    // SAFETY: ordinary AppKit window, kept alive until the app stops.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(40., 30.), NSSize::new(200., 200.)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let app = AppView::new(
        mtm,
        AppOptions {
            size: (200, 200),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    crate::test_window::show_background(&window);
    app.load(root.into());
    let texts = expected.iter().filter(|(_, text)| !text.is_empty()).count();
    let mut read = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while read
        .iter()
        .filter(|(_, t): &&(String, String)| !t.is_empty())
        .count()
        < texts
    {
        assert!(std::time::Instant::now() < deadline, "timed out: {read:?}");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.02));
        read.clear();
        let root: Retained<NSView> = app.view();
        gather(&root, &mut read);
    }
    let read: Vec<(&str, &str)> = read.iter().map(|(r, t)| (&**r, &**t)).collect();
    assert_eq!(read, expected);
    app.stop();
    window.close();
}

/// The role and the text of each element below `element`, but for scroll
/// bars.
fn gather(element: &AnyObject, out: &mut Vec<(String, String)>) {
    // SAFETY: an accessibility child implements NSAccessibility.
    let children: Option<Retained<NSArray>> = unsafe { msg_send![element, accessibilityChildren] };
    for child in children.iter().flat_map(|c| c.iter()) {
        // SAFETY: as above.
        let role: Option<Retained<NSString>> = unsafe { msg_send![&*child, accessibilityRole] };
        let role = role.map_or_else(String::new, |r| r.to_string());
        if role == "AXScrollBar" {
            continue;
        }
        // SAFETY: as above.
        let value: Option<Retained<AnyObject>> = unsafe { msg_send![&*child, accessibilityValue] };
        let value = value.and_then(|v| v.downcast::<NSString>().ok());
        out.push((role, value.map_or_else(String::new, |v| v.to_string())));
        gather(&child, out);
    }
}
