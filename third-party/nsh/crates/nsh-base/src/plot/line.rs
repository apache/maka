//! `Line`: a series drawn as a line through its points.

use std::sync::Arc;

use nsh_core::{
    SvgPaint,
    element::{RowAccessor, RowText, Rows, Style},
    prelude::*,
};

use super::{
    PlotContext, STROKE_ROOM, ValueScale, layer, mark_canvas,
    series::{self, HoverDot, Series},
};

/// How a [`Line`] or an [`Area`](super::Area) connects its points
/// (`gpui-base`'s `Curve`, d3's curve factories).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum Curve {
    /// A smooth curve through every point (`gpui-base`'s default: cubic
    /// Bézier segments through the neighbours' tangents).
    #[default]
    Natural,
    /// Straight segments between points (`d3.curveLinear`).
    Linear,
    /// A step that holds each value until the next point
    /// (`d3.curveStepAfter`).
    StepAfter,
}

/// A piece of an [`Edge`], to its end.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Seg {
    Line(Point<Points>),
    Cubic(Point<Points>, Point<Points>, Point<Points>),
}

impl Seg {
    fn end(self) -> Point<Points> {
        match self {
            Seg::Line(to) | Seg::Cubic(_, _, to) => to,
        }
    }

    /// Records it (the path at its start).
    fn record(self, p: Painter) -> Painter {
        match self {
            Seg::Line(to) => p.line_to(to.x, to.y),
            Seg::Cubic(c1, c2, to) => p.bezier_curve_to(c1, c2, to),
        }
    }

    /// Records it the other way, back to `from` (the path at its end).
    fn record_back(self, p: Painter, from: Point<Points>) -> Painter {
        match self {
            Seg::Line(_) => p.line_to(from.x, from.y),
            Seg::Cubic(c1, c2, _) => p.bezier_curve_to(c2, c1, from),
        }
    }

    /// Its points, its controls included.
    fn points(self) -> impl Iterator<Item = Point<Points>> {
        let (all, len) = match self {
            Seg::Line(to) => ([to, to, to], 1),
            Seg::Cubic(c1, c2, to) => ([c1, c2, to], 3),
        };
        all.into_iter().take(len)
    }
}

/// The pieces from `points[a]` to `points[b]` as `curve` connects them:
/// straight (a step for `StepAfter`) when `joined` (two points `reduce`
/// kept in one column), else the curve's (`b` then follows `a` in the
/// series).
fn piece(
    points: &[Point<Points>],
    a: usize,
    b: usize,
    joined: bool,
    curve: Curve,
) -> ([Seg; 2], usize) {
    let (p1, p2) = (points[a], points[b]);
    match curve {
        Curve::Linear => ([Seg::Line(p2); 2], 1),
        Curve::StepAfter => ([Seg::Line(point(p2.x, p1.y)), Seg::Line(p2)], 2),
        Curve::Natural if joined => ([Seg::Line(p2); 2], 1),
        // Each segment a cubic through its neighbours' tangents, the end
        // points their own neighbours (`gpui-base`'s `Curve::Natural`).
        Curve::Natural => {
            let n = points.len();
            let p0 = points[a.saturating_sub(1)];
            let p3 = points[(b + 1).min(n - 1)];
            let c1 = point(p1.x + (p2.x - p0.x) / 6.0, p1.y + (p2.y - p0.y) / 6.0);
            let c2 = point(p2.x - (p3.x - p1.x) / 6.0, p2.y - (p3.y - p1.y) / 6.0);
            ([Seg::Cubic(c1, c2, p2); 2], 1)
        }
    }
}

/// The path a [`Line`] strokes, or an [`Area`](super::Area) fills along,
/// through a series' points as its curve connects them, only as fine as
/// the screen shows it ([`edges`]). A series drawn whole holds only its
/// points and records them as it always has.
#[derive(Debug, Clone, Default)]
pub(super) struct Edge {
    /// The series' points.
    points: Arc<[Point<Points>]>,
    curve: Curve,
    /// What a dense series draws instead: the pieces through the points it
    /// keeps.
    reduced: Option<Arc<Reduced>>,
}

/// The pieces of a reduced [`Edge`] and their highest and lowest y, their
/// controls included.
#[derive(Debug)]
struct Reduced {
    segs: Box<[Seg]>,
    extent: [f32; 2],
}

