//! A hidden title bar of the app's height: no toolbar on the window, the
//! traffic lights centered in the bar after the window resizes, and given
//! back to AppKit with the system's title bar. Wherever NSH puts them,
//! AppKit's title bar view tracks the pointer over them there (their hover
//! marks). A host toolbar attached to the window afterwards keeps the
//! title bar's container as tall as its items, so clicks at their lower
//! part reach them.

use std::{
    sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_base::input;
use nsh_core::{
    desktop::{
        ControlsOffset, TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes,
        WindowKind,
    },
    element::desktop,
    prelude::*,
};
use nsh_platform_macos as platform;
use platform::{
    objc2::{
        MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
        rc::{Allocated, Retained},
        runtime::AnyObject,
        sel,
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventMask,
        NSEventModifierFlags, NSEventType, NSScreen, NSToolbar, NSView, NSWindow, NSWindowButton,
        NSWindowStyleMask,
    },
    objc2_foundation::{
        NSArray, NSDate, NSDefaultRunLoopMode, NSObject, NSPoint, NSProcessInfo, NSRect, NSSize,
        NSString,
    },
};

const TITLE: &str = "NSH title bar";
/// The host toolbar's one item.
const ITEM: &str = "nsh.test.item";

define_class!(
    /// A host's toolbar delegate: one bordered item.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshTestTitleBarToolbarDelegate"]
    struct ToolbarDelegate;

    impl ToolbarDelegate {
        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn item(
            &self,
            _toolbar: &NSToolbar,
            identifier: &NSString,
            _inserted: bool,
        ) -> Option<Retained<AnyObject>> {
            toolbar_item(identifier)
        }

        #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
        fn default_items(&self, _toolbar: &NSToolbar) -> Retained<NSArray<NSString>> {
            NSArray::from_retained_slice(&[NSString::from_str(ITEM)])
        }

        #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
        fn allowed_items(&self, _toolbar: &NSToolbar) -> Retained<NSArray<NSString>> {
            NSArray::from_retained_slice(&[NSString::from_str(ITEM)])
        }
    }
);

/// The bar the app asks for: 0 the system's, else its height.
static WANT: AtomicU32 = AtomicU32::new(0);
/// The environment's `title_bar().top`, as the app reads it.
static TOP: AtomicU32 = AtomicU32::new(u32::MAX);
/// The environment's `title_bar().left`, as the app reads it.
static LEFT: AtomicU32 = AtomicU32::new(u32::MAX);
/// The bar whose window buttons the app draws (`controls: "app"`).
const APP_CONTROLS: u32 = 44;
/// A hidden bar with neither a height nor a controls offset: the window
/// buttons where AppKit lays them out.
const PLAIN: u32 = 1;

#[component]
fn Bar() -> impl IntoElement {
    let window = desktop::current_window();
    let for_interval = window.clone();
    let applied = signal(0u32);
    set_interval(Duration::from_millis(10), move || {
        let want = WANT.load(Ordering::SeqCst);
        if want != applied.get_untracked() {
            applied.set(want);
            let mut bar = TitleBarOptions::default();
            if want != 0 {
                bar.style = TitleBarStyle::Hidden;
                if want == 48 {
                    bar.controls_offset = Some(ControlsOffset {
                        x: px(20.0),
                        y: None,
                    });
                } else if want == 52 || want == 53 {
                    bar.controls_offset = Some(ControlsOffset {
                        x: px(18.0),
                        y: Some(px(19.0)),
                    });
                }
                if want == APP_CONTROLS {
                    bar.controls = TitleBarControls::App;
                }
                if want != 53 && want != PLAIN {
                    bar.height = Some(Points(want as f32));
                }
            }
            let mut attributes = WindowAttributes::default();
            attributes.title_bar = Some(bar);
            for_interval.set(attributes);
        }
    });
    effect(move || {
        let area = window.title_bar();
        LEFT.store(area.left.0 as u32, Ordering::SeqCst);
        TOP.store(area.top.0 as u32, Ordering::SeqCst);
    });
    view().flex_1().bg(rgb(0xe0e5ed))
}

/// The app root: the host, with the one window the test reads.
#[component]
fn App() -> impl IntoElement {
    desktop::window()
        .id("main")
        .title(TITLE)
        .default_size(size(px(480.0), px(300.0)))
        .content(bar)
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        platform::objc2_foundation::NSRunLoop::currentRunLoop()
            .runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

/// Each traffic light's left edge and its center's distance from the
/// window's top edge.
fn lights(window: &NSWindow) -> Vec<(f64, f64)> {
    let height = window.frame().size.height;
    [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ]
    .into_iter()
    .map(|kind| {
        let button = window.standardWindowButton(kind).expect("a traffic light");
        let rect = button.convertRect_toView(button.bounds(), None);
        (
            rect.origin.x,
            height - (rect.origin.y + rect.size.height / 2.0),
        )
    })
    .collect()
}

/// Asks for `bar` and waits until the app reads `top`.
fn set_bar(bar: u32, top: u32) {
    WANT.store(bar, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(5);
    while TOP.load(Ordering::SeqCst) != top {
        assert!(
            Instant::now() < deadline,
            "title_bar().top must become {top} for bar {bar}, is {}",
            TOP.load(Ordering::SeqCst)
        );
        pump(10);
    }
    pump(100);
}

/// Whether a click at the middle of each traffic light reaches it: a
/// button moved outside its superview's bounds still draws, but AppKit's
/// hit-testing never finds it.
fn assert_clickable(window: &NSWindow, when: &str) {
    let frame_view = window
        .contentView()
        // SAFETY: read on the main thread; the content view is in the
        // window, so its superview is the window's live theme frame.
        .and_then(|content| unsafe { content.superview() })
        .expect("the window's theme frame");
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        let button = window.standardWindowButton(kind).expect("a traffic light");
        let rect = button.convertRect_toView(button.bounds(), None);
        let middle = NSPoint::new(
            rect.origin.x + rect.size.width / 2.0,
            rect.origin.y + rect.size.height / 2.0,
        );
        let hit = frame_view.hitTest(middle);
        assert!(
            hit.is_some_and(|view| view.isDescendantOf(&button)),
            "{when}: a click at a traffic light's middle reaches it"
        );
    }
}

/// Whether AppKit's title bar view tracks the pointer over the traffic
/// lights where they are: one of its tracking areas is the three buttons'
/// frames. The view shows their hover marks while the pointer is in that
/// area, which it computes again only when its own geometry changes, so
/// buttons moved alone left it at AppKit's place: no marks over them until
/// the window resized.
fn assert_hover_tracked(window: &NSWindow, when: &str) {
    let frames = [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ]
    .map(|kind| {
        window
            .standardWindowButton(kind)
            .expect("a traffic light")
            .frame()
    });
    let left = frames.iter().map(|f| f.origin.x).fold(f64::MAX, f64::min);
    let bottom = frames.iter().map(|f| f.origin.y).fold(f64::MAX, f64::min);
    let right = frames
        .iter()
        .map(|f| f.origin.x + f.size.width)
        .fold(f64::MIN, f64::max);
    let top = frames
        .iter()
        .map(|f| f.origin.y + f.size.height)
        .fold(f64::MIN, f64::max);
    let close = window
        .standardWindowButton(NSWindowButton::CloseButton)
        .expect("a traffic light");
    // SAFETY: read on the main thread; the button is in the live window.
    let bar = unsafe { close.superview() }.expect("the buttons' title bar view");
    let areas: Vec<NSRect> = bar.trackingAreas().iter().map(|area| area.rect()).collect();
    assert!(
        areas.iter().any(|area| {
            (area.origin.x - left).abs() <= 0.5
                && (area.origin.y - bottom).abs() <= 0.5
                && (area.origin.x + area.size.width - right).abs() <= 0.5
                && (area.origin.y + area.size.height - top).abs() <= 0.5
        }),
        "{when}: the title bar view tracks the pointer over the buttons at \
         ({left}, {bottom})-({right}, {top}), its tracking areas are {areas:?}"
    );
}

fn assert_centered(window: &NSWindow, system: &[(f64, f64)], bar: f64, when: &str) {
    assert!(window.toolbar().is_none(), "{when}: no toolbar");
    assert_clickable(window, when);
    assert_hover_tracked(window, when);
    for (light, (x, _)) in lights(window).into_iter().zip(system) {
        assert_eq!(light.0, *x, "{when}: the traffic lights keep AppKit's x");
        assert!(
            (light.1 - bar / 2.0).abs() <= 0.5,
            "{when}: a traffic light's center is {} from the top, not {}",
            light.1,
            bar / 2.0
        );
    }
}

/// Runs after `window_press::run`, which launched the application.
// `AppOptions` is non-exhaustive: its fields are set after `default()`.
#[allow(clippy::field_reassign_with_default)]
pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    assert!(
        NSScreen::screens(mtm).count() > 0,
        "native title bar checks need a display"
    );
    // The hidden host window; `App` opens the titled window under test.
    // SAFETY: The window is created on the process main thread.
    let host = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(700.0, 300.0), NSSize::new(480.0, 300.0)),
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        host.setReleasedWhenClosed(false);
    }
    host.setTitle(&NSString::from_str("NSH title bar host"));
    let mut options = platform::AppOptions::default();
    options.size = (480, 300);
    let surface = platform::AppView::new(mtm, options);
    host.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<App>()));
    let deadline = Instant::now() + Duration::from_secs(5);
    let window: Retained<NSWindow> = loop {
        if let Some(found) = app
            .windows()
            .iter()
            .find(|w| w.title().to_string() == TITLE && w.isVisible())
        {
            break found;
        }
        assert!(Instant::now() < deadline, "app window never appeared");
        pump(10);
    };
    set_bar(0, 0);
    let system = lights(&window);

    // A bar lower than the title bar's container (the system bar's height,
    // 32 points on macOS 26.6) leaves the container as it is: centering
    // moves the buttons alone.
    set_bar(28, 28);
    assert_centered(&window, &system, 28.0, "28-point bar");
    window.setTitle(&NSString::from_str("NSH title bar renamed"));
    pump(50);
    assert_centered(&window, &system, 28.0, "28-point bar after setTitle");
    window.setTitle(&NSString::from_str(TITLE));
    pump(50);

    set_bar(36, 36);
    assert_centered(&window, &system, 36.0, "36-point bar");

    set_bar(46, 46);
    assert_centered(&window, &system, 46.0, "46-point bar");

    // Live-resize frames arrive faster than the window-state settle timer:
    // every frame must place all three buttons before display, including
    // ZoomButton (the last button AppKit updates in `_updateButtonPositions`).
    // SAFETY: optional AppKit live-resize bracket on the main thread.
    let live_bracket: bool =
        unsafe { msg_send![&*window, respondsToSelector: sel!(_startLiveResize)] };
    if live_bracket {
        // SAFETY: checked with `respondsToSelector:` on the main thread.
        unsafe {
            let _: () = msg_send![&*window, _startLiveResize];
        }
    }
    for step in 0..6 {
        let mut frame = window.frame();
        frame.size.width += if step % 2 == 0 { 24.0 } else { -12.0 };
        frame.size.height += if step % 2 == 0 { 18.0 } else { -8.0 };
        window.setFrame_display(frame, true);
        window.displayIfNeeded();
        assert_centered(
            &window,
            &system,
            46.0,
            &format!("46-point bar during live resize frame {step}"),
        );
        pump(16);
        assert_centered(
            &window,
            &system,
            46.0,
            &format!("46-point bar after live resize pump {step}"),
        );
    }
    if live_bracket {
        // SAFETY: matches `_startLiveResize` above.
        unsafe {
            let _: () = msg_send![&*window, _endLiveResize];
        }
    }
    pump(200);
    assert_centered(&window, &system, 46.0, "46-point bar after live resize");

    // `setTitle:` triggers AppKit's titlebar relayout without a window resize.
    window.setTitle(&NSString::from_str("NSH title bar renamed"));
    pump(50);
    assert_centered(&window, &system, 46.0, "46-point bar after setTitle");
    window.setTitle(&NSString::from_str(TITLE));
    pump(50);

    // A partial AppKit layout moving only ZoomButton must still re-center it.
    let zoom = window
        .standardWindowButton(NSWindowButton::ZoomButton)
        .unwrap();
    let mut origin = zoom.frame().origin;
    origin.y += 7.0;
    zoom.setFrameOrigin(origin);
    pump(50);
    assert_centered(&window, &system, 46.0, "46-point bar after ZoomButton move");

    set_bar(60, 60);
    assert_centered(&window, &system, 60.0, "60-point bar");

    set_bar(0, 0);
    assert!(window.toolbar().is_none(), "system title bar: no toolbar");
    for (light, before) in lights(&window).into_iter().zip(&system) {
        assert!(
            (light.0 - before.0).abs() <= 0.5 && (light.1 - before.1).abs() <= 0.5,
            "the system's title bar gets its traffic lights back: {light:?}, was {before:?}"
        );
    }
    set_bar(48, 48);
    assert_clickable(&window, "x-only offset with 48-point bar");
    {
        let actual = lights(&window);
        assert!(
            (actual[0].0 - 20.0).abs() <= 0.5,
            "x-only offset close x: {actual:?}"
        );
        for (light, original) in actual.iter().zip(&system) {
            assert!(
                (light.0 - actual[0].0 - (original.0 - system[0].0)).abs() <= 0.5,
                "x-only offset spacing must match AppKit: {actual:?}, default {system:?}"
            );
            assert!(
                (light.1 - 24.0).abs() <= 0.5,
                "x-only offset stays vertically centered in 48pt bar: {light:?}"
            );
        }
    }
    set_bar(0, 0);

    for bar in [52, 53] {
        window.orderOut(None);
        WANT.store(bar, Ordering::SeqCst);
        pump(500);
        assert_offset(&window, &system, "offset before show");
        window.makeKeyAndOrderFront(None);
        pump(100);
        assert_offset(&window, &system, "offset after show");
        for step in 0..3 {
            let mut frame = window.frame();
            frame.size.width += 30.0;
            frame.size.height += 20.0;
            window.setFrame_display(frame, true);
            window.displayIfNeeded();
            assert_offset(
                &window,
                &system,
                &format!("offset immediately after resize {step}"),
            );
            pump(100);
            assert_offset(&window, &system, "offset after resize");
            window.resignKeyWindow();
            window.makeKeyWindow();
            pump(100);
            assert_offset(&window, &system, "offset after becoming key");
        }
        window.setTitle(&NSString::from_str("NSH title bar offset renamed"));
        pump(50);
        assert_offset(&window, &system, "offset after setTitle");
        window.setTitle(&NSString::from_str(TITLE));
        pump(50);
        if bar == 52 {
            // A layout notification can arrive after AppKit reset only
            // close, while the other two still have the custom offset.
            let close = window
                .standardWindowButton(NSWindowButton::CloseButton)
                .unwrap();
            let mut origin = close.frame().origin;
            origin.x = system[0].0;
            close.setFrameOrigin(origin);
            pump(100);
            assert_offset(&window, &system, "after a partial AppKit layout");
            assert_clickable(&window, "offset with bar height");
        }
        // Removing the offset from the same hidden bar resizes nothing
        // (with only an offset the container keeps the system's height):
        // the buttons go back to AppKit's places, and the area with them.
        WANT.store(PLAIN, Ordering::SeqCst);
        pump(300);
        for (light, original) in lights(&window).iter().zip(&system) {
            assert!(
                (light.0 - original.0).abs() <= 0.5,
                "removing offset in a hidden bar restores AppKit x: {light:?}, {original:?}"
            );
        }
        assert_hover_tracked(&window, "offset removed in a hidden bar");
        set_bar(0, 0);
        for (light, original) in lights(&window).iter().zip(&system) {
            assert!(
                (light.0 - original.0).abs() <= 0.5,
                "removing offset restores AppKit x: {light:?}, {original:?}"
            );
        }
    }
    app_draws_the_buttons(&window);
    toolbar_keeps_its_height(mtm, &window);
    println!("title bar: centered and offset buttons survive resize and key changes");
    surface.stop();
    window.close();
    host.close();
    hidden_strip_blocks_appkit_drag(mtm);
}

