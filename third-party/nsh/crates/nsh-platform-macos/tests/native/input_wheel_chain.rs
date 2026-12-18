//! Multiline input wheel handoff, gesture ownership, and initial top viewport on macOS:
//!
//! 1. Inside a vertical `<Scroll>`:
//!    - Overflowing text keeps vertical gestures (moving its clip view while the page stays put).
//!    - Diagonal scrolls with `|dx| > |dy|` still scroll the text vertically when no outer
//!      horizontal scroll container exists (e.g. a vertical settings page).
//!    - Trailing momentum (dispatched directly to the hit view using `CGMomentumScrollPhase`
//!      1=Begin, 2=Continue, 3=End, as `synth.rs` does) inherits the text owner across > 150 ms
//!      gaps and cleanly releases ownership on `End (3)`.
//!    - Scrolling over a short (non-overflowing) input's blank area hands off to the page.
//!    - Once the text reaches its end, the next gesture down scrolls the page; a gesture back
//!      toward the start returns to the text.
//! 2. Inside a horizontal `<Scroll horizontal>`:
//!    - Diagonal scrolls with `|dx| > |dy|` hand off to the horizontal scroll container.
//! 3. Standalone (no outer `<Scroll>`, e.g. modal prompt dialogs):
//!    - Prefilled overflowing text with `autoFocus` + initial `selectedRange (0, 0)` opens at
//!      the very top (`selectedRange == (0, 0)`, `clip.bounds().origin.y == 0`), and moving
//!      the caret / typing keeps the new position without jumping back to the top.
//!    - Pushing against a boundary then reversing direction in the same gesture still scrolls
//!      the text; pausing > 150 ms mid-gesture keeps ownership; discrete mouse wheels scroll.

use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use nsh_base::input;
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSScreen, NSStandardKeyBindingResponding, NSTextView, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRange, NSRect, NSRunLoop, NSSize, NSString},
};
use objc2_core_graphics::{CGEvent, CGEventField, CGScrollEventUnit};

static PAGE_Y: AtomicU32 = AtomicU32::new(0);
static PAGE_X: AtomicU32 = AtomicU32::new(0);

const SIZE: (f64, f64) = (400.0, 600.0);
const AT_LONG: (f64, f64) = (200.0, SIZE.1 - 240.0);
const AT_SHORT_BLANK: (f64, f64) = (200.0, SIZE.1 - 520.0);
const AT_STANDALONE: (f64, f64) = (200.0, SIZE.1 - 110.0);
const CHANGES: usize = 8;

/// CoreGraphics `CGMomentumScrollPhase` raw values.
const MOMENTUM_BEGIN: i64 = 1;
const MOMENTUM_CONTINUE: i64 = 2;
const MOMENTUM_END: i64 = 3;

