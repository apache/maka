//! The performance monitor ([`crate::AppOptions::fps`], `--fps`): once a
//! second, one `nsh::fps` line of what the surface's frames and commits
//! cost, from its [`PerfMonitor`], in the shape of the other desktop
//! backends' (`examples/gallery/tools/perf.py` reads them all):
//!
//! `fps 120/120 frame 1.21/1.10/2.40/3.90 gap 8.33/8.33/8.40/16.70 over 0%
//! tick 0.10/… drain 0.20/… paint 1.00/… present 6.50/… canvas 0.10/…
//! commits 20 js 0.30/… core 0.50/… items 42 engine 3% cpu 24% mem 92.4 MB
//! heap 85.0 MB objects 640000 nodes 6100 ids 8192 drawn 4% whole 0 gc 2/94.1
//! auto 0/0.0`:
//! frames shown in the second over the display's rate, the main thread's
//! time per shown frame (the ticker's work, batches applied and the tree
//! drawn: presenting is not counted as work), the gaps
//! between shown frames (one refresh while something moves) and the share
//! of frames over one refresh; its phases: `tick` (the compositor-paced
//! ticker: animations, frame callbacks), `drain` (batches applied as they
//! arrived), `paint` (Direct2D drawing the tree, canvases included),
//! `present` (the swap chain's `Present`, which queues the frame) and
//! `canvas` (the canvases' share of `paint`: recording and replaying their
//! drawing, per frame that drew any); the engine's commits with their JS
//! and core time, mount items per commit, the engine thread's busy share,
//! the process' CPU (percent of one core) and working set, and how much of
//! the window the frames drew: the mean share of its pixels per frame and
//! how many frames drew it whole (milliseconds as mean/p50/p95/max).
//!
//! While it measures the ticker runs on every refresh (it closes the
//! frames), as the macOS display link does.
//!
//! On screen, the main window shows a panel at its top right, drawn last
//! in its frames with Direct2D, as Linux and macOS show theirs: the frame
//! rate over the display's rate, two rows of readings and the latest
//! frames' cost as its background ([`FpsMode::Expanded`]), or a pill of the
//! frame rate and CPU ([`FpsMode::Collapsed`]); a click on it switches
//! between the two, `setFpsMode` picks one or hides it
//! ([`FpsMode::Hidden`]: it still measures and logs). It is redrawn twice a
//! second, only its own rectangle; nothing of it runs while the monitor is
//! off.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use nsh_core::FpsMode;
use nsh_engine::perf::{PerfMonitor, PerfSnapshot, ProcessSampler, Stat};
use windows::{
    Win32::Graphics::{
        Direct2D::{
            Common::{
                D2D_RECT_F, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
                D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BUFFER_PRECISION_8BPC_UNORM,
            D2D1_COLOR_INTERPOLATION_MODE_STRAIGHT, D2D1_COLOR_SPACE_SRGB,
            D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_EXTEND_MODE_CLAMP, D2D1_LAYER_OPTIONS1_NONE,
            D2D1_LAYER_PARAMETERS1, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT,
            ID2D1Brush, ID2D1DeviceContext, ID2D1Geometry,
        },
        DirectWrite::{
            DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
            DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL,
            DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteTextFormat,
        },
        Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo},
    },
    core::{HSTRING, Interface},
};
use windows_numerics::{Matrix3x2, Vector2};

use crate::{gfx::Gfx, render::rect_f};

/// How often a line is logged.
const PERIOD: Duration = Duration::from_secs(1);