/// The same points, curve and pieces: what draws it would record the same.
impl PartialEq for Edge {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.points, &other.points)
            && self.curve == other.curve
            && match (&self.reduced, &other.reduced) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (a, b) => a.is_none() && b.is_none(),
            }
    }
}

impl Edge {
    /// Where it starts (`None`: an edge of no points).
    pub(super) fn start(&self) -> Option<Point<Points>> {
        self.points.first().copied()
    }

    /// Where it ends (a dense series keeps its last point).
    pub(super) fn end(&self) -> Option<Point<Points>> {
        self.points.last().copied()
    }

    /// It has no points.
    pub(super) fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// The points it goes through, controls left out.
    pub(super) fn vertices(&self) -> impl Iterator<Item = Point<Points>> + '_ {
        let (points, segs): (&[Point<Points>], &[Seg]) = match &self.reduced {
            None => (&self.points, &[]),
            Some(r) => (&self.points[..1], &r.segs),
        };
        points.iter().copied().chain(segs.iter().map(|s| s.end()))
    }

    /// Records it (the path already at its start).
    pub(super) fn trace(&self, mut p: Painter) -> Painter {
        let Some(reduced) = &self.reduced else {
            return trace(p, &self.points, self.curve);
        };
        for &seg in reduced.segs.iter() {
            p = seg.record(p);
        }
        p
    }

    /// Records it the other way, from its end (already moved or lined to)
    /// back to its start, so the bottom edge of a band follows the same
    /// curve as its top edge (d3's area traces its `y0` line in reverse with
    /// the area's curve).
    pub(super) fn trace_back(&self, mut p: Painter) -> Painter {
        let Some(reduced) = &self.reduced else {
            return trace_back(p, &self.points, self.curve);
        };
        let segs = &reduced.segs;
        for (i, seg) in segs.iter().enumerate().rev() {
            let from = match i {
                0 => self.points[0],
                _ => segs[i - 1].end(),
            };
            p = seg.record_back(p, from);
        }
        p
    }

    /// How far it reaches past the plot's top and bottom edges (`height`
    /// apart): a smooth curve swings past its highest and lowest points,
    /// never past its control points.
    pub(super) fn reach(&self, height: f32) -> f32 {
        match &self.reduced {
            Some(r) => 0.0_f32.max(-r.extent[0]).max(r.extent[1] - height),
            None => reach(&self.points, self.curve, height),
        }
    }
}

/// Records the path through `points` (already moved to the first one) as
/// `curve` connects them.
fn trace(mut p: Painter, points: &[Point<Points>], curve: Curve) -> Painter {
    let n = points.len();
    match curve {
        Curve::Linear => {
            for q in &points[1..] {
                p = p.line_to(q.x, q.y);
            }
        }
        Curve::StepAfter => {
            for w in points.windows(2) {
                p = p.line_to(w[1].x, w[0].y).line_to(w[1].x, w[1].y);
            }
        }
        // Each segment a cubic through its neighbours' tangents, the end
        // points their own neighbours (`gpui-base`'s `Curve::Natural`).
        Curve::Natural => {
            for i in 0..n - 1 {
                let p0 = points[i.saturating_sub(1)];
                let (p1, p2) = (points[i], points[i + 1]);
                let p3 = points[(i + 2).min(n - 1)];
                let c1 = point(p1.x + (p2.x - p0.x) / 6.0, p1.y + (p2.y - p0.y) / 6.0);
                let c2 = point(p2.x - (p3.x - p1.x) / 6.0, p2.y - (p3.y - p1.y) / 6.0);
                p = p.bezier_curve_to(c1, c2, p2);
            }
        }
    }
    p
}

/// Records the path [`trace`] records through `points`, the other way:
/// from the last point (already moved or lined to) back to the first.
fn trace_back(mut p: Painter, points: &[Point<Points>], curve: Curve) -> Painter {
    let n = points.len();
    match curve {
        Curve::Linear => {
            for q in points[..n - 1].iter().rev() {
                p = p.line_to(q.x, q.y);
            }
        }
        Curve::StepAfter => {
            for w in points.windows(2).rev() {
                p = p.line_to(w[1].x, w[0].y).line_to(w[0].x, w[0].y);
            }
        }
        // `trace`'s cubics, each from its end to its start: the same
        // control points, in the other order.
        Curve::Natural => {
            for i in (0..n - 1).rev() {
                let p0 = points[i.saturating_sub(1)];
                let (p1, p2) = (points[i], points[i + 1]);
                let p3 = points[(i + 2).min(n - 1)];
                let c1 = point(p1.x + (p2.x - p0.x) / 6.0, p1.y + (p2.y - p0.y) / 6.0);
                let c2 = point(p2.x - (p3.x - p1.x) / 6.0, p2.y - (p3.y - p1.y) / 6.0);
                p = p.bezier_curve_to(c2, c1, p1);
            }
        }
    }
    p
}