fn long_text() -> String {
    (1..=59)
        .map(|i| format!("line {i} prompt instructions line"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[component]
fn VerticalScrollPage() -> impl IntoElement {
    scroll()
        .flex_1()
        .on_scroll(|e: &ScrollEvent| PAGE_Y.store(e.offset.y.0.to_bits(), Ordering::SeqCst))
        .child(view().h(px(180.0)))
        .child(
            input()
                .test_id("long-in-scroll")
                .multiline(true)
                .default_value(long_text())
                .mx(px(32.0))
                .h(px(200.0)),
        )
        .child(view().h(px(16.0)))
        .child(
            input()
                .test_id("short-in-scroll")
                .multiline(true)
                .default_value("short line 1\nshort line 2")
                .mx(px(32.0))
                .h(px(160.0)),
        )
        .child(view().h(px(2000.0)))
}

#[component]
fn HorizontalScrollPage() -> impl IntoElement {
    scroll()
        .flex_1()
        .horizontal()
        .on_scroll(|e: &ScrollEvent| PAGE_X.store(e.offset.x.0.to_bits(), Ordering::SeqCst))
        .child(
            view().w(px(1200.0)).p(px(16.0)).child(
                input()
                    .test_id("long-in-hscroll")
                    .multiline(true)
                    .default_value(long_text())
                    .w(px(320.0))
                    .h(px(200.0)),
            ),
        )
}

#[component]
fn StandalonePage() -> impl IntoElement {
    view().flex_1().p(px(16.0)).child(
        input()
            .test_id("standalone-long")
            .multiline(true)
            .default_value(long_text())
            .auto_focus(true)
            .selected_range((0, 0))
            .h(px(200.0)),
    )
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

fn find(view: &NSView, matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    if matches(view) {
        return Some(platform::objc2::Message::retain(view));
    }
    view.subviews()
        .iter()
        .find_map(|child| find(&child, matches))
}

fn text_view_by_id(root: &NSView, id: &str) -> Retained<NSTextView> {
    let outer = find(root, &|v| {
        v.accessibilityIdentifier()
            .is_some_and(|s| s.to_string() == id)
    })
    .unwrap_or_else(|| panic!("missing input {id}"));
    find(&outer, &|v| v.downcast_ref::<NSTextView>().is_some())
        .unwrap_or_else(|| panic!("missing text view inside {id}"))
        .downcast::<NSTextView>()
        .unwrap()
}

fn clip_y(text: &NSTextView) -> f64 {
    let scroller = text.enclosingScrollView().expect("text enclosing scroller");
    // SAFETY: NSScrollView always has an NSClipView contentView on the main thread.
    let clip: Retained<NSView> = unsafe { msg_send![&scroller, contentView] };
    clip.bounds().origin.y
}

fn wheel_event(
    window: &NSWindow,
    at: (f64, f64),
    dx: i32,
    dy: i32,
    phase: i64,
    momentum: i64,
    at_time: f64,
) -> Retained<NSEvent> {
    let unit = if phase == 0 && momentum == 0 {
        CGScrollEventUnit::Line
    } else {
        CGScrollEventUnit::Pixel
    };
    let event = CGEvent::new_scroll_wheel_event2(None, unit, 2, -dy, -dx, 0).unwrap();
    let main_height = NSScreen::screens(MainThreadMarker::from(window))
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height);
    CGEvent::set_location(
        Some(&event),
        objc2_core_foundation::CGPoint::new(at.0, main_height - at.1),
    );
    if phase != 0 {
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::ScrollWheelEventScrollPhase,
            phase,
        );
    }
    if momentum != 0 {
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::ScrollWheelEventMomentumPhase,
            momentum,
        );
    }
    CGEvent::set_timestamp(Some(&event), (at_time * 1e9) as u64);
    NSEvent::eventWithCGEvent(&event).unwrap()
}

/// Dispatches a wheel event: regular events go through `window.sendEvent`,
/// while synthesized momentum events (which `NSWindow::sendEvent` drops) go
/// directly to the hit-tested view under the pointer, matching `synth.rs`.
fn dispatch_wheel(window: &NSWindow, event: &NSEvent, momentum: i64) {
    if momentum == 0 {
        window.sendEvent(event);
    } else {
        let target = window.contentView().and_then(|content| {
            let local = content.convertPoint_fromView(event.locationInWindow(), None);
            // SAFETY: contentView's superview on the main thread for hitTest:.
            let outer = unsafe { content.superview() };
            let p = outer.map_or(local, |o| {
                o.convertPoint_fromView(event.locationInWindow(), None)
            });
            content.hitTest(p)
        });
        if let Some(view) = target {
            view.scrollWheel(event);
        }
    }
    pump(16);
}

fn gesture_2d(window: &NSWindow, at: (f64, f64), dx: i32, dy: i32) {
    let mut t = platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    dispatch_wheel(window, &wheel_event(window, at, 0, 0, 1, 0, t), 0);
    for _ in 0..CHANGES {
        t += 0.016;
        dispatch_wheel(window, &wheel_event(window, at, dx, dy, 2, 0, t), 0);
    }
    t += 0.016;
    dispatch_wheel(window, &wheel_event(window, at, 0, 0, 4, 0, t), 0);
    pump(200);
}

fn open_window<C: Component + 'static>(
    mtm: MainThreadMarker,
    title: &str,
) -> (Retained<NSWindow>, std::rc::Rc<platform::AppView>)
where
    C::Props: Default,
{
    let frame = NSRect::new(NSPoint::new(800.0, 200.0), NSSize::new(SIZE.0, SIZE.1));
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    window.setTitle(&NSString::from_str(title));
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (SIZE.0 as i32, SIZE.1 as i32),
            ..Default::default()
        },
    );
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<C>()));
    window.orderFrontRegardless();
    pump(600);
    (window, surface)
}

