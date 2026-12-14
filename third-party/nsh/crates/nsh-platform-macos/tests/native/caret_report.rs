//! Caret reports of a pipi-sized multiline composer after controlled
//! replacements and typing. TextKit 2 lays text out lazily: no report may
//! carry the text view's visible part (the input-method fallback of
//! `firstRectForCharacterRange`), and the deferred report must converge on
//! the insertion point's real line even when a replacement does not change
//! the number of lines or scroll the viewport. The wheel regression also
//! proves that measuring scrolling room does not downgrade the view from
//! TextKit 2 to TextKit 1.
//!
//! `NSH_CARET_REPORT_CHECK_ONLY=1` runs these checks alone.

use std::{
    cell::Cell,
    ptr::NonNull,
    rc::Rc,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicU8, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use block2::RcBlock;
use nsh_base::input;
use nsh_core::{LineHeight, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message, msg_send,
        rc::{Allocated, Retained},
        runtime::{AnyClass, AnyObject, Bool},
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSScrollView,
        NSTextInputClient, NSTextView, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSNotFound, NSPoint, NSRange, NSRect, NSRunLoop, NSSize, NSString},
};
use objc2_core_foundation::{CGFloat, CGRect};
use objc2_core_graphics::{CGEvent, CGScrollEventUnit};

/// Every bounds `onCaretMove` reported, in order.
static REPORTS: Mutex<Vec<Bounds<Points>>> = Mutex::new(Vec::new());
/// The initial text the next fixture mounts with.
static INITIAL: Mutex<String> = Mutex::new(String::new());
/// The replacement the fixture's interval applies once `ACTION` asks it to.
static REWRITE: Mutex<String> = Mutex::new(String::new());
/// 1: replace the value and put the caret at its end.
static ACTION: AtomicU8 = AtomicU8::new(0);
/// UTF-16 caret after a rewrite (`u32::MAX`: the replacement's end).
static REWRITE_CARET: AtomicU32 = AtomicU32::new(u32::MAX);
/// The input content height last reported, as `f32` bits.
static CONTENT_HEIGHT: AtomicU32 = AtomicU32::new(0);

/// The composer's pipi geometry.
const WIDTH: f32 = 900.0;
const WINDOW_WIDTH: f32 = 960.0;
const FONT_SIZE: f32 = 14.0;
const LINE_HEIGHT: f32 = 22.0;
const PAD_Y: f32 = 5.0;
const MIN_HEIGHT: f32 = 32.0;
const MAX_HEIGHT: f32 = 220.0;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn repeated(unit: &str, count: usize) -> String {
    unit.repeat(count)
}

fn growth_initial() -> String {
    repeated("一二三四五六七八九，", 13) + "末尾" // 132 UTF-16 units: 3 lines, near the row start.
}

fn growth_replacement() -> String {
    repeated("替换后的内容继续增长，", 37) // 407 UTF-16 units: 7 lines.
}

fn same_lines_replacement() -> String {
    repeated("整段替换之后保持相同行数但内容完全不同，", 9) + "结尾完全不同" // 186 units: still 3 lines, near the row end.
}

fn overflow_text() -> String {
    repeated("溢出内容用来覆盖滚动计算，", 60)
}

#[component]
fn Composer() -> impl IntoElement {
    let height = signal(MIN_HEIGHT);
    let value = signal(lock(&INITIAL).clone());
    let field = element_ref();
    set_interval(Duration::from_millis(5), move || {
        if ACTION.swap(0, Ordering::SeqCst) == 1 {
            let next = lock(&REWRITE).clone();
            let end = utf16_len(&next) as u32;
            let caret = REWRITE_CARET.load(Ordering::SeqCst).min(end);
            value.set(next);
            field.set_selection(caret, caret);
        }
    });
    view().size_full().child(
        view().p(px(20.0)).child(
            input()
                .element_ref(&field)
                .test_id("composer")
                .multiline(true)
                .caret(false)
                .value(move || value.get())
                .on_change(move |text: &str| value.set(text.to_owned()))
                .text_size(px(FONT_SIZE))
                .line_height(LineHeight::Points(px(LINE_HEIGHT)))
                .text_color(rgb(0x111111))
                .w(px(WIDTH))
                .h(move || px(height.get()))
                .pt(px(PAD_Y))
                .pb(px(PAD_Y))
                .scrollbar(false)
                .on_content_size_change(move |size: &Size<Points>| {
                    CONTENT_HEIGHT.store(size.height.0.to_bits(), Ordering::SeqCst);
                    height.set(
                        (size.height.0 + 2.0 * PAD_Y)
                            .ceil()
                            .clamp(MIN_HEIGHT, MAX_HEIGHT),
                    );
                })
                .on_caret_move(|event: &CaretEvent| {
                    lock(&REPORTS).push(event.bounds);
                }),
        ),
    )
}