thread_local! {
    /// Some monitor measures on this (main) thread, and the canvases'
    /// drawing time of the frame being drawn.
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    static CANVAS: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

/// Whether a monitor measures (canvases time their drawing).
pub(crate) fn measuring() -> bool {
    MEASURING.get()
}

/// A canvas drew in `cost` (closed into its frame by [`Fps::painted`]).
pub(crate) fn drew_canvas(cost: Duration) {
    CANVAS.set(CANVAS.get() + cost);
}

/// The phases of shown frames since the last line.
#[derive(Default)]
struct Phases {
    tick: Vec<Duration>,
    drain: Vec<Duration>,
    paint: Vec<Duration>,
    present: Vec<Duration>,
    canvas: Vec<Duration>,
    /// The share of the window each frame drew (1: all of it).
    drawn: Vec<f32>,
}

/// The monitor of one surface.
pub(crate) struct Fps {
    pub(crate) monitor: Arc<PerfMonitor>,
    sampler: RefCell<ProcessSampler>,
    phases: RefCell<Phases>,
    logged: Cell<Instant>,
    /// Where the panel was last drawn (DIPs; `None`: not shown), and when
    /// it was last asked to be drawn again.
    pub(crate) shown: Cell<Option<D2D_RECT_F>>,
    refreshed: Cell<Instant>,
}

impl Fps {
    pub(crate) fn new() -> Fps {
        MEASURING.set(true);
        Fps {
            monitor: Arc::new(PerfMonitor::new()),
            sampler: RefCell::new(ProcessSampler::new()),
            phases: RefCell::default(),
            logged: Cell::new(Instant::now()),
            shown: Cell::new(None),
            refreshed: Cell::new(Instant::now()),
        }
    }

    /// Whether the panel's readings are due to be drawn again ([`REFRESH`]),
    /// sampling the process for them when they are.
    pub(crate) fn refresh_due(&self) -> bool {
        let now = Instant::now();
        if now.duration_since(self.refreshed.get()) < REFRESH {
            return false;
        }
        self.refreshed.set(now);
        self.monitor.set_process(self.sampler.borrow_mut().sample());
        true
    }

    /// The engine's batches were applied in `cost`; `applied`: there were
    /// any.
    pub(crate) fn drained(&self, cost: Duration, applied: bool) {
        self.monitor.record_work(cost, applied);
        if applied {
            self.phases.borrow_mut().drain.push(cost);
        }
    }

    /// The window was drawn in `paint` and shown in `present`; the frame
    /// drew `drawn` of its pixels (1: a whole frame).
    pub(crate) fn painted(&self, paint: Duration, present: Duration, drawn: f32) {
        self.monitor.record_work(paint, true);
        let canvas = CANVAS.take();
        let mut phases = self.phases.borrow_mut();
        phases.paint.push(paint);
        phases.present.push(present);
        phases.drawn.push(drawn);
        if !canvas.is_zero() {
            phases.canvas.push(canvas);
        }
    }

    /// A ticker frame's work took `cost`; `dirty`: it moved something. The
    /// tick closes the frame the work since the previous one belongs to,
    /// and logs a line every second.
    pub(crate) fn ticked(&self, cost: Duration, dirty: bool) {
        self.monitor.record_work(cost, dirty);
        if dirty {
            self.phases.borrow_mut().tick.push(cost);
        }
        let now = Instant::now();
        self.monitor.vsync(now, refresh_period());
        if now.duration_since(self.logged.get()) < PERIOD {
            return;
        }
        self.logged.set(now);
        self.monitor.set_process(self.sampler.borrow_mut().sample());
        let mut phases = self.phases.borrow_mut();
        let stats = [
            stat(&mut phases.tick),
            stat(&mut phases.drain),
            stat(&mut phases.paint),
            stat(&mut phases.present),
            stat(&mut phases.canvas),
        ];
        let drawn = Drawn::of(&mut phases.drawn);
        log::info!(target: nsh_engine::perf::LOG_TARGET, "{}", line(&self.monitor.snapshot(), &stats, drawn));
    }
}

impl Drop for Fps {
    fn drop(&mut self) {
        MEASURING.set(false);
    }
}

/// How often the panel's readings are drawn again: readable, and no
/// frames asked of the app beyond its own rectangle twice a second.
const REFRESH: Duration = Duration::from_millis(500);

/// The panel's size and inner padding (DIPs), its size collapsed (a small
/// pill holding the frame rate and the process' CPU), and its distance from
/// the window's top right, clear of the caption buttons.
const WIDTH: f32 = 288.0;
const HEIGHT: f32 = 96.0;
const PAD: f32 = 10.0;
const COLLAPSED_WIDTH: f32 = 128.0;
const COLLAPSED_HEIGHT: f32 = 24.0;
const MARGIN_TOP: f32 = 54.0;
const MARGIN_END: f32 = 10.0;

/// Where the panel shows in a window `width` DIPs wide, in `mode`
/// (`None`: hidden, or a window too narrow for it).
pub(crate) fn panel_rect(mode: FpsMode, width: f32) -> Option<D2D_RECT_F> {
    let (w, h) = match mode {
        FpsMode::Collapsed => (COLLAPSED_WIDTH, COLLAPSED_HEIGHT),
        FpsMode::Hidden => return None,
        _ => (WIDTH, HEIGHT),
    };
    let left = width - MARGIN_END - w;
    (left >= 0.0).then(|| rect_f(left, MARGIN_TOP, w, h))
}

/// Whether DIP point `(x, y)` falls on `rect`.
pub(crate) fn contains(rect: D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

/// What a click on the panel turns `mode` into: collapsed expands, any
/// other collapses.
pub(crate) fn toggled(mode: FpsMode) -> FpsMode {
    match mode {
        FpsMode::Collapsed => FpsMode::Expanded,
        _ => FpsMode::Collapsed,
    }
}

/// How many frames the curve shows, edge to edge, and how high a frame
/// that takes a whole refresh rises from the bottom: frames within budget
/// stay under the text, slow ones rise into it (three refreshes reach the
/// top).
const CHART_FRAMES: usize = 120;
const BUDGET_RISE: f32 = 14.0;

/// Colors: the panel (dark in either appearance, as diagnostics read
/// best), values bright, labels and units muted.
const PANEL: D2D1_COLOR_F = rgba(0.07, 0.075, 0.085, 0.92);
const VALUE: D2D1_COLOR_F = rgba(0.93, 0.94, 0.95, 1.0);
const MUTED: D2D1_COLOR_F = rgba(0.56, 0.58, 0.62, 1.0);

const fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

/// The two rows of readings under the frame rate, as label / value cells:
/// times in milliseconds (the first row, its unit once at its end), then
/// what the process and the app hold.
fn cells(s: &PerfSnapshot) -> [[(&'static str, String); 4]; 2] {
    let ms = |d: Duration| format!("{:.2}", d.as_secs_f64() * 1e3);
    let none = || "\u{2014}".to_owned();
    let memory = s.memory;
    [
        [
            ("frame", ms(s.frame.mean)),
            ("p95", ms(s.frame.p95)),
            ("js", ms(s.js.mean)),
            ("core", ms(s.layout.mean)),
        ],
        [
            (
                "cpu",
                s.process.cpu.map_or_else(none, |c| format!("{c:.0}%")),
            ),
            ("mem", s.process.memory.map_or_else(none, bytes)),
            ("heap", memory.map_or_else(none, |m| bytes(m.js_heap))),
            ("nodes", memory.map_or_else(none, |m| count(m.nodes))),
        ],
    ]
}

/// A size, short: `85 MB`, `1.2 GB`.
fn bytes(n: u64) -> String {
    if n < 1_000_000_000 {
        format!("{:.0} MB", n as f64 / 1e6)
    } else {
        format!("{:.1} GB", n as f64 / 1e9)
    }
}

/// A count, short: `950`, `12.3k`, `4.1M`.
fn count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// The text formats the panel draws with, made once per thread.
pub(crate) struct Fonts {
    rate: IDWriteTextFormat,
    unit: IDWriteTextFormat,
    label: IDWriteTextFormat,
    value: IDWriteTextFormat,
    pill: IDWriteTextFormat,
    pill_unit: IDWriteTextFormat,
}

fn format(family: &str, size: f32, weight: DWRITE_FONT_WEIGHT) -> Option<IDWriteTextFormat> {
    // SAFETY: plain factory calls with valid strings.
    unsafe {
        let format = crate::gfx::dwrite()
            .CreateTextFormat(
                &HSTRING::from(family),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                &HSTRING::from("en-us"),
            )
            .ok()?;
        let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        Some(format)
    }
}

#[cfg(test)]
impl Fonts {
    pub(crate) fn label(&self) -> IDWriteTextFormat {
        self.label.clone()
    }
}

thread_local! {
    /// [`fonts`], kept from their first use.
    static FONTS: RefCell<Option<Option<Rc<Fonts>>>> = const { RefCell::new(None) };
}

/// Drops this UI thread's fonts of the overlay.
pub(crate) fn clear_thread_cache() {
    let _ = FONTS.try_with(|fonts| fonts.borrow_mut().take());
}

#[cfg(test)]
pub(crate) fn is_cached() -> bool {
    FONTS.with_borrow(Option::is_some)
}

pub(crate) fn fonts() -> Option<Rc<Fonts>> {
    FONTS.with_borrow_mut(|fonts| fonts.get_or_insert_with(make_fonts).clone())
}

fn make_fonts() -> Option<Rc<Fonts>> {
    Some(Rc::new(Fonts {
        rate: format("Segoe UI", 22.0, DWRITE_FONT_WEIGHT_BOLD)?,
        unit: format("Segoe UI", 11.0, DWRITE_FONT_WEIGHT_NORMAL)?,
        label: format("Segoe UI", 9.0, DWRITE_FONT_WEIGHT_NORMAL)?,
        value: format("Consolas", 9.5, DWRITE_FONT_WEIGHT_NORMAL)?,
        pill: format("Segoe UI", 13.0, DWRITE_FONT_WEIGHT_BOLD)?,
        pill_unit: format("Segoe UI", 9.0, DWRITE_FONT_WEIGHT_NORMAL)?,
    }))
}

/// The advance and baseline (from the top) of `s` in `format`.
fn measure(s: &[u16], format: &IDWriteTextFormat) -> (f32, f32) {
    // SAFETY: plain DirectWrite calls with local values.
    unsafe {
        let Ok(layout) = crate::gfx::dwrite().CreateTextLayout(s, format, 1000.0, 100.0) else {
            return (0.0, 0.0);
        };
        let mut m = DWRITE_TEXT_METRICS::default();
        let width = match layout.GetMetrics(&mut m) {
            Ok(()) => m.widthIncludingTrailingWhitespace,
            Err(_) => 0.0,
        };
        let mut lines = [Default::default()];
        let mut n = 0;
        let _ = layout.GetLineMetrics(Some(&mut lines), &mut n);
        (width, lines[0].baseline)
    }
}

/// Draws `s` in `format` with its baseline at `y`, starting at `x`, or
/// ending there when `end`; returns its advance.
fn text(
    dc: &ID2D1DeviceContext,
    format: &IDWriteTextFormat,
    brush: &ID2D1Brush,
    x: f32,
    y: f32,
    s: &str,
    end: bool,
) -> f32 {
    let wide: Vec<u16> = s.encode_utf16().collect();
    let (advance, baseline) = measure(&wide, format);
    let left = if end { x - advance } else { x };
    // SAFETY: drawing between the frame's BeginDraw and EndDraw.
    unsafe {
        dc.DrawText(
            &wide,
            format,
            &rect_f(left, y - baseline, advance + 2.0, 100.0),
            brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
    advance
}

/// Draws the panel of `fps` in `mode` at the top right of a window
/// `width` DIPs wide, last in its frame (identity transform, DIPs), and
/// records where ([`Fps::shown`]).
pub(crate) fn draw(gfx: &Gfx, fps: &Fps, mode: FpsMode, width: f32) {
    let Some(rect) = panel_rect(mode, width) else {
        fps.shown.set(None);
        return;
    };
    fps.shown.set(Some(rect));
    let Some(fonts) = fonts() else {
        return;
    };
    let s = fps.monitor.snapshot();
    let _ = paint(gfx, &fonts, rect, &s, mode == FpsMode::Collapsed);
}

fn paint(
    gfx: &Gfx,
    fonts: &Fonts,
    rect: D2D_RECT_F,
    s: &PerfSnapshot,
    collapsed: bool,
) -> windows::core::Result<()> {
    let dc = &gfx.dc;
    let (x0, y0) = (rect.left, rect.top);
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    // SAFETY: drawing between the frame's BeginDraw and EndDraw; every
    // layer pushed is popped.
    unsafe {
        let panel = dc.CreateSolidColorBrush(&PANEL, None)?;
        let value: ID2D1Brush = dc.CreateSolidColorBrush(&VALUE, None)?.cast()?;
        let muted: ID2D1Brush = dc.CreateSolidColorBrush(&MUTED, None)?.cast()?;
        let shape = D2D1_ROUNDED_RECT {
            rect,
            radiusX: if collapsed { height / 2.0 } else { 10.0 },
            radiusY: if collapsed { height / 2.0 } else { 10.0 },
        };
        if collapsed {
            dc.FillRoundedRectangle(&shape, &panel);
            // The frame rate and the process' CPU, centered on the pill:
            // each figure bright, its unit muted after it.
            let cpu = s
                .process
                .cpu
                .map_or_else(|| "\u{2014}".to_owned(), |c| format!("{c:.0}%"));
            let pairs = [(format!("{:.0}", s.fps), "fps"), (cpu, "cpu")];
            let (unit_gap, pair_gap) = (3.0, 10.0);
            let widths: Vec<(f32, f32)> = pairs
                .iter()
                .map(|(v, u)| {
                    let v: Vec<u16> = v.encode_utf16().collect();
                    let u: Vec<u16> = u.encode_utf16().collect();
                    (measure(&v, &fonts.pill).0, measure(&u, &fonts.pill_unit).0)
                })
                .collect();
            let total: f32 = widths.iter().map(|(v, u)| v + unit_gap + u).sum::<f32>()
                + pair_gap * (pairs.len() - 1) as f32;
            let mut x = x0 + ((width - total) / 2.0).max(0.0).round();
            let baseline = y0 + (height / 2.0 + 4.5).round();
            for ((v, u), (advance, unit_advance)) in pairs.iter().zip(widths) {
                text(dc, &fonts.pill, &value, x, baseline, v, false);
                text(
                    dc,
                    &fonts.pill_unit,
                    &muted,
                    x + advance + unit_gap,
                    baseline,
                    u,
                    false,
                );
                x += advance + unit_gap + unit_advance + pair_gap;
            }
            return Ok(());
        }
        // The background and the frame-cost curve, clipped to the panel.
        let mask: ID2D1Geometry = gfx.factory.CreateRoundedRectangleGeometry(&shape)?.cast()?;
        let mut params = D2D1_LAYER_PARAMETERS1 {
            contentBounds: rect,
            geometricMask: std::mem::ManuallyDrop::new(Some(mask)),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity: 1.0,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
        };
        dc.PushLayer(&params, None);
        std::mem::ManuallyDrop::drop(&mut params.geometricMask);
        dc.FillRectangle(&rect, &panel);
        let curved = curve(gfx, rect, s);
        dc.PopLayer();
        curved?;

        let right = rect.right - PAD;
        // The frame rate, then the display's rate at the right.
        let base = y0 + 32.0;
        let advance = text(
            dc,
            &fonts.rate,
            &value,
            x0 + PAD,
            base,
            &format!("{:.0}", s.fps),
            false,
        );
        text(
            dc,
            &fonts.unit,
            &muted,
            x0 + PAD + advance + 4.0,
            base,
            "fps",
            false,
        );
        let rate = s
            .refresh_rate
            .map_or_else(|| "\u{2014} Hz".to_owned(), |r| format!("{r:.0} Hz"));
        text(dc, &fonts.unit, &muted, right, base, &rate, true);

        // Readings on a shared four-column grid: label at a cell's start,
        // value right-aligned at its end; the first row's unit after it.
        let unit = 14.0;
        let column = (width - 2.0 * PAD - unit) / 4.0;
        for (row, cells) in cells(s).iter().enumerate() {
            let y = y0 + 52.0 + row as f32 * 16.0;
            for (i, (label, v)) in cells.iter().enumerate() {
                let x = x0 + PAD + i as f32 * column;
                text(dc, &fonts.label, &muted, x, y, label, false);
                text(dc, &fonts.value, &value, x + column - 4.0, y, v, true);
            }
            if row == 0 {
                text(dc, &fonts.label, &muted, right, y, "ms", true);
            }
        }
    }
    Ok(())
}

/// How far a frame of `ms` rises from the panel's bottom: within the budget
/// up to [`BUDGET_RISE`], beyond it towards the top, reached at three
/// refreshes.
fn rise(ms: f32, budget: f32, height: f32) -> f32 {
    if ms <= budget {
        BUDGET_RISE * ms / budget
    } else {
        let over = (ms - budget) / (2.0 * budget);
        (BUDGET_RISE + (height - BUDGET_RISE) * over).min(height - 4.0)
    }
}

/// The curve's points in `rect`: the latest frames' cost, newest at the
/// right edge.
fn points(rect: D2D_RECT_F, s: &PerfSnapshot) -> Vec<(f32, f32)> {
    let count = s.frames.len().min(CHART_FRAMES);
    if count < 2 {
        return Vec::new();
    }
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    let budget = 1000.0 / s.refresh_rate.unwrap_or(60.0).max(1.0);
    let step = width / (CHART_FRAMES - 1) as f32;
    s.frames[s.frames.len() - count..]
        .iter()
        .enumerate()
        .map(|(i, frame)| {
            let ms = frame.as_secs_f32() * 1e3;
            let x = rect.right - (count - 1 - i) as f32 * step;
            (x, rect.bottom - rise(ms, budget, height))
        })
        .collect()
}

/// The latest frames' cost as a line with a soft fill under it, the
/// panel's background layer: green within the budget, amber above it.
fn curve(gfx: &Gfx, rect: D2D_RECT_F, s: &PerfSnapshot) -> windows::core::Result<()> {
    let points = points(rect, s);
    let Some((&first, rest)) = points.split_first() else {
        return Ok(());
    };
    let dc = &gfx.dc;
    let edge = rect.bottom - BUDGET_RISE;
    let at = |(x, y): (f32, f32)| Vector2 { X: x, Y: y };
    // SAFETY: drawing between the frame's BeginDraw and EndDraw; each sink
    // is closed before its geometry is drawn.
    unsafe {
        let brush =
            |below: D2D1_COLOR_F, above: D2D1_COLOR_F| -> windows::core::Result<ID2D1Brush> {
                let stops = [
                    D2D1_GRADIENT_STOP {
                        position: 0.0,
                        color: below,
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.0,
                        color: above,
                    },
                ];
                let collection = dc.CreateGradientStopCollection(
                    &stops,
                    D2D1_COLOR_SPACE_SRGB,
                    D2D1_COLOR_SPACE_SRGB,
                    D2D1_BUFFER_PRECISION_8BPC_UNORM,
                    D2D1_EXTEND_MODE_CLAMP,
                    D2D1_COLOR_INTERPOLATION_MODE_STRAIGHT,
                )?;
                dc.CreateLinearGradientBrush(
                    &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: Vector2 {
                            X: 0.0,
                            Y: edge + 1.0,
                        },
                        endPoint: Vector2 {
                            X: 0.0,
                            Y: edge - 5.0,
                        },
                    },
                    None,
                    &collection,
                )?
                .cast()
            };
        let green = |a| rgba(0.42, 0.80, 0.58, a);
        let amber = |a| rgba(0.98, 0.72, 0.28, a);
        let fill = gfx.factory.CreatePathGeometry()?;
        let sink = fill.Open()?;
        sink.BeginFigure(at((first.0, rect.bottom)), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(at(first));
        for &p in rest {
            sink.AddLine(at(p));
        }
        sink.AddLine(at((rect.right, rect.bottom)));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        dc.FillGeometry(&fill, &brush(green(0.16), amber(0.22))?, None);
        let line = gfx.factory.CreatePathGeometry()?;
        let sink = line.Open()?;
        sink.BeginFigure(at(first), D2D1_FIGURE_BEGIN_HOLLOW);
        for &p in rest {
            sink.AddLine(at(p));
        }
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()?;
        dc.DrawGeometry(&line, &brush(green(0.7), amber(0.7))?, 1.25, None);
    }
    Ok(())
}

/// The compositor's refresh period (zero when it is not known).
fn refresh_period() -> Duration {
    thread_local! {
        static PERIOD: Cell<Option<Duration>> = const { Cell::new(None) };
    }
    if let Some(period) = PERIOD.get() {
        return period;
    }
    let mut info = DWM_TIMING_INFO {
        cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    // SAFETY: a plain query into a buffer of the size `cbSize` names.
    let period = unsafe { DwmGetCompositionTimingInfo(Default::default(), &mut info) }
        .ok()
        .filter(|_| info.rateRefresh.uiNumerator > 0 && info.rateRefresh.uiDenominator > 0)
        .map_or(Duration::ZERO, |_| {
            Duration::from_secs_f64(
                f64::from(info.rateRefresh.uiDenominator) / f64::from(info.rateRefresh.uiNumerator),
            )
        });
    if !period.is_zero() {
        PERIOD.set(Some(period));
    }
    period
}

/// One second's line (see the module documentation).
fn line(s: &PerfSnapshot, phases: &[Stat; 5], drawn: Drawn) -> String {
    let process = &s.process;
    format!(
        "fps {:.0}/{:.0} frame {} gap {} over {:.0}% tick {} drain {} paint {} present {} canvas {} \
         commits {:.0} js {} core {} items {:.0} engine {:.0}% cpu {} mem {} {} drawn {:.0}% whole {} gc {}/{:.1} auto {}/{:.1}",
        s.fps,
        s.refresh_rate.unwrap_or(0.0),
        ms(&s.frame),
        ms(&s.frame_interval),
        s.dropped * 100.0,
        ms(&phases[0]),
        ms(&phases[1]),
        ms(&phases[2]),
        ms(&phases[3]),
        ms(&phases[4]),
        s.commits,
        ms(&s.js),
        ms(&s.layout),
        s.items,
        s.engine_busy,
        process.cpu.map_or("-".into(), |c| format!("{c:.0}%")),
        process
            .memory
            .map_or("-".into(), |m| format!("{:.1} MB", m as f64 / 1e6)),
        nsh_engine::perf::memory_fields(s.memory.as_ref()),
        drawn.mean * 100.0,
        drawn.whole,
        s.gc.count,
        s.gc.longest.as_secs_f64() * 1e3,
        s.gc.auto,
        s.gc.auto_longest.as_secs_f64() * 1e3,
    )
}

/// How much of the window the second's frames drew: the mean share per
/// frame and how many were whole frames. A small change that makes whole
/// frames (an effect or hosted item that widens the damage to everything)
/// shows here before it shows as a GPU's load.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Drawn {
    mean: f32,
    whole: usize,
}

impl Drawn {
    /// Of `shares` (one per frame), which it empties.
    fn of(shares: &mut Vec<f32>) -> Drawn {
        if shares.is_empty() {
            return Drawn::default();
        }
        let mean = shares.iter().sum::<f32>() / shares.len() as f32;
        let whole = shares.iter().filter(|&&s| s >= 1.0).count();
        shares.clear();
        Drawn { mean, whole }
    }
}

/// The distribution of `samples`, which it empties.
fn stat(samples: &mut Vec<Duration>) -> Stat {
    let mut stat = Stat::default();
    if samples.is_empty() {
        return stat;
    }
    samples.sort_unstable();
    let n = samples.len();
    stat.mean = samples.iter().sum::<Duration>() / n as u32;
    stat.p50 = samples[n / 2];
    stat.p95 = samples[(n * 95 / 100).min(n - 1)];
    stat.max = samples[n - 1];
    samples.clear();
    stat
}

/// `mean/p50/p95/max` in milliseconds.
fn ms(stat: &Stat) -> String {
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    format!(
        "{:.2}/{:.2}/{:.2}/{:.2}",
        ms(stat.mean),
        ms(stat.p50),
        ms(stat.p95),
        ms(stat.max)
    )
}

#[cfg(test)]
mod tests {
    use nsh_core::FpsMode;

    use super::{
        COLLAPSED_HEIGHT, COLLAPSED_WIDTH, Drawn, HEIGHT, MARGIN_END, MARGIN_TOP, WIDTH, contains,
        panel_rect, toggled,
    };

    #[test]
    fn the_panel_sits_at_the_top_right_in_its_mode() {
        let rect = panel_rect(FpsMode::Expanded, 800.0).unwrap();
        assert_eq!(rect.right, 800.0 - MARGIN_END);
        assert_eq!(
            (rect.right - rect.left, rect.bottom - rect.top),
            (WIDTH, HEIGHT)
        );
        assert_eq!(rect.top, MARGIN_TOP);
        let pill = panel_rect(FpsMode::Collapsed, 800.0).unwrap();
        assert_eq!(pill.right, rect.right);
        assert_eq!(
            (pill.right - pill.left, pill.bottom - pill.top),
            (COLLAPSED_WIDTH, COLLAPSED_HEIGHT)
        );
        assert!(panel_rect(FpsMode::Hidden, 800.0).is_none());
        // A window too narrow for it shows none.
        assert!(panel_rect(FpsMode::Expanded, 200.0).is_none());
        assert!(contains(rect, rect.left + 1.0, rect.top + 1.0));
        assert!(!contains(rect, rect.left - 1.0, rect.top + 1.0));
    }

    #[test]
    fn a_click_switches_between_the_panel_and_the_pill() {
        assert_eq!(toggled(FpsMode::Expanded), FpsMode::Collapsed);
        assert_eq!(toggled(FpsMode::Collapsed), FpsMode::Expanded);
    }

    #[test]
    fn drawn_is_the_mean_share_and_the_whole_frames() {
        let mut shares = vec![0.02, 1.0, 0.06, 1.0];
        let drawn = Drawn::of(&mut shares);
        assert!((drawn.mean - 0.52).abs() < 1e-6, "{drawn:?}");
        assert_eq!(drawn.whole, 2);
        assert!(shares.is_empty(), "the second's frames are taken");
        assert_eq!(Drawn::of(&mut shares), Drawn::default());
    }
}