/// Whether the traffic lights are hidden.
fn lights_hidden(window: &NSWindow) -> [bool; 3] {
    [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ]
    .map(|kind| {
        window
            .standardWindowButton(kind)
            .expect("a traffic light")
            .isHiddenOrHasHiddenAncestor()
    })
}

/// `controls: "app"`: the traffic lights hide, also through resizes, and
/// the bar reports its height without their width; the system's buttons
/// come back with `"system"` and with the system's title bar.
fn app_draws_the_buttons(window: &NSWindow) {
    set_bar(APP_CONTROLS, APP_CONTROLS);
    assert_eq!(lights_hidden(window), [true; 3], "app-drawn buttons");
    assert_eq!(LEFT.load(Ordering::SeqCst), 0, "no traffic lights' width");
    for step in 0..3 {
        let mut frame = window.frame();
        frame.size.width += 20.0;
        window.setFrame_display(frame, true);
        pump(50);
        assert_eq!(
            lights_hidden(window),
            [true; 3],
            "app-drawn buttons after resize {step}"
        );
    }
    window.setTitle(&NSString::from_str("NSH title bar app controls"));
    pump(50);
    assert_eq!(lights_hidden(window), [true; 3], "after setTitle");
    window.setTitle(&NSString::from_str(TITLE));

    set_bar(46, 46);
    assert_eq!(lights_hidden(window), [false; 3], "system buttons again");
    assert!(LEFT.load(Ordering::SeqCst) > 0, "the traffic lights' width");
    set_bar(APP_CONTROLS, APP_CONTROLS);
    assert_eq!(lights_hidden(window), [true; 3], "app-drawn buttons again");
    set_bar(0, 0);
    assert_eq!(
        lights_hidden(window),
        [false; 3],
        "the system's title bar keeps its buttons"
    );
}