fn find(view: &NSView, matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    if matches(view) {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|child| find(&child, matches))
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.02));
    }
}

fn window(mtm: MainThreadMarker) -> Retained<NSWindow> {
    // SAFETY: the window is created on the process main thread. It is far
    // offscreen and is never ordered in, so these checks cannot disturb a
    // desktop session.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(
                NSPoint::new(-20_000.0, -20_000.0),
                NSSize::new(f64::from(WINDOW_WIDTH), 700.0),
            ),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: this scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    window
}

fn text_view(root: &NSView, test_id: &str) -> (Retained<NSView>, Retained<NSTextView>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let input = find(root, &|v| {
            v.accessibilityIdentifier()
                .is_some_and(|s| s.to_string() == test_id)
        });
        if let Some(input) = input {
            let scroller = find(&input, &|v| v.downcast_ref::<NSScrollView>().is_some());
            let editor = scroller
                .and_then(|s| s.downcast::<NSScrollView>().ok())
                .and_then(|s| s.documentView())
                .and_then(|doc| doc.downcast::<NSTextView>().ok());
            if let Some(editor) = editor {
                return (input, editor);
            }
        }
        assert!(
            Instant::now() < deadline,
            "the {test_id} input never mounted"
        );
        pump(50);
    }
}

/// The insertion point's segment frame in `editor`'s coordinates, directly
/// from TextKit 2. This is the test's independent ground truth: it never
/// uses the input-method `firstRectForCharacterRange` fallback.
fn textkit2_insertion_rect(editor: &NSTextView, at: usize) -> Option<CGRect> {
    // SAFETY: TextKit 2's documented objects and methods, dynamically so
    // this test also compiles on the unpatched tree whose AppKit feature
    // set does not expose their types. All objects belong to `editor` and
    // are used on the main thread.
    unsafe {
        let manager: Option<Retained<AnyObject>> = msg_send![editor, textLayoutManager];
        let manager = manager?;
        let content: Option<Retained<AnyObject>> = msg_send![&manager, textContentManager];
        let content = content?;
        let document: Retained<AnyObject> = msg_send![&content, documentRange];
        let start: Retained<AnyObject> = msg_send![&document, location];
        let at = isize::try_from(at).ok()?;
        let location: Option<Retained<AnyObject>> =
            msg_send![&content, locationFromLocation: &*start, withOffset: at];
        let location = location?;
        let class = AnyClass::get(c"NSTextRange")?;
        let alloc: Allocated<AnyObject> = msg_send![class, alloc];
        let insertion: Option<Retained<AnyObject>> = msg_send![alloc, initWithLocation: &*location];
        let insertion = insertion?;
        let _: () = msg_send![&manager, ensureLayoutForRange: &*insertion];
        let frame = Rc::new(Cell::new(None));
        let in_block = Rc::clone(&frame);
        let block = RcBlock::new(
            move |_range: *mut AnyObject,
                  rect: CGRect,
                  _baseline: CGFloat,
                  _container: NonNull<AnyObject>|
                  -> Bool {
                in_block.set(Some(rect));
                Bool::NO
            },
        );
        const RANGE_NOT_REQUIRED: usize = 1;
        const UPSTREAM_AFFINITY: usize = 1 << 4;
        const STANDARD: isize = 0;
        let _: () = msg_send![
            &manager,
            enumerateTextSegmentsInRange: &*insertion,
            type: STANDARD,
            options: RANGE_NOT_REQUIRED | UPSTREAM_AFFINITY,
            usingBlock: &*block
        ];
        let mut rect = frame.get()?;
        let origin = editor.textContainerOrigin();
        rect.origin.x += origin.x;
        rect.origin.y += origin.y;
        Some(rect)
    }
}

/// The caret's real place in the input view's coordinates.
fn truth(input: &NSView, editor: &NSTextView) -> Option<CGRect> {
    let range = editor.selectedRange();
    let rect = textkit2_insertion_rect(editor, range.location + range.length)?;
    Some(input.convertRect_fromView(rect, Some(editor)))
}

