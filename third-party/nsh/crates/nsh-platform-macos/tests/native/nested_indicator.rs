//! A horizontal scroll view taller than the vertical one it sits in (an
//! `Editor`'s lines) keeps its indicator on the visible part's bottom, not
//! at the bottom of its own frame. The outer view is scrolled, the inner
//! one is wheeled sideways so its indicator shows, and the indicator's
//! place in the inner view is read from its overlay.

use std::time::{Duration, Instant};

use nsh_core::prelude::*;
use nsh_platform_macos as platform;
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{CGEvent, CGScrollEventUnit};
use objc2_quartz_core::CALayer;
use platform::{
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSScreen, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{
        NSArgumentDomain, NSDate, NSDictionary, NSPoint, NSRect, NSRunLoop, NSSize, NSString,
        NSUserDefaults,
    },
};

const SIZE: (f64, f64) = (320.0, 240.0);
const OUTER: f32 = 200.0;
const INNER: f32 = 1000.0;
/// The indicator's gap to the view's edge (`scroll.rs`'s `EDGE`).
const EDGE: f64 = 2.0;
const THICK: f64 = 6.0;

#[component]
fn Scene() -> impl IntoElement {
    scroll().test_id("outer").h(px(OUTER)).w(px(280.0)).child(
        scroll()
            .horizontal()
            .test_id("inner")
            .h(px(INNER))
            .w(px(280.0))
            .child(view().h(px(INNER)).w(px(800.0)).bg(rgb(0xffffff))),
    )
}

/// The gallery's `Editor`: a vertical scroll of many long lines, with the
/// text in a horizontal scroll as tall as the file.
#[component]
fn EditorScene() -> impl IntoElement {
    let text = (1..=80)
        .map(|i| format!("{i} {}", "abcdefghij".repeat(20)))
        .collect::<Vec<_>>()
        .join("\n");
    nsh_base::editor()
        .test_id("editor")
        .default_value(text)
        .soft_wrap(false)
        .w(px(280.0))
        .h(px(OUTER))
}

/// The gallery's `Editor` in a `DockArea`, whose tab panel clips.
#[component]
fn DockScene() -> impl IntoElement {
    let text = (1..=80)
        .map(|i| format!("{i} {}", "abcdefghij".repeat(20)))
        .collect::<Vec<_>>()
        .join("\n");
    nsh_base::dock_area()
        .compact(false)
        .w(px(280.0))
        .h(px(OUTER))
        .default_layout({
            let mut layout = nsh_base::dock::DockAreaLayout::default();
            layout.center = nsh_base::dock::DockNode::Tabs {
                id: None,
                panels: vec!["editor".into()],
                active_index: 0,
            };
            let mut bottom = nsh_base::dock::DockRegion::new(nsh_base::dock::DockNode::Tabs {
                id: None,
                panels: vec!["problems".into()],
                active_index: 0,
            });
            bottom.size = Some(px(80.0));
            layout.bottom = Some(bottom);
            layout
        })
        .panels(vec![
            nsh_base::dock::DockPanelOptions::new("editor"),
            nsh_base::dock::DockPanelOptions::new("problems"),
        ])
        .render_panel(move |panel: &nsh_base::dock::DockPanel| {
            if panel.id.as_str() == "editor" {
                nsh_base::editor()
                    .test_id("editor")
                    .default_value(text.clone())
                    .soft_wrap(false)
                    .size_full()
                    .into_element()
            } else {
                view().size_full().into_element()
            }
        })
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

fn overlay(view: &NSView) -> Option<Retained<NSView>> {
    view.subviews()
        .iter()
        .find(|v| v.class().name().to_str() == Ok("NshScrollOverlay"))
}

fn horizontal_scroll(view: &NSView) -> Option<Retained<NSView>> {
    if overlay(view).is_some()
        && view.frame().size.width > 0.0
        && let Some(layer) = indicator(view)
    {
        let size = layer.bounds().size;
        if size.width > size.height {
            return Some(view.retain());
        }
    }
    view.subviews().iter().find_map(|v| horizontal_scroll(&v))
}

fn indicator(view: &NSView) -> Option<Retained<CALayer>> {
    let layer = overlay(view)?.layer()?;
    // SAFETY: reading the sublayers on the main thread.
    let sublayers = unsafe { layer.sublayers() }?;
    sublayers.firstObject()
}

fn pump(seconds: f64) {
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds));
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "{what} never happened");
        pump(0.005);
    }
}