/// How far what [`trace`] records through `points` reaches past the
/// plot's top and bottom edges (`height` apart).
fn reach(points: &[Point<Points>], curve: Curve, height: f32) -> f32 {
    let mut over = 0.0_f32;
    let mut take = |y: f32| over = over.max(-y).max(y - height);
    for q in points {
        take(q.y.0);
    }
    if curve == Curve::Natural {
        let n = points.len();
        for i in 0..n.saturating_sub(1) {
            let p0 = points[i.saturating_sub(1)];
            let (p1, p2) = (points[i], points[i + 1]);
            let p3 = points[(i + 2).min(n - 1)];
            take(p1.y.0 + (p2.y.0 - p0.y.0) / 6.0);
            take(p2.y.0 - (p3.y.0 - p1.y.0) / 6.0);
        }
    }
    over
}

/// The edges of a series: its line, and a band's bottom edge (empty
/// without one).
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Edges {
    pub(super) top: Edge,
    pub(super) bottom: Edge,
}

/// The edges through `points` and a band's `lows` (one under each point,
/// or none) as `curve` connects them, on a screen of `columns` device
/// columns per point.
///
/// A series of more points than the columns it spans would keep keeps, of
/// the points in each column, the first, the last and the highest and
/// lowest of either edge, in order: the straight lines through them cover
/// the same pixels as the lines through all of them, and a smooth curve
/// inside one column cannot be told from them. Between columns each piece
/// is the series' own. A sparser series, or one that would keep most of
/// its points, draws them all, exactly as before. The points themselves
/// stay whole for what reads them (the hover, the dots).
pub(super) fn edges(
    points: &Arc<[Point<Points>]>,
    lows: &Arc<[Point<Points>]>,
    curve: Curve,
    columns: f32,
) -> Edges {
    let kept = reduce(points, lows, columns).filter(|kept| kept.len() * 4 < points.len() * 3);
    let edge = |points: &Arc<[Point<Points>]>| Edge {
        points: points.clone(),
        curve,
        reduced: kept
            .as_deref()
            .filter(|_| !points.is_empty())
            .map(|kept| Arc::new(reduced(points, kept, curve))),
    };
    Edges {
        top: edge(points),
        bottom: edge(lows),
    }
}

/// A point `reduce` keeps: its index, and whether it shares the column of
/// the point kept before it.
type Kept = (u32, bool);

/// The points of `points` (and of `lows`, at the same indices) that draw
/// the same pixels at `columns` device columns per point; `None`: all of
/// them, the series no denser than its columns, or not in order along x.
fn reduce(points: &[Point<Points>], lows: &[Point<Points>], columns: f32) -> Option<Vec<Kept>> {
    let n = points.len();
    if n < 3 || !(columns.is_finite() && columns > 0.0) || u32::try_from(n).is_err() {
        return None;
    }
    let column = |q: Point<Points>| (q.x.0 * columns).floor();
    let span = (column(points[n - 1]) - column(points[0])).abs() + 1.0;
    // The first, the last, and the highest and lowest of each edge: a
    // series of no more points than its columns would keep stays exact.
    let cap = if lows.is_empty() { 4 } else { 6 };
    if n as f32 <= span * cap as f32 {
        return None;
    }
    // A column's points are one run only while x goes one way.
    let rising = points[n - 1].x >= points[0].x;
    if !points.windows(2).all(|w| match rising {
        true => w[0].x <= w[1].x,
        false => w[0].x >= w[1].x,
    }) {
        return None;
    }
    let mut kept = Vec::with_capacity((span as usize * cap).min(n));
    let mut start = 0;
    while start < n {
        let at = column(points[start]);
        let mut end = start;
        while end + 1 < n && column(points[end + 1]) == at {
            end += 1;
        }
        // A run no longer than what it would keep keeps all of it.
        if end - start < cap {
            kept.extend((start..=end).map(|i| (i as u32, i > start)));
            start = end + 1;
            continue;
        }
        let mut picks = [start, end, start, start, start, start];
        let mut len = 2;
        for ys in [points, lows] {
            if ys.is_empty() {
                continue;
            }
            let (mut low, mut high) = (start, start);
            for i in start + 1..=end {
                if ys[i].y < ys[low].y {
                    low = i;
                }
                if ys[i].y > ys[high].y {
                    high = i;
                }
            }
            picks[len] = low;
            picks[len + 1] = high;
            len += 2;
        }
        let picks = &mut picks[..len];
        picks.sort_unstable();
        let mut last = None;
        for &i in picks.iter() {
            if last != Some(i) {
                kept.push((i as u32, last.is_some()));
                last = Some(i);
            }
        }
        start = end + 1;
    }
    Some(kept)
}