fn measured_lines() -> f32 {
    f32::from_bits(CONTENT_HEIGHT.load(Ordering::SeqCst)) / LINE_HEIGHT
}

struct Fixture {
    window: Retained<NSWindow>,
    app: Rc<platform::AppView>,
    input: Retained<NSView>,
    editor: Retained<NSTextView>,
}

impl Fixture {
    fn close(self) {
        self.app.stop();
        self.window.close();
    }
}

// `AppOptions` is non-exhaustive: its fields are set after `default()`.
#[allow(clippy::field_reassign_with_default)]
fn fixture(mtm: MainThreadMarker, initial: &str) -> Fixture {
    *lock(&INITIAL) = initial.to_owned();
    *lock(&REWRITE) = String::new();
    ACTION.store(0, Ordering::SeqCst);
    REWRITE_CARET.store(u32::MAX, Ordering::SeqCst);
    CONTENT_HEIGHT.store(0, Ordering::SeqCst);
    lock(&REPORTS).clear();

    let window = window(mtm);
    let mut options = platform::AppOptions::default();
    options.size = (WINDOW_WIDTH as i32, 700);
    let app = platform::AppView::new(mtm, options);
    window.setContentView(Some(&app.view()));
    app.load(platform::App::Rust(platform::Root::of::<Composer>()));
    let root = app.view();
    let (input, editor) = text_view(&root, "composer");
    window.makeFirstResponder(Some(&editor));
    pump(400);
    assert_eq!(
        editor.string().to_string(),
        initial,
        "the fixture did not mount its initial text"
    );
    lock(&REPORTS).clear();
    Fixture {
        window,
        app,
        input,
        editor,
    }
}

fn assert_reported_caret(name: &str, fixture: &Fixture, lines: usize) {
    let reports = lock(&REPORTS).clone();
    println!("{name}: {} caret reports", reports.len());
    if std::env::var_os("NSH_CARET_REPORT_DEBUG").is_some() {
        for report in &reports {
            println!(
                "  report x={:.2} y={:.2} w={:.2} h={:.2}",
                report.origin.x.0, report.origin.y.0, report.size.width.0, report.size.height.0
            );
        }
    }
    assert!(!reports.is_empty(), "{name}: no caret was reported");
    for report in &reports {
        assert!(
            report.size.width.0 <= 4.0 && report.size.height.0 <= 30.0,
            "{name}: a report carried the visible part as the caret: {report:?}"
        );
    }
    let last = reports.last().unwrap();
    assert!(
        (10.0..=24.0).contains(&last.size.height.0),
        "{name}: final caret height is not one text line fragment: {last:?}"
    );

    let measured = measured_lines();
    assert!(
        (measured - lines as f32).abs() < 0.15,
        "{name}: expected {lines} laid-out lines, measured {measured:.2}"
    );
    // The fragment top sits inside the last line-height row. Half-leading
    // means it is not exactly the row's top.
    let row_top = PAD_Y + (lines - 1) as f32 * LINE_HEIGHT;
    assert!(
        last.origin.y.0 >= row_top - 2.0 && last.origin.y.0 <= row_top + LINE_HEIGHT + 2.0,
        "{name}: final caret y {:.2} is not in the last line row [{row_top:.2}, {:.2}]",
        last.origin.y.0,
        row_top + LINE_HEIGHT
    );

    let truth = truth(&fixture.input, &fixture.editor)
        .unwrap_or_else(|| panic!("{name}: no TextKit 2 insertion-point truth"));
    println!(
        "{name}: last report x={:.2} y={:.2} h={:.2}, truth x={:.2} y={:.2} h={:.2}",
        last.origin.x.0,
        last.origin.y.0,
        last.size.height.0,
        truth.origin.x,
        truth.origin.y,
        truth.size.height
    );
    assert!(
        (f64::from(last.origin.x.0) - truth.origin.x).abs() < 2.0
            && (f64::from(last.origin.y.0) - truth.origin.y).abs() < 2.0
            && (f64::from(last.size.height.0) - truth.size.height).abs() < 2.0,
        "{name}: final report {last:?} is not the insertion point {truth:?}"
    );
}