fn assert_offset(window: &NSWindow, system: &[(f64, f64)], when: &str) {
    let actual = lights(window);
    println!(
        "{when}: scale={}, lights={actual:?}",
        window.backingScaleFactor()
    );
    for (light, original) in actual.iter().zip(system) {
        assert!(
            (light.0 - actual[0].0 - (original.0 - system[0].0)).abs() <= 0.5,
            "{when}: spacing must match AppKit: {actual:?}, default {system:?}"
        );
    }
    assert!(
        (actual[0].0 - 18.0).abs() <= 0.5,
        "{when}: close x: {actual:?}"
    );
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        let button = window.standardWindowButton(kind).unwrap();
        let rect = button.convertRect_toView(button.bounds(), None);
        let top = window.frame().size.height - rect.origin.y - rect.size.height;
        assert!((top - 19.0).abs() <= 0.5, "{when}: top={top}, expected 19");
    }
    assert_hover_tracked(window, when);
}

/// A bordered `NSToolbarItem` named `identifier`, as a host makes one.
fn toolbar_item(identifier: &NSString) -> Option<Retained<AnyObject>> {
    let class = objc2::runtime::AnyClass::get(c"NSToolbarItem")?;
    // SAFETY: `NSToolbarItem`'s designated initializer, on the main thread,
    // then its documented setters.
    unsafe {
        let item: Allocated<AnyObject> = msg_send![class, alloc];
        let item: Retained<AnyObject> = msg_send![item, initWithItemIdentifier: identifier];
        let label = NSString::from_str("Item");
        let _: () = msg_send![&*item, setLabel: &*label];
        let _: () = msg_send![&*item, setTitle: &*label];
        let _: () = msg_send![&*item, setBordered: true];
        Some(item)
    }
}