fn wheel(root: &NSView, window: &NSWindow, at: (f64, f64), dx: i32, dy: i32) {
    let point = root.convertPoint_toView(NSPoint::new(at.0, at.1), None);
    let height = NSScreen::screens(MainThreadMarker::from(window))
        .firstObject()
        .expect("the primary screen")
        .frame()
        .size
        .height;
    let event = CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, dy, dx, 0)
        .expect("a wheel event");
    CGEvent::set_location(Some(&event), CGPoint::new(point.x, height - point.y));
    root.scrollWheel(&NSEvent::eventWithCGEvent(&event).expect("an AppKit wheel event"));
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    let defaults = NSUserDefaults::standardUserDefaults();
    let shows = NSDictionary::from_slices(
        &[&*NSString::from_str("AppleShowScrollBars")],
        &[&*Retained::into_super(Retained::into_super(
            NSString::from_str("Always"),
        ))],
    );
    // SAFETY: a dictionary of strings for the argument domain.
    unsafe { defaults.setVolatileDomain_forName(&shows, NSArgumentDomain) };

    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(160.0, 200.0), NSSize::new(SIZE.0, SIZE.1)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH nested indicator"));
    window.setAlphaValue(0.0);
    window.setIgnoresMouseEvents(true);
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (SIZE.0 as i32, SIZE.1 as i32),
            ..Default::default()
        },
    );
    let container = surface.view();
    window.setContentView(Some(&container));
    surface.load(platform::App::Rust(platform::Root::of::<Scene>()));
    crate::test_window::show_invisible(&window);

    until("the inner scroll view mounting", || {
        find(&container, "inner").is_some_and(|v| v.frame().size.height > 0.0)
    });
    let inner = find(&container, "inner").expect("the inner scroll view");
    let root = container
        .subviews()
        .firstObject()
        .expect("the surface's root");
    pump(0.3);

    // Sideways, so the inner indicator shows, while the outer view is
    // still at its start: the bar belongs on the visible part's bottom.
    wheel(&root, &window, (80.0, 40.0), -40, 0);
    until("the inner indicator showing", || {
        indicator(&inner).is_some_and(|l| !l.isHidden() && l.opacity() > 0.0)
    });
    let y = indicator(&inner).expect("the indicator").position().y;
    let visible_bottom = OUTER as f64 - THICK - EDGE;
    assert!(
        (y - visible_bottom).abs() < 2.0,
        "at the start the bar sits on the visible bottom ({visible_bottom}), not {y}"
    );
    assert!(
        y < INNER as f64 - 20.0,
        "the bar is not at the inner view's own bottom: {y}"
    );

    // The outer view scrolled: the visible part moved, and so does the bar.
    for _ in 0..8 {
        wheel(&root, &window, (80.0, 40.0), 0, -40);
        pump(0.02);
    }
    pump(0.2);
    wheel(&root, &window, (80.0, 40.0), -20, 0);
    until("the inner indicator after the outer scroll", || {
        indicator(&inner).is_some_and(|l| !l.isHidden() && l.opacity() > 0.0)
    });
    let y = indicator(&inner).expect("the indicator").position().y;
    assert!(
        y > visible_bottom + 20.0,
        "after the outer view scrolled the bar follows the visible bottom, not {y}"
    );
    assert!(
        y < INNER as f64 - 20.0,
        "after the outer scroll the bar is still not at the inner view's own bottom: {y}"
    );

    surface.stop();
    window.close();

    // The same check on a real `Editor`, whose horizontal view sits in a
    // row inside the vertical one, as the gallery's does.
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (SIZE.0 as i32, SIZE.1 as i32),
            ..Default::default()
        },
    );
    let container = surface.view();
    window.setContentView(Some(&container));
    surface.load(platform::App::Rust(platform::Root::of::<EditorScene>()));
    crate::test_window::show_invisible(&window);
    until("the editor mounting", || {
        find(&container, "editor").is_some_and(|v| v.frame().size.height > 0.0)
    });
    pump(0.3);
    let root = container
        .subviews()
        .firstObject()
        .expect("the surface's root");
    wheel(&root, &window, (80.0, 40.0), -40, 0);
    until("the editor's horizontal indicator showing", || {
        horizontal_scroll(&container)
            .is_some_and(|v| indicator(&v).is_some_and(|l| !l.isHidden() && l.opacity() > 0.0))
    });
    let inner = horizontal_scroll(&container).expect("the editor's horizontal scroll");
    let inner_h = inner.frame().size.height;
    let y = indicator(&inner).expect("the indicator").position().y;
    assert!(
        inner_h > OUTER as f64 + 20.0,
        "the editor's horizontal view is as tall as the file: {inner_h}"
    );
    assert!(
        y < OUTER as f64,
        "at the start the editor's bar sits in the viewport, not {y} (view height {inner_h})"
    );
    assert!(
        y < inner_h - 20.0,
        "the editor's bar is not at the horizontal view's own bottom: {y}"
    );

    for _ in 0..8 {
        wheel(&root, &window, (80.0, 40.0), 0, -20);
    }
    pump(0.05);
    let y = indicator(&inner).expect("the indicator").position().y;
    assert!(
        y > OUTER as f64,
        "after a short vertical scroll the editor's bar follows the viewport, not {y}"
    );
    assert!(
        y < inner_h - 20.0,
        "after a short vertical scroll the editor's bar is not at the file bottom: {y}"
    );

    surface.stop();
    window.close();

    // Gallery's dock clips the editor: the same bar, in that tree.
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (SIZE.0 as i32, SIZE.1 as i32),
            ..Default::default()
        },
    );
    let container = surface.view();
    window.setContentView(Some(&container));
    surface.load(platform::App::Rust(platform::Root::of::<DockScene>()));
    crate::test_window::show_invisible(&window);
    until("the dock editor mounting", || {
        find(&container, "editor").is_some_and(|v| v.frame().size.height > 0.0)
    });
    pump(0.3);
    let root = container
        .subviews()
        .firstObject()
        .expect("the surface's root");
    wheel(&root, &window, (80.0, 80.0), -40, 0);
    until("the dock editor's horizontal indicator showing", || {
        horizontal_scroll(&container)
            .is_some_and(|v| indicator(&v).is_some_and(|l| !l.isHidden() && l.opacity() > 0.0))
    });
    let inner = horizontal_scroll(&container).expect("the dock editor's horizontal scroll");
    let inner_h = inner.frame().size.height;
    let y = indicator(&inner).expect("the indicator").position().y;
    let editor_h = find(&container, "editor")
        .expect("the editor")
        .frame()
        .size
        .height;
    assert!(
        inner_h > editor_h + 20.0,
        "the dock editor's horizontal view is as tall as the file: {inner_h} vs {editor_h}"
    );
    assert!(
        y < editor_h,
        "at the start the dock editor's bar sits in the viewport, not {y} (editor {editor_h}, view {inner_h})"
    );
    assert!(
        y < inner_h - 20.0,
        "the dock editor's bar is not at the horizontal view's own bottom: {y}"
    );

    surface.stop();
    window.close();
    println!("nested indicator: ok");
}