fn controlled_replacement(
    mtm: MainThreadMarker,
    name: &str,
    initial: &str,
    replacement: &str,
    lines: usize,
) {
    let fixture = fixture(mtm, initial);
    *lock(&REWRITE) = replacement.to_owned();
    REWRITE_CARET.store(u32::MAX, Ordering::SeqCst);
    ACTION.store(1, Ordering::SeqCst);
    pump(700);
    assert_eq!(
        fixture.editor.string().to_string(),
        replacement,
        "{name}: the controlled replacement did not reach the text view"
    );
    assert_eq!(
        fixture.editor.selectedRange(),
        NSRange::new(utf16_len(replacement), 0),
        "{name}: the controlled selection did not reach the end"
    );
    assert_reported_caret(name, &fixture, lines);
    fixture.close();
}

/// G1: a non-overflowing controlled replacement grows three lines to seven.
fn g1_grows(mtm: MainThreadMarker) {
    controlled_replacement(mtm, "G1 grow", &growth_initial(), &growth_replacement(), 7);
}

/// G2: a full replacement keeps the same three lines; the caret must not
/// disappear merely because no scroll offset or line count changed.
fn g2_same_lines(mtm: MainThreadMarker) {
    controlled_replacement(
        mtm,
        "G2 same lines",
        &growth_initial(),
        &same_lines_replacement(),
        3,
    );
}

/// G3: a non-overflowing controlled replacement shrinks seven lines to three.
fn g3_shrinks(mtm: MainThreadMarker) {
    controlled_replacement(
        mtm,
        "G3 shrink",
        &growth_replacement(),
        &growth_initial(),
        3,
    );
}

/// User typing and input-method commits enter through `insertText`: the
/// `changed()` path must queue the same authoritative report.
fn typing_reports_end(mtm: MainThreadMarker) {
    let fixture = fixture(mtm, "");
    let text = growth_initial();
    // SAFETY: a plain string inserted at the current zero-length selection,
    // as typing and an input-method commit do.
    unsafe {
        fixture.editor.insertText_replacementRange(
            &NSString::from_str(&text),
            NSRange::new(NSNotFound as usize, 0),
        );
    }
    pump(700);
    assert_reported_caret("typing", &fixture, 3);
    fixture.close();
}

fn rewrite_with_caret(
    mtm: MainThreadMarker,
    name: &str,
    initial: &str,
    replacement: &str,
    caret: u32,
) -> Fixture {
    let fixture = fixture(mtm, initial);
    *lock(&REWRITE) = replacement.to_owned();
    REWRITE_CARET.store(caret, Ordering::SeqCst);
    ACTION.store(1, Ordering::SeqCst);
    pump(700);
    assert_eq!(
        fixture.editor.string().to_string(),
        replacement,
        "{name}: the controlled replacement did not reach the text view"
    );
    let expected = caret.min(utf16_len(replacement) as u32);
    assert_eq!(
        fixture.editor.selectedRange(),
        NSRange::new(expected as usize, 0),
        "{name}: the controlled caret did not arrive"
    );
    let reports = lock(&REPORTS).clone();
    assert!(!reports.is_empty(), "{name}: no caret was reported");
    assert!(
        reports
            .iter()
            .all(|report| report.size.width.0 <= 4.0 && report.size.height.0 <= 30.0),
        "{name}: a report carried the visible part as the caret: {reports:?}"
    );
    let last = reports.last().unwrap();
    let truth = truth(&fixture.input, &fixture.editor)
        .unwrap_or_else(|| panic!("{name}: no TextKit 2 insertion-point truth"));
    println!(
        "{name}: last report x={:.2} y={:.2} h={:.2}, truth x={:.2} y={:.2} h={:.2}",
        last.origin.x.0,
        last.origin.y.0,
        last.size.height.0,
        truth.origin.x,
        truth.origin.y,
        truth.size.height
    );
    assert!(
        (f64::from(last.origin.x.0) - truth.origin.x).abs() < 2.0
            && (f64::from(last.origin.y.0) - truth.origin.y).abs() < 2.0
            && (f64::from(last.size.height.0) - truth.size.height).abs() < 2.0,
        "{name}: final report {last:?} is not the insertion point {truth:?}"
    );
    fixture
}

/// Document-shape edges of the segment query: an empty document, the extra
/// line fragment after a trailing newline, an insertion point in the middle
/// of the text, and an overflowing document whose end is outside the old
/// viewport (the case that kept answering zero through `firstRect`).
fn insertion_point_edges(mtm: MainThreadMarker) {
    rewrite_with_caret(mtm, "empty document", &growth_initial(), "", 0).close();

    let trailing = rewrite_with_caret(mtm, "trailing newline", "", "一\n", 2);
    let last = lock(&REPORTS).last().copied().unwrap();
    assert!(
        last.origin.y.0 >= PAD_Y + LINE_HEIGHT - 2.0,
        "the caret after a trailing newline is not on the extra line fragment: {last:?}"
    );
    trailing.close();

    rewrite_with_caret(mtm, "middle insertion", "", &growth_initial(), 70).close();
    rewrite_with_caret(
        mtm,
        "overflow end",
        &growth_initial(),
        &overflow_text(),
        u32::MAX,
    )
    .close();
}