/// The first view in `view`'s tree whose AppKit class is `class` (or
/// AppKit's key-value observing subclass of it).
fn find_class(view: &NSView, class: &str) -> Option<Retained<NSView>> {
    view.subviews().iter().find_map(|child| {
        if child
            .class()
            .name()
            .to_str()
            .is_ok_and(|name| name.trim_start_matches("NSKVONotifying_") == class)
        {
            Some(child)
        } else {
            find_class(&child, class)
        }
    })
}

/// A host's toolbar attached after launch to a hidden title bar of the
/// app's height: the toolbar owns the container's height from then on, so
/// giving the traffic lights back to AppKit must not shrink the container
/// to the system's title bar under the toolbar's items (they still draw,
/// as the container does not clip, but clicks at their lower part fall
/// through to the content).
fn toolbar_keeps_its_height(mtm: MainThreadMarker, window: &NSWindow) {
    set_bar(50, 50);
    let close = window
        .standardWindowButton(NSWindowButton::CloseButton)
        .unwrap();
    // SAFETY: read on the main thread; the button is in the window, in
    // the title bar view, in its container, in the theme frame.
    let (container, frame_view) = unsafe {
        let container = close
            .superview()
            .and_then(|bar| bar.superview())
            .expect("the title bar's container");
        let frame_view = container.superview().expect("the window's theme frame");
        (container, frame_view)
    };
    let delegate: Retained<ToolbarDelegate> =
        // SAFETY: `NSObject`'s `init` on the main thread.
        unsafe { msg_send![ToolbarDelegate::alloc(mtm), init] };
    let toolbar =
        NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), &NSString::from_str("nsh.test"));
    // SAFETY: the delegate outlives the toolbar's use (removed below), and
    // `setToolbarStyle:` takes `NSWindowToolbarStyleUnified` (3).
    unsafe {
        let _: () = msg_send![&*toolbar, setDelegate: &*delegate];
        let _: () = msg_send![window, setToolbarStyle: 3isize];
    }
    window.setToolbar(Some(&toolbar));
    pump(300);
    let viewer = find_class(&frame_view, "NSToolbarItemViewer").expect("the toolbar item's view");
    let item = viewer.convertRect_toView(viewer.bounds(), None);
    let held = container.convertRect_toView(container.bounds(), None);
    let top = window.frame().size.height;
    println!(
        "toolbar: item {:.1}..{:.1} from the top, container {:.1} tall",
        top - item.origin.y - item.size.height,
        top - item.origin.y,
        held.size.height
    );
    assert!(
        held.origin.y <= item.origin.y + 0.5,
        "the title bar's container ({:.1} tall) holds the toolbar item down to its bottom ({:.1} from the top)",
        held.size.height,
        top - item.origin.y
    );
    // The lower part of the item, where the container cut it off.
    let low = NSPoint::new(
        item.origin.x + item.size.width / 2.0,
        item.origin.y + item.size.height * 0.15,
    );
    let hit = frame_view.hitTest(low);
    assert!(
        hit.as_ref()
            .is_some_and(|view| view.isDescendantOf(&viewer)),
        "a click at the toolbar item's lower part reaches it, not {:?}",
        hit.map(|view| view.class().name().to_string_lossy().into_owned())
    );
    window.setToolbar(None);
    // SAFETY: the toolbar is off the window; clear its unretained delegate.
    unsafe {
        let _: () = msg_send![&*toolbar, setDelegate: Option::<&AnyObject>::None];
    }
    set_bar(0, 0);
}

