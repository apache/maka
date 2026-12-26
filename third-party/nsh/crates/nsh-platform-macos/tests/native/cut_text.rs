//! The hint a text cut by its line limit shows all of itself in, in a real
//! window: it comes once the pointer rests on the text, a text that fits
//! shows none, the app's own tooltip goes first, a press hides it, and the
//! next row shows its own. Until a hint is made for them, the texts stay
//! leaves (#2066): layers in their row, with no `NSView` in the hierarchy.

use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_base::tooltip;
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained, runtime::AnyObject},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags,
        NSEventType, NSTrackingAreaOptions, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSSize},
};

const ROWS: [(&str, &str); 6] = [
    (
        "first",
        "First: a label that is longer than its row is wide",
    ),
    ("fits", "Fits"),
    (
        "second",
        "Second: another label that is longer than its row",
    ),
    ("cell", "Cell: a label that is longer than its row is wide"),
    ("own", "Own: a label that is longer than its row is wide"),
    (
        "press",
        "Press: a label that is longer than its row is wide",
    ),
];
const OWN: &str = "The app's tooltip";

static PRESSES: AtomicUsize = AtomicUsize::new(0);

#[component]
fn Scene() -> impl IntoElement {
    view()
        .size_full()
        .p(px(24.0))
        .children(ROWS.into_iter().map(|(id, label)| {
            let row = view().test_id(id).w(px(160.0)).h(px(28.0));
            let label = text(label).truncate();
            let row = match id {
                "cell" => row.child(view().role(AccessibilityRole::Cell).child(label)),
                _ => row.child(label),
            };
            match id {
                "own" => row.tooltip(tooltip().child(text(OWN))).into_element(),
                "press" => row
                    .on_press(|| {
                        PRESSES.fetch_add(1, Ordering::SeqCst);
                    })
                    .into_element(),
                _ => row.into_element(),
            }
        }))
}

fn pump(ms: u64) {
    NSRunLoop::currentRunLoop()
        .runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(ms as f64 / 1000.0));
}

fn until(what: &str, mut done: impl FnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "cut_text: {what} never happened"
        );
        pump(5);
    }
    start.elapsed()
}

fn find(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|ident| ident.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|child| find(&child, id))
}

/// What the hint panels of `owner` say.
fn hints(owner: &NSWindow) -> Vec<String> {
    fn read(at: &AnyObject, out: &mut Vec<String>) {
        let Some(view) = at.downcast_ref::<NSView>() else {
            return;
        };
        for said in [
            view.accessibilityLabel(),
            view.accessibilityValue()
                .and_then(|v| v.downcast::<platform::objc2_foundation::NSString>().ok()),
        ]
        .into_iter()
        .flatten()
        {
            out.push(said.to_string());
        }
        if let Some(children) = view.accessibilityChildren() {
            for child in children.iter() {
                read(&child, out);
            }
        }
    }
    let mtm = MainThreadMarker::from(owner);
    let mut out = Vec::new();
    for panel in NSApplication::sharedApplication(mtm).windows().iter() {
        if panel.isVisible()
            && panel.parentWindow().as_deref() == Some(owner)
            && let Some(content) = panel.contentView()
        {
            read(&content, &mut out);
        }
    }
    out.retain(|said| !said.is_empty());
    out.dedup();
    out
}

fn send(window: &NSWindow, root: &NSView, kind: NSEventType, at: NSPoint) {
    let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        at,
        NSEventModifierFlags::empty(),
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        0,
        1,
        0.0,
    )
    .expect("a mouse event");
    match kind {
        NSEventType::MouseMoved => root.mouseMoved(&event),
        _ => window.sendEvent(&event),
    }
}

pub(super) fn run() {
    PRESSES.store(0, Ordering::SeqCst);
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
    // SAFETY: the retained window lives until closed below.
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
    crate::test_window::show_background_interactive(&window);
    until("the rows", || find(&container, "press").is_some());
    pump(100);

    let row = |id: &str| find(&container, id).expect("a row");
    let at = |id: &str| {
        let row = row(id);
        let mut middle = row.bounds().mid();
        middle.x = 40.0;
        row.convertPoint_toView(middle, None)
    };
    let mut root = row("first");
    while !root.trackingAreas().iter().any(|area| {
        area.options()
            .contains(NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::MouseMoved)
    }) {
        // SAFETY: a mounted view's superview is alive on the main thread.
        root = unsafe { root.superview() }.expect("the root view, with a tracking area");
    }
    let hover = |id: &str| send(&window, &root, NSEventType::MouseMoved, at(id));
    let says = |full: &str| hints(&window).iter().any(|said| said == full);
    let full = |id: &str| ROWS.iter().find(|row| row.0 == id).expect("a row").1;

    for id in ["first", "fits", "second", "cell"] {
        assert!(
            row(id).subviews().is_empty(),
            "{id}: the text is a leaf, with no view in the hierarchy"
        );
    }

    // Not at once, and all of the text once it comes.
    hover("first");
    pump(250);
    assert_eq!(hints(&window), [""; 0], "no hint before the delay");
    let shown = until("the first hint", || says(full("first"))) + Duration::from_millis(250);
    // The next row's in its place.
    hover("second");
    until("the second hint", || {
        says(full("second")) && !says(full("first"))
    });
    // In a table cell too.
    hover("cell");
    until("the hint in a cell", || says(full("cell")));
    // One that fits has none.
    hover("fits");
    until("the hint going", || hints(&window).is_empty());
    pump(900);
    assert_eq!(hints(&window), [""; 0], "a text that fits shows no hint");
    // The app's tooltip alone.
    hover("own");
    until("the app's tooltip", || says(OWN));
    pump(700);
    assert!(
        says(OWN) && !says(full("own")),
        "the app's tooltip goes first"
    );
    // A press hides it, and it stays away while the pointer rests there.
    hover("press");
    until("the hint of a pressable", || says(full("press")));
    send(&window, &root, NSEventType::LeftMouseDown, at("press"));
    send(&window, &root, NSEventType::LeftMouseUp, at("press"));
    until("the press", || PRESSES.load(Ordering::SeqCst) == 1);
    until("the press hiding the hint", || hints(&window).is_empty());
    pump(900);
    assert_eq!(hints(&window), [""; 0], "no hint after a press");
    // Without a hint, the pointer coming and going leaves it one.
    assert!(row("fits").subviews().is_empty(), "fits: still a leaf");
    println!("cut text: ok (hint after {} ms)", shown.as_millis());

    app.stop();
    window.close();
}