/// The input method keeps its visible-rect fallback for an unlaid-out
/// range, while caret reporting never uses it. The positive half queries
/// the end of a long, unscrolled document before layout reaches it.
fn ime_fallback_isolated(mtm: MainThreadMarker) {
    let fixture = fixture(mtm, &overflow_text());
    let len = fixture.editor.string().length();
    fixture.editor.setSelectedRange(NSRange::new(len, 0));
    // SAFETY: NSTextInputClient geometry query; no actual range asked.
    let mut actual = NSRange::new(usize::MAX, usize::MAX);
    let query = NSRange::new(len, 0);
    let ime_rect = unsafe {
        fixture
            .editor
            .firstRectForCharacterRange_actualRange(query, &mut actual)
    };
    println!("IME fallback probe rect {ime_rect:?} actual {actual:?}");
    assert!(
        ime_rect.size.width > 100.0 && ime_rect.size.height > 0.0,
        "TextArea no longer keeps the IME visible-rect fallback: {ime_rect:?}"
    );
    assert_eq!(
        actual, query,
        "IME visible-rect fallback must report the queried range in actualRange"
    );
    let out_of_range = unsafe {
        fixture
            .editor
            .firstRectForCharacterRange_actualRange(NSRange::new(len + 1, 0), std::ptr::null_mut())
    };
    assert_eq!(
        out_of_range.size.height, 0.0,
        "out-of-range IME query must not fall back to the visible rect: {out_of_range:?}"
    );
    pump(500);
    let reports = lock(&REPORTS).clone();
    assert!(
        reports
            .iter()
            .all(|report| report.size.width.0 <= 4.0 && report.size.height.0 <= 30.0),
        "Editor::caret leaked the IME fallback into caret reports: {reports:?}"
    );
    fixture.close();
}

fn wheel_event() -> Retained<NSEvent> {
    let event = CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, 0, 0, 0)
        .expect("a scroll-wheel CGEvent");
    NSEvent::eventWithCGEvent(&event).expect("the wheel CGEvent as an NSEvent")
}

/// R5: asking how far overflowing text can scroll must not touch
/// `layoutManager` on a TextKit 2 view. AppKit answers that legacy query by
/// silently replacing the TextKit 2 system with TextKit 1.
fn wheel_does_not_downgrade_textkit2(mtm: MainThreadMarker) {
    let fixture = fixture(mtm, &overflow_text());
    // SAFETY: TextKit 2's manager, queried dynamically on the text view.
    let before: Option<Retained<AnyObject>> =
        unsafe { msg_send![&*fixture.editor, textLayoutManager] };
    assert!(before.is_some(), "the fixture did not begin on TextKit 2");
    let event = wheel_event();
    // SAFETY: NSResponder's scrollWheel: method, invoked directly so the
    // test does not depend on a visible window or a real trackpad.
    unsafe {
        let _: () = msg_send![&*fixture.editor, scrollWheel: &*event];
    }
    pump(100);
    // SAFETY: as above.
    let after: Option<Retained<AnyObject>> =
        unsafe { msg_send![&*fixture.editor, textLayoutManager] };
    assert!(
        after.is_some(),
        "measuring scroll room downgraded the text view from TextKit 2 to TextKit 1"
    );
    fixture.close();
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();

    // `NSH_CARET_CASE` selects one case when a before/after failure log is
    // being collected; empty runs the whole matrix.
    let case = std::env::var("NSH_CARET_CASE").unwrap_or_default();
    let chosen = |name: &str| case.is_empty() || case == name;
    if chosen("g1") {
        g1_grows(mtm);
    }
    if chosen("g2") {
        g2_same_lines(mtm);
    }
    if chosen("g3") {
        g3_shrinks(mtm);
    }
    if chosen("typing") {
        typing_reports_end(mtm);
    }
    if chosen("edges") {
        insertion_point_edges(mtm);
    }
    if chosen("ime") {
        ime_fallback_isolated(mtm);
    }
    if chosen("r5") {
        wheel_does_not_downgrade_textkit2(mtm);
    }
    println!("caret report matrix: ok");
}
