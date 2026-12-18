//! A text view clips only when it has to (#5335): a text that is a view of
//! its own (a background, a listener, a `test_id`) draws in a content layer
//! no larger than what it shows, so its layer needs no `masksToBounds`.
//! Each clipping layer is a scissor rectangle of the window server's
//! render pass: a dense table of such cells on a large display made a
//! thousand or more of them, past what the GPU allows in one pass, and the
//! window flashed.
//!
//! Checked: the cells of a table of interactive, colored texts (and of
//! texts beside a view, which makes them views) clip nothing; a text with
//! `overflow: hidden` still clips.
//!
//! `NSH_TEXT_CLIP_BENCH_ONLY=1` measures a 120 × 16 table instead: the
//! clipping layers, the first frame (load to every cell laid out) and
//! scroll steps (the scroll to the next offset applied and committed):
//!
//! ```sh
//! NSH_TEXT_CLIP_BENCH_ONLY=1 cargo test --release -p nsh-platform-macos --test native -- --ignored
//! ```

use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
};
use objc2_quartz_core::{CALayer, CATransaction};

static ROWS: AtomicU32 = AtomicU32::new(0);
static COLUMNS: AtomicU32 = AtomicU32::new(0);
/// The vertical scroll offset the test asks for, in points.
static OFFSET: AtomicU32 = AtomicU32::new(0);

const ROW: f32 = 22.0;
const CELL: f32 = 72.0;

#[component]
fn Table() -> impl IntoElement {
    let (rows, columns) = (ROWS.load(Ordering::SeqCst), COLUMNS.load(Ordering::SeqCst));
    let table = element_ref();
    let at = signal(0u32);
    set_interval(Duration::from_millis(1), move || {
        let want = OFFSET.load(Ordering::SeqCst);
        if want != at.get_untracked() {
            at.set(want);
            table.scroll_to(Point::new(px(0.0), px(want as f32)), false);
        }
    });
    let row = move |r: u32| {
        // A marker view first: the texts beside it are views too.
        let mut line = view()
            .flex_row()
            .h(px(ROW))
            .child(view().w(px(4.0)).h_full().bg(rgb(0x3060c0)));
        for c in 0..columns {
            let cell = text(format!("R{r} C{c} 1234.56"))
                .truncate()
                .w(px(CELL))
                .h(px(ROW))
                .bg(if (r + c).is_multiple_of(2) {
                    rgb(0xf4f4f4)
                } else {
                    rgb(0xffffff)
                })
                .on_press(|| {});
            line = line.child(if r == 0 && c == 0 {
                cell.test_id("first")
            } else {
                cell
            });
        }
        line
    };
    view()
        .size_full()
        .flex_col()
        .child(
            text("clipped title that is longer than its box")
                .test_id("clipped")
                .w(px(40.0))
                .h(px(ROW))
                .whitespace_nowrap()
                .bg(rgb(0xffeecc))
                .overflow_hidden(),
        )
        // The same line without `overflow: hidden`: it shows past its box,
        // as a leaf text's does (CSS `overflow: visible`).
        .child(
            text("visible title that is longer than its box")
                .test_id("overflowing")
                .w(px(40.0))
                .h(px(ROW))
                .whitespace_nowrap()
                .on_press(|| {}),
        )
        .child(
            scroll()
                .test_id("table")
                .element_ref(&table)
                .flex_1()
                .child(view().flex_col().children((0..rows).map(row))),
        )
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

fn sublayers(layer: &CALayer) -> Vec<Retained<CALayer>> {
    // SAFETY: the main thread owns the layer tree.
    unsafe { layer.sublayers() }.map_or_else(Vec::new, |s| s.iter().collect())
}

/// The layers under (and including) `layer` that clip: `masksToBounds`,
/// or a mask; and all of them.
fn clipping(layer: &CALayer) -> (usize, usize) {
    let own = usize::from(layer.masksToBounds() || layer.mask().is_some());
    sublayers(layer)
        .iter()
        .map(|l| clipping(l))
        .fold((own, 1), |(c, n), (cc, nn)| (c + cc, n + nn))
}

fn pump(secs: f64) {
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(secs));
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        pump(0.001);
    }
}

fn thread_cpu() -> Duration {
    // SAFETY: clock_gettime fills the struct it is given.
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    // SAFETY: as above, for this thread's clock.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

struct Shown {
    window: Retained<NSWindow>,
    root: Retained<NSView>,
    _app: std::rc::Rc<platform::AppView>,
}

/// A window of `w` × `h` points showing a `rows` × `columns` table, and
/// the wall and main thread CPU time from the load to its last row's
/// first cell laid out and committed.
fn show(mtm: MainThreadMarker, w: f64, h: f64, rows: u32, columns: u32) -> (Shown, [Duration; 2]) {
    ROWS.store(rows, Ordering::SeqCst);
    COLUMNS.store(columns, Ordering::SeqCst);
    OFFSET.store(0, Ordering::SeqCst);
    // SAFETY: main-thread creation; retained until after close.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(40.0, 40.0), NSSize::new(w, h)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the retained window is closed explicitly.
    unsafe { window.setReleasedWhenClosed(false) };
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (w as i32, h as i32),
            ..Default::default()
        },
    );
    let root = app.view();
    window.setContentView(Some(&root));
    window.orderFront(None);
    let (wall, cpu) = (Instant::now(), thread_cpu());
    app.load(platform::App::Rust(platform::Root::of::<Table>()));
    until("the table is laid out", || {
        find(&root, "first")
            .and_then(|v| v.layer())
            .is_some_and(|l| l.frame().size.width as f32 == CELL)
    });
    CATransaction::flush();
    let first = [wall.elapsed(), thread_cpu() - cpu];
    (
        Shown {
            window,
            root,
            _app: app,
        },
        first,
    )
}