/// The pieces through the points of `points` that `reduce` kept.
fn reduced(points: &[Point<Points>], kept: &[Kept], curve: Curve) -> Reduced {
    let mut segs = Vec::with_capacity(kept.len() * 2);
    for w in kept.windows(2) {
        let (pieces, len) = piece(points, w[0].0 as usize, w[1].0 as usize, w[1].1, curve);
        segs.extend_from_slice(&pieces[..len]);
    }
    let mut extent = [f32::INFINITY, f32::NEG_INFINITY];
    let first = points[kept[0].0 as usize];
    for q in std::iter::once(first).chain(segs.iter().flat_map(|s| s.points())) {
        extent = [extent[0].min(q.y.0), extent[1].max(q.y.0)];
    }
    Reduced {
        segs: segs.into(),
        extent,
    }
}

/// The props of [`Line`].
#[derive(Debug, Clone, PartialEq, Props)]
#[props(generic)]
pub struct LineProps {
    /// Rows of its own (`gpui-base`'s `data`), for a series whose rows are
    /// not the plot's (other x values); the plot's rows without.
    pub data: Prop<Option<Rows>>,
    /// What places its own rows along the plot's x axis (`gpui-base`'s
    /// `x`); a row's index without. The plot's `x` places the plot's rows.
    pub x: Prop<Option<RowAccessor>>,
    /// What it draws (`gpui-base`'s `y`): a field name, or a function of the
    /// row and its index; the plot's `y` without.
    pub y: Prop<Option<RowAccessor>>,
    /// The y scale its values go along: `"y"` (the default, the plot's
    /// `yScale`) or `"y2"` (its second one, `y2Scale`: a dual-axis chart's
    /// right-hand scale).
    #[prop(default)]
    pub scale: Prop<ValueScale>,
    /// How it connects its points: `"natural"` (the default, a smooth
    /// curve, as `gpui-base`'s), `"linear"` or `"stepAfter"`.
    #[prop(default)]
    pub curve: Prop<Curve>,
    /// A dot on every point (`gpui-base`'s `dot`): the `dot` part.
    #[prop(default)]
    pub dot: Prop<bool>,
    /// The Tailwind classes of its dots (`gpui-base`'s `dot_size`,
    /// `dot_fill`, `dot_stroke`): a view centered on each point, its size,
    /// background and border the app's.
    pub dot_class: Prop<Option<SharedString>>,
    /// The style of its dots, over `dotClass`.
    #[prop(default)]
    pub dot_style: Prop<Style>,
    /// The Tailwind classes of its hover dot, the `hoverDot` part: the
    /// dot the plot shows on its point at the row under the pointer
    /// (`TooltipState::dots`, which `gpui-component` fills with each
    /// series' color, as `gpui-base`'s `Line::dot_fill` / `dot_stroke`
    /// paint a line's own dots, `shape/line.rs:103-114`), its size,
    /// background and border the app's; the plot's `dotClass` where none
    /// is set. `hidden` shows none.
    pub hover_dot_class: Prop<Option<SharedString>>,
    /// The style of its hover dot, over `hoverDotClass`; the plot's
    /// `dotStyle` where none is set.
    #[prop(default)]
    pub hover_dot_style: Prop<Style>,
    /// The category of its rows, which the plot's `colorScale` gives a
    /// color (d3's `scaleOrdinal` of a field): a field name (its text, a
    /// number as JS writes it) or a function of the row and its index. A
    /// line is one series: its first row with a category gives the color,
    /// so a line of rows of its own (`data`) takes their category's. That
    /// color is its `stroke` where nothing sets one, in place of
    /// `currentColor`, so the app's `stroke-*` classes and `stroke` style
    /// win.
    pub color: Prop<Option<RowText>>,
}