fn check_vertical_scroll_page(mtm: MainThreadMarker) {
    PAGE_Y.store(0f32.to_bits(), Ordering::SeqCst);
    let (window, surface) =
        open_window::<VerticalScrollPage>(mtm, "NSH input wheel chain (vertical)");
    let long = text_view_by_id(&surface.view(), "long-in-scroll");
    let short = text_view_by_id(&surface.view(), "short-in-scroll");

    // 1. Down over overflowing text: text scrolls, page stays at 0.
    let text_before = clip_y(&long);
    gesture_2d(&window, AT_LONG, 0, 15);
    let page = f32::from_bits(PAGE_Y.load(Ordering::SeqCst));
    let text_after = clip_y(&long);
    println!("vertical: text at start, page {page}, text {text_before} -> {text_after}");
    assert!(
        page.abs() < 0.5,
        "text should keep vertical gesture (page {page})"
    );
    assert!(
        text_after > text_before + 10.0,
        "text should scroll down ({text_before} -> {text_after})"
    );

    // 2. Horizontal-dominant diagonal scroll (dx=12, dy=8) inside a vertical-only scroll page:
    //    must stay on the multiline editor instead of hijacking to the outer vertical page.
    let diag_before = clip_y(&long);
    gesture_2d(&window, AT_LONG, 12, 8);
    let page_diag = f32::from_bits(PAGE_Y.load(Ordering::SeqCst));
    let diag_after = clip_y(&long);
    println!("vertical: diagonal scroll, page {page_diag}, text {diag_before} -> {diag_after}");
    assert!(
        page_diag.abs() < 0.5,
        "diagonal scroll in vertical-only page must not jump to outer page (page {page_diag})"
    );
    assert!(
        diag_after > diag_before + 5.0,
        "diagonal scroll in vertical-only page must still scroll text ({diag_before} -> {diag_after})"
    );

    // 3. Momentum phase inside an outer <Scroll> (with >150ms gap and true CGMomentumScrollPhase 1/2/3):
    //    momentum stays on the text view and MomentumEnd (3) cleanly releases ownership.
    let mut t = platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    dispatch_wheel(&window, &wheel_event(&window, AT_LONG, 0, 0, 1, 0, t), 0); // Began
    t += 0.016;
    dispatch_wheel(&window, &wheel_event(&window, AT_LONG, 0, 15, 2, 0, t), 0); // Changed down
    t += 0.016;
    dispatch_wheel(&window, &wheel_event(&window, AT_LONG, 0, 0, 4, 0, t), 0); // Ended
    let after_end = clip_y(&long);
    pump(200);
    t += 0.25; // Exceeds old 150ms gap
    dispatch_wheel(
        &window,
        &wheel_event(&window, AT_LONG, 0, 15, 0, MOMENTUM_BEGIN, t),
        MOMENTUM_BEGIN,
    );
    for _ in 0..6 {
        t += 0.016;
        dispatch_wheel(
            &window,
            &wheel_event(&window, AT_LONG, 0, 15, 0, MOMENTUM_CONTINUE, t),
            MOMENTUM_CONTINUE,
        );
    }
    t += 0.016;
    dispatch_wheel(
        &window,
        &wheel_event(&window, AT_LONG, 0, 0, 0, MOMENTUM_END, t),
        MOMENTUM_END,
    );
    pump(100);
    let page_after_mom = f32::from_bits(PAGE_Y.load(Ordering::SeqCst));
    let text_after_mom = clip_y(&long);
    println!(
        "vertical: momentum in scroll, page {page_after_mom}, text {after_end} -> {text_after_mom}"
    );
    assert!(
        page_after_mom.abs() < 0.5,
        "text-owned momentum must not spill into outer scroll (page {page_after_mom})"
    );
    assert!(
        text_after_mom > after_end + 10.0,
        "text-owned momentum must keep scrolling text ({after_end} -> {text_after_mom})"
    );

    // 4. Short input's blank lower area hands off to the outer scroll view.
    gesture_2d(&window, AT_SHORT_BLANK, 0, 15);
    let page_short = f32::from_bits(PAGE_Y.load(Ordering::SeqCst));
    let short_y = clip_y(&short);
    println!("vertical: short blank area, page {page_short}, short {short_y}");
    assert!(
        page_short > 1.0,
        "short input blank area must scroll outer page ({page_short})"
    );
    assert!(
        short_y.abs() < 0.5,
        "short input should not scroll ({short_y})"
    );

    // Reset page to 0, scroll long text to its end, and verify next gesture hands off cleanly
    // (confirming MOMENTUM_END released ownership).
    gesture_2d(&window, AT_SHORT_BLANK, 0, -15);
    // SAFETY: NSResponder's action, on the main thread, with no sender.
    unsafe { long.scrollToEndOfDocument(None) };
    pump(100);
    let page_before_end = f32::from_bits(PAGE_Y.load(Ordering::SeqCst));
    gesture_2d(&window, AT_LONG, 0, 15);
    let page_after_end = f32::from_bits(PAGE_Y.load(Ordering::SeqCst));
    println!("vertical: at end down, page {page_before_end} -> {page_after_end}");
    assert!(
        page_after_end > page_before_end + 1.0,
        "gesture past text end must hand off to page ({page_before_end} -> {page_after_end})"
    );

    // 5. Back towards the start of the text: the text takes it again and scrolls up.
    let text_at_end = clip_y(&long);
    gesture_2d(&window, AT_LONG, 0, -15);
    let page_after_up = f32::from_bits(PAGE_Y.load(Ordering::SeqCst));
    let text_up = clip_y(&long);
    println!(
        "vertical: back up, page {page_after_end} -> {page_after_up}, text {text_at_end} -> {text_up}"
    );
    assert!(
        (page_after_up - page_after_end).abs() < 0.5,
        "upward gesture should stay on text (page {page_after_end} -> {page_after_up})"
    );
    assert!(
        text_up < text_at_end - 10.0,
        "text should scroll up ({text_at_end} -> {text_up})"
    );

    surface.stop();
    window.close();
}