/// The top edge of the table's first cell in its window (points up): it
/// rises as the table scrolls.
fn top(root: &NSView) -> f64 {
    let first = find(root, "first").expect("the first cell");
    // SAFETY: a plain getter of the view tree, on the main thread.
    let parent = unsafe { first.superview() }.expect("the first row");
    let r = parent.convertRect_toView(first.frame(), None);
    r.origin.y + r.size.height
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    let (shown, _) = show(mtm, 640.0, 360.0, 12, 6);
    pump(0.1);
    let table = find(&shown.root, "table").expect("the table");
    let first = find(&table, "first").expect("the first cell");
    let cell = first.layer().expect("a cell's layer");
    assert!(
        !cell.masksToBounds() && cell.mask().is_none(),
        "a text cell that does not clip must not mask its layer (#5335)"
    );
    let (clips, all) = clipping(&table.layer().expect("the table's layer"));
    // The scroll view's own clip, and nothing per cell (there were 72 or
    // more, one a cell, while texts clipped unconditionally).
    assert!(
        clips < 6,
        "a table of 72 interactive text cells has {clips} clipping layers of {all} (#5335)"
    );
    let clipped = find(&shown.root, "clipped").expect("the clipped text");
    let layer = clipped.layer().expect("its layer");
    assert!(
        layer.masksToBounds() || layer.mask().is_some(),
        "a text with overflow: hidden clips"
    );
    let overflowing = find(&shown.root, "overflowing").expect("the overflowing text");
    let layer = overflowing.layer().expect("its layer");
    let content = sublayers(&layer)
        .into_iter()
        .find(|l| l.delegate().is_some())
        .expect("its content layer");
    assert!(
        !layer.masksToBounds() && layer.mask().is_none() && content.bounds().size.width > 40.0,
        "a nowrap text without overflow: hidden shows its line past its box ({:?} wide)",
        content.bounds().size.width
    );
    shown.window.close();
    println!("text_clip: ok ({clips} clipping layers of {all} in a 12 x 6 table)");
}

/// The benchmark (`NSH_TEXT_CLIP_BENCH_ONLY`).
pub(super) fn bench() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    let repeats: usize = std::env::var("NSH_TEXT_CLIP_REPEATS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);
    // Warm up: fonts, classes, the engine's first start.
    let (warm, _) = show(mtm, 640.0, 360.0, 10, 4);
    warm.window.close();
    pump(0.1);
    let (rows, columns) = (120, 16);
    let mut first_wall = Vec::new();
    let mut first_main = Vec::new();
    let mut step_wall = Vec::new();
    let mut step_main = Vec::new();
    let mut counts = (0, 0);
    for _ in 0..repeats {
        let (shown, [wall, main]) = show(mtm, 1200.0, 900.0, rows, columns);
        first_wall.push(ms(wall));
        first_main.push(ms(main));
        pump(0.2);
        counts = clipping(&shown.root.layer().expect("the root's layer"));
        let top0 = top(&shown.root);
        // Scroll steps of 3 rows (to 72 of the 120), each applied and
        // committed.
        for step in 1..=24u32 {
            let want = f64::from(step * 3) * f64::from(ROW);
            let (wall, cpu) = (Instant::now(), thread_cpu());
            OFFSET.store(want as u32, Ordering::SeqCst);
            until("the scroll step", || {
                (top(&shown.root) - top0 - want).abs() < 0.5
            });
            CATransaction::flush();
            step_wall.push(ms(wall.elapsed()));
            step_main.push(ms(thread_cpu() - cpu));
        }
        shown.window.close();
        pump(0.1);
    }
    let median = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let p90 = |v: &Vec<f64>| {
        let mut v = v.clone();
        v.sort_by(f64::total_cmp);
        v[v.len() * 9 / 10]
    };
    println!(
        "text clip bench {rows}x{columns}: clipping layers {} of {} | first frame wall ms median {:.1} {first_wall:.1?}, main cpu ms median {:.1} | scroll step wall ms median {:.2} p90 {:.2}, main cpu ms median {:.2} p90 {:.2} ({} steps)",
        counts.0,
        counts.1,
        median(&mut first_wall),
        median(&mut first_main),
        median(&mut step_wall),
        p90(&step_wall),
        median(&mut step_main),
        p90(&step_main),
        step_wall.len(),
    );
}