/// A series of a [`Plot`](super::Plot) drawn as a line through its points
/// (`gpui-base`'s `Line`): one point per row with a value, placed by the
/// plot's scales, the rows without one skipped (as `gpui-base` skips
/// them), a smooth curve unless `curve` says otherwise. It strokes with its
/// paint properties (`stroke-*` classes, `strokeWidth`, `strokeDasharray`;
/// inherited from the plot as CSS inherits them), `currentColor` where none
/// is set (with `color`, its category's color of the plot's `colorScale`
/// instead), and with `dot` shows a dot the app styles on every point. Its
/// values count in the y scale's domain when the plot has none, and it has
/// a hover dot when it or the plot styles one (`hoverDotClass`, the plot's
/// `dotClass`). It draws in with the plot's appear.
#[component]
pub fn Line(props: LineProps, _cx: Scope<NoEvent>) -> impl IntoElement {
    let plot = PlotContext::of("Line");
    let curve = props.curve;
    let hover_dot = HoverDot {
        class: props.hover_dot_class,
        style: props.hover_dot_style,
    };
    let series = plot.map(|plot| {
        let series = Series::new(plot, props.data, props.x, props.y, props.scale, || None);
        series.join(plot, || None, hover_dot);
        series
    });
    let edges = series.map(|series| series.edges(curve));
    let (dot, dot_class, dot_style) = (props.dot, props.dot_class, props.dot_style);
    let (data, color) = (props.data, props.color);
    let colors = plot.map(|plot| {
        series::colors(
            plot,
            move || data.get().unwrap_or_else(|| plot.rows.get()),
            color,
        )
    });
    layer()
        .child(mark_canvas(
            plot,
            move || {
                let (Some(plot), Some(edges)) = (plot, edges) else {
                    return STROKE_ROOM;
                };
                let height = plot.size.get().height.0;
                STROKE_ROOM + edges.with(|e| e.top.reach(height)).ceil()
            },
            move |p, bleed| {
                let p = p
                    .stroke_style_from_view(series::paint_of(
                        colors.and_then(series::first_color),
                        SvgPaint::CurrentColor,
                    ))
                    .line_width_from_view()
                    .line_dash_from_view();
                let (Some(plot), Some(series), Some(edges)) = (plot, series, edges) else {
                    return p;
                };
                let top = edges.with(|e| e.top.clone());
                let Some(first) = top.start() else {
                    return p;
                };
                let p = plot.clip(p, bleed).begin_path();
                plot.traced(p, true, Some(series.scale.get()), |p| {
                    top.trace(p.move_to(first.x, first.y))
                })
                .stroke()
            },
        ))
        .child(when(
            move || dot.get() && series.is_some(),
            move || {
                let series = series.expect("a series");
                let (plot, points, scale) = (plot.expect("a plot"), series.points, series.scale);
                // Keyed by the scale too: a dot moves with its scale's
                // domain.
                each(
                    move || {
                        let scale = scale.get();
                        (0..points.get().len())
                            .map(|i| (i, scale))
                            .collect::<Vec<_>>()
                    },
                    |i| *i,
                    move |item, _| {
                        let (i, scale) = item.get_untracked();
                        let y_tween = plot.y_tween_of(scale);
                        // Its point, while the scales' domains move: the
                        // dot moves with them from where the layout puts it.
                        let at = point(animated_value(0.0), animated_value(0.0));
                        effect(move || {
                            let moving = plot.x_tween.moving.get() || y_tween.moving.get();
                            let p = points.with(|ps| ps.get(i).copied());
                            if let Some(p) = p.filter(|_| moving) {
                                at.x.set(p.x.0);
                                at.y.set(p.y.0);
                            }
                        });
                        view()
                            .absolute()
                            .w(px(0.0))
                            .h(px(0.0))
                            .items_center()
                            .justify_center()
                            .pointer_events(PointerEvents::None)
                            .style_with(move |s| match points.get().get(i) {
                                Some(p) => s.left(p.x).top(p.y),
                                None => s,
                            })
                            .bind_translate_x(&plot.x_tween.moved(&at.x))
                            .bind_translate_y(&y_tween.moved(&at.y))
                            .child(
                                view()
                                    .flex_none()
                                    .app_class(dot_class)
                                    .inline_style(dot_style),
                            )
                    },
                )
            },
        ))
}