const STRIP_TITLE: &str = "NSH hidden strip drag";
const STRIP_MODAL_TITLE: &str = "NSH hidden strip modal";
static INACTIVE_PRESS_DOWNS: AtomicUsize = AtomicUsize::new(0);
static INACTIVE_PRESSES: AtomicUsize = AtomicUsize::new(0);
static FIELD_FOCUSES: AtomicUsize = AtomicUsize::new(0);
static FIELD_BLURS: AtomicUsize = AtomicUsize::new(0);
static FOCUS_FIELD: AtomicU32 = AtomicU32::new(0);
static STRIP_MODAL_OPEN: AtomicBool = AtomicBool::new(false);

#[component]
fn StripContent() -> impl IntoElement {
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(Points(48.0));
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(bar);
    desktop::current_window().set(attributes);
    let field = element_ref();
    let applied = signal(0u32);
    let modal_open = signal(false);
    set_interval(Duration::from_millis(5), move || {
        let want = FOCUS_FIELD.load(Ordering::SeqCst);
        if want != applied.get_untracked() {
            applied.set(want);
            field.focus();
        }
        let want_modal = STRIP_MODAL_OPEN.load(Ordering::SeqCst);
        if want_modal != modal_open.get_untracked() {
            modal_open.set(want_modal);
        }
    });
    view()
        .flex_1()
        .bg(rgb(0xf5f5f7))
        .child(
            view()
                .h(px(48.0))
                .flex_row()
                .items_center()
                .pl(px(96.0))
                .gap(px(12.0))
                .bg(rgb(0xd9d9de))
                .child(
                    view()
                        .test_id("active-tab")
                        .focusable(true)
                        .window_drag(false)
                        .w(px(120.0))
                        .h(px(34.0))
                        .bg(rgb(0x2563eb))
                        .child(text("Active")),
                )
                .child(
                    view()
                        .test_id("inactive-tab")
                        .focusable(false)
                        .window_drag(false)
                        .w(px(120.0))
                        .h(px(34.0))
                        .bg(rgb(0xea580c))
                        .on_press_down(|| {
                            INACTIVE_PRESS_DOWNS.fetch_add(1, Ordering::SeqCst);
                        })
                        .on_press(|| {
                            INACTIVE_PRESSES.fetch_add(1, Ordering::SeqCst);
                        })
                        .child(text("Inactive")),
                ),
        )
        .child(
            view().flex_1().p(px(24.0)).child(
                input()
                    .element_ref(&field)
                    .test_id("strip-field")
                    .w(px(200.0))
                    .h(px(32.0))
                    .on_focus(|| {
                        FIELD_FOCUSES.fetch_add(1, Ordering::SeqCst);
                    })
                    .on_blur(|| {
                        FIELD_BLURS.fetch_add(1, Ordering::SeqCst);
                    }),
            ),
        )
        .child(
            desktop::window()
                .id("strip-modal")
                .title(STRIP_MODAL_TITLE)
                .kind(WindowKind::Dialog)
                .parent("strip")
                .modal(true)
                .open(modal_open)
                .default_size(size(px(260.0), px(140.0)))
                .content(|| view().flex_1().child(text("Modal"))),
        )
}