fn check_horizontal_scroll_page(mtm: MainThreadMarker) {
    PAGE_X.store(0f32.to_bits(), Ordering::SeqCst);
    let (window, surface) =
        open_window::<HorizontalScrollPage>(mtm, "NSH input wheel chain (horizontal)");
    let at_h = (160.0, SIZE.1 - 110.0);

    // Horizontal-dominant diagonal scroll (dx=18, dy=5) inside a real horizontal <Scroll>:
    // must hand off to the outer horizontal scroll container.
    gesture_2d(&window, at_h, 18, 5);
    let page_x = f32::from_bits(PAGE_X.load(Ordering::SeqCst));
    println!("horizontal: diagonal scroll, page_x {page_x}");
    assert!(
        page_x > 1.0,
        "horizontal-dominant diagonal scroll over a horizontal <Scroll> must scroll outer container (page_x {page_x})"
    );

    surface.stop();
    window.close();
}

fn check_standalone(mtm: MainThreadMarker) {
    let (window, surface) =
        open_window::<StandalonePage>(mtm, "NSH input wheel chain (standalone)");
    let text = text_view_by_id(&surface.view(), "standalone-long");

    // 1. Real overflowing text with autoFocus + selectedRange (0, 0) opens at the top and
    //    stays where the user moves the caret / edits without snapping back to top.
    let initial_sel = text.selectedRange();
    let initial_y = clip_y(&text);
    println!("standalone: initial sel={initial_sel:?}, clip_y={initial_y}");
    assert_eq!(
        initial_sel,
        NSRange::new(0, 0),
        "prefilled overflowing input with selectedRange (0, 0) must keep caret at start"
    );
    assert!(
        initial_y.abs() < 0.5,
        "prefilled overflowing input with selectedRange (0, 0) must open at top (clip_y={initial_y})"
    );

    // Move caret to end and verify editing keeps caret/viewport there (no snap back to top).
    // SAFETY: NSResponder's action, on the main thread, with no sender.
    unsafe { text.scrollToEndOfDocument(None) };
    let end_pos = text.string().length();
    text.setSelectedRange(NSRange::new(end_pos, 0));
    // SAFETY: NSTextView::insertText:replacementRange: on the main thread.
    unsafe {
        let suffix = NSString::from_str(" edited");
        let _: () =
            msg_send![&*text, insertText: &*suffix, replacementRange: NSRange::new(end_pos, 0)];
    }
    pump(100);
    let after_edit_sel = text.selectedRange();
    let after_edit_y = clip_y(&text);
    println!("standalone: after edit sel={after_edit_sel:?}, clip_y={after_edit_y}");
    assert!(
        after_edit_sel.location > end_pos,
        "editing after moving caret must advance caret rather than snapping back ({after_edit_sel:?})"
    );
    assert!(
        after_edit_y > 100.0,
        "viewport must remain near edit position rather than snapping back to top ({after_edit_y})"
    );

    // 2. At bottom of standalone multiline input (no outer <Scroll>): push against bottom
    //    boundary then reverse UP in the same gesture without lifting fingers.
    // SAFETY: NSResponder's action, on the main thread, with no sender.
    unsafe { text.scrollToEndOfDocument(None) };
    pump(100);
    let at_end = clip_y(&text);
    assert!(
        at_end > 100.0,
        "expected text to be scrolled to end ({at_end})"
    );

    let mut t = platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    dispatch_wheel(
        &window,
        &wheel_event(&window, AT_STANDALONE, 0, 0, 1, 0, t),
        0,
    ); // Began
    t += 0.016;
    dispatch_wheel(
        &window,
        &wheel_event(&window, AT_STANDALONE, 0, 15, 2, 0, t),
        0,
    ); // Down at bottom
    for _ in 0..CHANGES {
        t += 0.016;
        dispatch_wheel(
            &window,
            &wheel_event(&window, AT_STANDALONE, 0, -15, 2, 0, t),
            0,
        ); // Reverse UP
    }
    t += 0.016;
    dispatch_wheel(
        &window,
        &wheel_event(&window, AT_STANDALONE, 0, 0, 4, 0, t),
        0,
    ); // Ended
    pump(100);
    let after_reverse = clip_y(&text);
    println!("standalone: boundary-then-reverse {at_end} -> {after_reverse}");
    assert!(
        after_reverse < at_end - 10.0,
        "reversing direction after hitting boundary in standalone input must scroll text ({at_end} -> {after_reverse})"
    );

    // 3. Mid-gesture pause > 150 ms keeps ownership on the text view.
    // SAFETY: NSResponder's action, on the main thread, with no sender.
    unsafe { text.scrollToEndOfDocument(None) };
    pump(100);
    let before_pause = clip_y(&text);
    t = platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    dispatch_wheel(
        &window,
        &wheel_event(&window, AT_STANDALONE, 0, 0, 1, 0, t),
        0,
    );
    t += 0.016;
    dispatch_wheel(
        &window,
        &wheel_event(&window, AT_STANDALONE, 0, -15, 2, 0, t),
        0,
    );
    let mid_pause = clip_y(&text);
    pump(220);
    t += 0.25;
    for _ in 0..CHANGES {
        t += 0.016;
        dispatch_wheel(
            &window,
            &wheel_event(&window, AT_STANDALONE, 0, -15, 2, 0, t),
            0,
        );
    }
    t += 0.016;
    dispatch_wheel(
        &window,
        &wheel_event(&window, AT_STANDALONE, 0, 0, 4, 0, t),
        0,
    );
    pump(100);
    let after_pause = clip_y(&text);
    println!("standalone: pause-250ms {before_pause} -> {mid_pause} -> {after_pause}");
    assert!(
        after_pause < mid_pause - 10.0,
        "continuing gesture after >150ms pause must still scroll text ({mid_pause} -> {after_pause})"
    );

    // 4. Discrete mouse wheel (Line unit, no phase/momentum) scrolls standalone input.
    let before_mouse = clip_y(&text);
    for _ in 0..6 {
        let now = platform::objc2_foundation::NSProcessInfo::processInfo().systemUptime();
        dispatch_wheel(
            &window,
            &wheel_event(&window, AT_STANDALONE, 0, -3, 0, 0, now),
            0,
        );
        pump(20);
    }
    pump(350);
    let after_mouse = clip_y(&text);
    println!("standalone: discrete wheel {before_mouse} -> {after_mouse}");
    assert!(
        after_mouse < before_mouse - 10.0,
        "discrete wheel events must scroll standalone input ({before_mouse} -> {after_mouse})"
    );

    surface.stop();
    window.close();
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();

    check_vertical_scroll_page(mtm);
    check_horizontal_scroll_page(mtm);
    check_standalone(mtm);
    println!("input wheel chain: ok");
}