#[component]
fn StripApp() -> impl IntoElement {
    desktop::window()
        .id("strip")
        .title(STRIP_TITLE)
        .default_size(size(px(480.0), px(300.0)))
        .content(strip_content)
}

fn strip_mouse(window: &NSWindow, kind: NSEventType, at: NSPoint) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        at,
        NSEventModifierFlags::empty(),
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        0,
        1,
        if kind == NSEventType::LeftMouseDown { 1.0 } else { 0.0 },
    )
    .expect("a mouse event")
}

/// Posts `event` through `NSApplication`'s queue so `currentEvent` matches a
/// real mouse press while AppKit dispatches it, then pumps for `ms`.
fn dispatch_mouse(app: &NSApplication, event: &NSEvent, ms: u64) {
    app.postEvent_atStart(event, false);
    let deadline = Instant::now() + Duration::from_millis(ms);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { NSDefaultRunLoopMode };
    while Instant::now() < deadline {
        if let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&NSDate::dateWithTimeIntervalSinceNow(0.005)),
            mode,
            true,
        ) {
            app.sendEvent(&e);
        }
    }
}

/// A `<Window>` with a hidden title bar: its root `NshView` must accept first
/// responder so AppKit's `_opaqueRectForWindowMoveWhenInTitlebar` consults
/// `mouseDownCanMoveWindow` (`false`) for the whole window rather than leaving
/// `focusable={false}` views in the top 28pt system strip exposed to
/// WindowServer dragging or delayed/dropped non-key clicks; meanwhile,
/// unclaimed empty space in the hidden title bar still takes NSH's own
/// `window_drag` press path.
fn find_test_id(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|v| v.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|child| find_test_id(&child, id))
}

#[allow(clippy::field_reassign_with_default)]
fn hidden_strip_blocks_appkit_drag(mtm: MainThreadMarker) {
    INACTIVE_PRESS_DOWNS.store(0, Ordering::SeqCst);
    INACTIVE_PRESSES.store(0, Ordering::SeqCst);
    FIELD_FOCUSES.store(0, Ordering::SeqCst);
    FIELD_BLURS.store(0, Ordering::SeqCst);
    FOCUS_FIELD.store(0, Ordering::SeqCst);
    STRIP_MODAL_OPEN.store(false, Ordering::SeqCst);

    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: created on the process main thread.
    let host = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(700.0, 300.0), NSSize::new(480.0, 300.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained until closed below.
    unsafe {
        host.setReleasedWhenClosed(false);
    }
    let mut options = platform::AppOptions::default();
    options.size = (480, 300);
    let surface = platform::AppView::new(mtm, options);
    host.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<StripApp>()));

    let deadline = Instant::now() + Duration::from_secs(5);
    let window: Retained<NSWindow> = loop {
        if let Some(found) = app
            .windows()
            .iter()
            .find(|w| w.title().to_string() == STRIP_TITLE && w.isVisible())
        {
            break found;
        }
        assert!(Instant::now() < deadline, "strip app window never appeared");
        pump(10);
    };
    // Wait for hidden title bar + layout + AppKit's `_resetDragMargins` display cycle.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !window
        .styleMask()
        .contains(NSWindowStyleMask::FullSizeContentView)
    {
        assert!(Instant::now() < deadline, "hidden title bar never applied");
        pump(10);
    }
    pump(150);

    let content = window.contentView().expect("window contentView");
    let root = content
        .subviews()
        .firstObject()
        .expect("window root NshView");
    assert!(
        root.acceptsFirstResponder(),
        "app <Window> root NshView must accept first responder"
    );

    // On AppKit versions that implement `_opaqueRectForWindowMoveWhenInTitlebar`,
    // the window root must block WindowServer titlebar dragging across its full
    // bounds instead of returning NSZeroRect and leaving non-key-stop subviews
    // exposed.
    // SAFETY: guarded by `respondsToSelector:` on the main thread.
    let has_opaque_titlebar_rect: bool = unsafe {
        msg_send![&*root, respondsToSelector: sel!(_opaqueRectForWindowMoveWhenInTitlebar)]
    };
    if has_opaque_titlebar_rect {
        // SAFETY: selector verified above; returns NSRect.
        let rect: NSRect = unsafe { msg_send![&*root, _opaqueRectForWindowMoveWhenInTitlebar] };
        let bounds = root.bounds();
        assert!(
            (rect.size.width - bounds.size.width).abs() <= 1.0
                && (rect.size.height - bounds.size.height).abs() <= 1.0,
            "window root must block AppKit titlebar drag over its full bounds {bounds:?}, got {rect:?}"
        );
    }

    let height = content.frame().size.height;
    // Inactive tab sits at x = 96 + 120 + 12 = 228..348, y = 7..41 (top-down).
    // Click at x = 288, y = 16pt from top (above AppKit's 28pt system strip edge).
    let inactive_upper = NSPoint::new(288.0, height - 16.0);
    dispatch_mouse(
        &app,
        &strip_mouse(&window, NSEventType::LeftMouseDown, inactive_upper),
        100,
    );
    assert_eq!(
        INACTIVE_PRESS_DOWNS.load(Ordering::SeqCst),
        1,
        "LeftMouseDown on focusable=false view in upper 28pt strip must arrive immediately (not delayed or swallowed by AppKit)"
    );
    dispatch_mouse(
        &app,
        &strip_mouse(&window, NSEventType::LeftMouseUp, inactive_upper),
        100,
    );
    assert_eq!(
        INACTIVE_PRESSES.load(Ordering::SeqCst),
        1,
        "LeftMouseUp on focusable=false view in upper 28pt strip must complete press"
    );

    // Focus the field to observe whether `LeftMouseDown` runs `down()`
    // immediately (blurring the field) or enters `window_press` (holding blur
    // until release without drag).
    let focus_field = |step: u32| {
        let before = FIELD_FOCUSES.load(Ordering::SeqCst);
        FOCUS_FIELD.store(step, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(3);
        while FIELD_FOCUSES.load(Ordering::SeqCst) == before {
            assert!(Instant::now() < deadline, "strip field never focused");
            pump(10);
        }
        pump(30);
    };

    // Unclaimed empty space in the 48pt hidden title bar (y = 36pt from top,
    // below AppKit's 28pt strip edge) is taken by NSH's `window_press`:
    // `LeftMouseDown` holds the press without blurring the editing field, and
    // `LeftMouseUp` without dragging delivers the click on release.
    focus_field(1);
    let blurs = FIELD_BLURS.load(Ordering::SeqCst);
    let empty_bar = NSPoint::new(420.0, height - 36.0);
    dispatch_mouse(
        &app,
        &strip_mouse(&window, NSEventType::LeftMouseDown, empty_bar),
        80,
    );
    assert_eq!(
        FIELD_BLURS.load(Ordering::SeqCst),
        blurs,
        "LeftMouseDown on empty unclaimed hidden title bar space must enter window_press"
    );
    dispatch_mouse(
        &app,
        &strip_mouse(&window, NSEventType::LeftMouseUp, empty_bar),
        80,
    );
    assert_eq!(
        FIELD_BLURS.load(Ordering::SeqCst),
        blurs + 1,
        "releasing empty hidden title bar press without dragging must deliver click"
    );

    // Below the 48pt hidden title bar (y = 160pt from top), a press is not a
    // drag region and blurs the field immediately on `LeftMouseDown`.
    focus_field(2);
    let blurs = FIELD_BLURS.load(Ordering::SeqCst);
    let below_bar = NSPoint::new(420.0, height - 160.0);
    dispatch_mouse(
        &app,
        &strip_mouse(&window, NSEventType::LeftMouseDown, below_bar),
        80,
    );
    assert_eq!(
        FIELD_BLURS.load(Ordering::SeqCst),
        blurs + 1,
        "LeftMouseDown below hidden title bar must not enter window_press"
    );
    dispatch_mouse(
        &app,
        &strip_mouse(&window, NSEventType::LeftMouseUp, below_bar),
        50,
    );

    // While a field is editing, clicking the `focusable={false}` tab in the
    // upper 28pt strip must still reach the tab immediately.
    focus_field(3);
    dispatch_mouse(
        &app,
        &strip_mouse(&window, NSEventType::LeftMouseDown, inactive_upper),
        80,
    );
    assert_eq!(
        INACTIVE_PRESS_DOWNS.load(Ordering::SeqCst),
        2,
        "LeftMouseDown on focusable=false view in upper 28pt strip while editing must arrive immediately"
    );
    dispatch_mouse(
        &app,
        &strip_mouse(&window, NSEventType::LeftMouseUp, inactive_upper),
        80,
    );
    assert_eq!(
        INACTIVE_PRESSES.load(Ordering::SeqCst),
        2,
        "LeftMouseUp on focusable=false view in upper 28pt strip while editing must complete press"
    );

    // While an app modal dialog blocks `<Window>`, neither the window's root
    // nor a key stop inside it may accept first responder; once the modal
    // closes, both accept again and AppKit's titlebar drag block stays intact.
    let active_tab = find_test_id(&root, "active-tab").expect("active-tab view");
    assert!(
        active_tab.acceptsFirstResponder(),
        "key stop in unblocked <Window> must accept first responder"
    );
    STRIP_MODAL_OPEN.store(true, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if app
            .windows()
            .iter()
            .any(|w| w.title().to_string() == STRIP_MODAL_TITLE && w.isVisible())
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "strip modal dialog never appeared"
        );
        pump(10);
    }
    pump(50);
    assert!(
        !active_tab.acceptsFirstResponder(),
        "key stop in a <Window> blocked by a modal dialog must refuse first responder"
    );
    assert!(
        !root.acceptsFirstResponder(),
        "root of a <Window> blocked by a modal dialog must refuse first responder"
    );
    STRIP_MODAL_OPEN.store(false, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if !app
            .windows()
            .iter()
            .any(|w| w.title().to_string() == STRIP_MODAL_TITLE && w.isVisible())
        {
            break;
        }
        assert!(Instant::now() < deadline, "strip modal dialog never closed");
        pump(10);
    }
    pump(100);
    assert!(
        active_tab.acceptsFirstResponder(),
        "key stop must accept first responder again after modal closes"
    );
    assert!(
        root.acceptsFirstResponder(),
        "window root must accept first responder again after modal closes"
    );
    if has_opaque_titlebar_rect {
        // SAFETY: selector verified above; returns NSRect.
        let rect: NSRect = unsafe { msg_send![&*root, _opaqueRectForWindowMoveWhenInTitlebar] };
        let bounds = root.bounds();
        assert!(
            (rect.size.width - bounds.size.width).abs() <= 1.0
                && (rect.size.height - bounds.size.height).abs() <= 1.0,
            "window root must block AppKit titlebar drag again after modal closes: {rect:?} vs {bounds:?}"
        );
    }

    println!(
        "title bar: <Window> hidden strip blocks AppKit drag over focusable=false views and keeps NSH window_drag"
    );
    surface.stop();
    window.close();
    host.close();
}
