//! A mark's series: its rows (its own or the plot's), the values it reads
//! of them (a field, or the app's function, called when they change), where
//! each row lands, and what it adds to the plot (its extent in the y
//! domain, its hover dot and how the app styles it).

use std::sync::Arc;

use nsh_core::{
    SvgPaint,
    element::{RowAccessor, RowText, Rows, Style},
    prelude::*,
};

use super::{
    Axis, PlotContext, ValueScale,
    line::{self, Curve},
    scale::extent,
};

/// A mark the plot knows: the extent of its values and the axis they go
/// along, its points, where its hover dot is and the app's classes and
/// style of it (`hoverDotClass` / `hoverDotStyle`; the plot's `dotClass` /
/// `dotStyle` where it sets none; bars have none).
#[derive(Clone, Copy)]
pub(super) struct Mark {
    pub(super) key: u64,
    pub(super) extent: Memo<Option<[f64; 2]>>,
    pub(super) value_axis: Memo<Axis>,
    pub(super) points: Memo<Arc<[Point<Points>]>>,
    /// Spatial index over `points` by x for O(log N) hover lookups; `None`
    /// for marks without series points (bars, rules, dots, radial lines).
    pub(super) points_index: Option<Memo<PointIndex>>,
    pub(super) dot_x: AnimatedValue,
    pub(super) dot_y: AnimatedValue,
    pub(super) dot: Option<HoverDot>,
}

/// Spatial index over a series' points along the x axis, so hover lookups
/// (`Mark::near`) run in O(log N) instead of scanning all N points on every
/// pointer move while keeping identical first-index tie-breaking.
#[derive(Clone, PartialEq)]
pub(super) enum PointIndex {
    Empty,
    /// `points` are already sorted by non-decreasing finite `x` (the common
    /// case for point/band/ascending linear scales).
    Ascending(Arc<[Point<Points>]>),
    /// `points` are already sorted by non-increasing finite `x` (reversed x).
    Descending(Arc<[Point<Points>]>),
    /// General unsorted finite `x`: `(normalized_x, original_index)` sorted by
    /// `(x, index)` alongside the original points.
    Sorted {
        points: Arc<[Point<Points>]>,
        order: Arc<[(f32, u32)]>,
    },
    /// Fallback when a point carries a non-finite `x`.
    Scan(Arc<[Point<Points>]>),
}

impl PointIndex {
    pub(super) fn from_points(points: Arc<[Point<Points>]>) -> Self {
        if points.is_empty() {
            return Self::Empty;
        }
        if !points.iter().all(|p| p.x.0.is_finite()) {
            return Self::Scan(points);
        }
        if points.windows(2).all(|w| w[0].x.0 <= w[1].x.0) {
            return Self::Ascending(points);
        }
        if points.windows(2).all(|w| w[0].x.0 >= w[1].x.0) {
            return Self::Descending(points);
        }
        let mut order: Vec<(f32, u32)> = points
            .iter()
            .enumerate()
            .map(|(i, p)| (p.x.0 + 0.0, i as u32))
            .collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        Self::Sorted {
            points,
            order: order.into(),
        }
    }

    /// The point nearest to `x` along the x axis, keeping the first point on a
    /// tie (identical to `points.iter().min_by(|a, b| ...)`).
    pub(super) fn near(&self, x: f32) -> Option<Point<Points>> {
        if !x.is_finite() {
            return match self {
                Self::Empty => None,
                Self::Ascending(pts)
                | Self::Descending(pts)
                | Self::Sorted { points: pts, .. }
                | Self::Scan(pts) => scan_near(pts, x),
            };
        }
        match self {
            Self::Empty => None,
            Self::Scan(pts) => scan_near(pts, x),
            Self::Ascending(pts) => {
                let split = pts.partition_point(|p| p.x.0 < x);
                let left = split.checked_sub(1).map(|prev| {
                    let best_d = (pts[prev].x.0 - x).abs();
                    pts[..split].partition_point(|p| (p.x.0 - x).abs().total_cmp(&best_d).is_gt())
                });
                let right = (split < pts.len()).then_some(split);
                match (left, right) {
                    (Some(l), Some(r)) => {
                        let ld = (pts[l].x.0 - x).abs();
                        let rd = (pts[r].x.0 - x).abs();
                        if ld.total_cmp(&rd).is_le() {
                            Some(pts[l])
                        } else {
                            Some(pts[r])
                        }
                    }
                    (Some(i), None) | (None, Some(i)) => Some(pts[i]),
                    (None, None) => None,
                }
            }
            Self::Descending(pts) => {
                let split = pts.partition_point(|p| p.x.0 > x);
                let left = split.checked_sub(1).map(|prev| {
                    let best_d = (pts[prev].x.0 - x).abs();
                    pts[..split].partition_point(|p| (p.x.0 - x).abs().total_cmp(&best_d).is_gt())
                });
                let right = (split < pts.len()).then_some(split);
                match (left, right) {
                    (Some(l), Some(r)) => {
                        let ld = (pts[l].x.0 - x).abs();
                        let rd = (pts[r].x.0 - x).abs();
                        if ld.total_cmp(&rd).is_le() {
                            Some(pts[l])
                        } else {
                            Some(pts[r])
                        }
                    }
                    (Some(i), None) | (None, Some(i)) => Some(pts[i]),
                    (None, None) => None,
                }
            }
            Self::Sorted { points, order } => {
                let idx = super::nearest_row(order, x)? as usize;
                points.get(idx).copied()
            }
        }
    }
}

fn scan_near(points: &[Point<Points>], x: f32) -> Option<Point<Points>> {
    points
        .iter()
        .copied()
        .min_by(|a, b| (a.x.0 - x).abs().total_cmp(&(b.x.0 - x).abs()))
}

/// A mark's own part of the hover's dots (`hoverDotClass` /
/// `hoverDotStyle`).
#[derive(Clone, Copy)]
pub(super) struct HoverDot {
    pub(super) class: Prop<Option<SharedString>>,
    pub(super) style: Prop<Style>,
}

impl HoverDot {
    /// The mark styles its hover dot.
    pub(super) fn is_set(&self) -> bool {
        self.class.with(Option::is_some) || self.style.with(|s| *s != Style::default())
    }
}

impl PartialEq for Mark {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Mark {
    /// Its point nearest to `x` along the x axis (`TooltipState::dots`: one
    /// per series at the hovered row; a series of rows of its own takes
    /// its row nearest to the plot's).
    pub(super) fn near(&self, x: f32) -> Option<Point<Points>> {
        self.points_index
            .as_ref()?
            .try_get()
            .and_then(|index| index.near(x))
    }
}

/// The values `accessor` reads of `rows`, once known: at once for a field
/// or a Rust function, in the next JS turn for the app's function (called
/// once per row whenever the rows or the function change, never while
/// the mark draws or the pointer moves).
pub(super) fn values(
    rows: impl Fn() -> Rows + 'static,
    accessor: impl Fn() -> Option<RowAccessor> + 'static,
) -> Memo<Option<Arc<[f64]>>> {
    read_rows(
        rows,
        accessor,
        RowAccessor::values_now,
        |accessor, rows| async move { accessor.values(&rows).await },
    )
}

/// The texts `text` reads of `rows`, once known (as [`values`]).
pub(super) fn texts(
    rows: impl Fn() -> Rows + 'static,
    text: impl Fn() -> Option<RowText> + 'static,
) -> Memo<Option<Arc<[SharedString]>>> {
    read_rows(rows, text, RowText::texts_now, |text, rows| async move {
        text.texts(&rows).await
    })
}

/// What `read` reads of `rows`, once known: `now` when it reads them at
/// once (in the same pass as what draws them, so nothing draws the new
/// rows with what it read of the old ones), else the answer of `later`
/// (the app's function, in the next JS turn), what it read before showing
/// until that comes. A newer read wins over the answer of an older one.
pub(super) fn read_rows<A: 'static, T: Clone + PartialEq + 'static, F>(
    rows: impl Fn() -> Rows + 'static,
    read: impl Fn() -> Option<A> + 'static,
    now: impl Fn(&A, &Rows) -> Option<T> + 'static,
    later: impl Fn(A, Rows) -> F + 'static,
) -> Memo<Option<T>>
where
    F: Future<Output = T> + 'static,
{
    // The app's function's answer and the read it answers.
    let answer = signal(None::<(u64, T)>);
    let reads = stored(0u64);
    // What reads now, or the read whose answer is coming.
    let read_now = computed(move || -> Result<Option<T>, u64> {
        let (rows, read) = (rows(), read());
        let run = reads.get() + 1;
        reads.replace(run);
        let Some(read) = read else { return Ok(None) };
        if let Some(out) = now(&read, &rows) {
            return Ok(Some(out));
        }
        let out = later(read, rows);
        spawn(async move {
            let out = out.await;
            if reads.get() == run {
                answer.set(Some((run, out)));
            }
        });
        Err(run)
    });
    let shown = stored(None::<T>);
    computed(move || {
        let out = match read_now.get() {
            Ok(out) => out,
            Err(run) => answer.with(|a| match a {
                Some((of, out)) if *of == run => Some(out.clone()),
                _ => shown.get(),
            }),
        };
        shown.replace(out.clone());
        out
    })
}

/// The color of each of `rows` (`None`: none of the plot's) that the
/// plot's `colorScale` gives the category `color` reads of it, once known
/// (as [`values`]); `None` without a `color` or a scale.
pub(super) fn colors(
    plot: PlotContext,
    rows: impl Fn() -> Rows + 'static,
    color: Prop<Option<RowText>>,
) -> Memo<Option<Arc<[Option<Hsla>]>>> {
    let categories = texts(rows, move || color.get());
    computed(move || categories.with(|c| plot.colors(c.as_deref()?)))
}

/// The color of a series of rows' [`colors`]: its first row's that has
/// one.
pub(super) fn first_color(colors: Memo<Option<Arc<[Option<Hsla>]>>>) -> Option<Hsla> {
    colors.with(|c| c.as_ref()?.iter().find_map(|c| *c))
}

/// The paint of a mark's shape where nothing sets one: `color`, the one
/// its category takes, in place of `currentColor`; `initial` otherwise.
pub(super) fn paint_of(color: Option<Hsla>, initial: SvgPaint) -> SvgPaint {
    match color {
        Some(color) if matches!(initial, SvgPaint::CurrentColor) => SvgPaint::Color(color.into()),
        _ => initial,
    }
}

/// What a mark of `plot` draws: its points, in the plot's space, the rows
/// without a value skipped (as `gpui-base`'s shapes skip them), and for a
/// band (an [`Area`](super::Area) whose `y0` reads the rows, d3's
/// `area().y0(accessor)`) the points of its bottom edge, one under each.
#[derive(Clone, Copy)]
pub(super) struct Series {
    pub(super) points: Memo<Arc<[Point<Points>]>>,
    /// The bottom edge's points, one at each of `points`' x; empty without
    /// a `low` accessor.
    pub(super) lows: Memo<Arc<[Point<Points>]>>,
    pub(super) ys: Memo<Option<Arc<[f64]>>>,
    low_values: Memo<Option<Arc<[f64]>>>,
    /// The y scale it is placed on.
    pub(super) scale: Prop<ValueScale>,
}

/// A series' edges: its points, and its bottom edge's for a band.
#[derive(Clone, Default, PartialEq)]
struct Edges {
    top: Arc<[Point<Points>]>,
    bottom: Arc<[Point<Points>]>,
}

impl Series {
    /// The series of rows `data` (the plot's without), placed along the x
    /// axis by `x` (the plot's position of each row without own rows; a
    /// row's index without `x`), its values `y` (the plot's `y` without)
    /// along the y scale `scale` names and, for a band, its bottom edge's
    /// `low` (a row without one skipped as one without a `y`).
    pub(super) fn new(
        plot: PlotContext,
        data: Prop<Option<Rows>>,
        x: Prop<Option<RowAccessor>>,
        y: Prop<Option<RowAccessor>>,
        scale: Prop<ValueScale>,
        low: impl Fn() -> Option<RowAccessor> + Copy + 'static,
    ) -> Self {
        let rows = move || data.get().unwrap_or_else(|| plot.rows.get());
        let ys = values(rows, move || y.get().or_else(|| plot.y.get()));
        let low_values = values(rows, low);
        let own_x = values(rows, move || {
            data.with(Option::is_some).then(|| x.get()).flatten()
        });
        let xs = computed(move || -> Arc<[f32]> {
            if !data.with(Option::is_some) {
                return plot.xs.get();
            }
            let len = data.with(|rows| rows.as_ref().map_or(0, Rows::len));
            plot.x_map.get().ticks(len, own_x.get().as_deref())
        });
        let edges = computed(move || -> Edges {
            let (xs, y_map) = (xs.get(), plot.y_map_of(scale.get()));
            let Some(ys) = ys.get() else {
                return Edges::default();
            };
            let lows = low_values.get();
            // A band whose bottom values are still coming draws nothing
            // yet, rather than a shape down to the plot's bottom edge.
            if lows.is_none() && low().is_some() {
                return Edges::default();
            }
            let mut top = Vec::with_capacity(ys.len());
            let mut bottom = Vec::with_capacity(lows.as_ref().map_or(0, |_| ys.len()));
            for (i, (&x, &v)) in xs.iter().zip(ys.iter()).enumerate() {
                let Some(y) = y_map.tick(v).filter(|_| x.is_finite()) else {
                    continue;
                };
                if let Some(lows) = &lows {
                    let Some(y0) = lows.get(i).and_then(|&v| y_map.tick(v)) else {
                        continue;
                    };
                    bottom.push(point(px(x), px(y0)));
                }
                top.push(point(px(x), px(y)));
            }
            Edges {
                top: top.into(),
                bottom: bottom.into(),
            }
        });
        let points = computed(move || edges.with(|e| e.top.clone()));
        let lows = computed(move || edges.with(|e| e.bottom.clone()));
        Self {
            points,
            lows,
            ys,
            low_values,
            scale,
        }
    }

    /// The edges a mark draws through its points (and a band's bottom
    /// edge) as `curve` connects them, as fine as the screen shows them
    /// ([`line::edges`]); the points stay whole for the hover and the dots.
    /// At the places of the new domain while a scale moves to it: the move's
    /// transform carries them.
    pub(super) fn edges(&self, curve: Prop<Curve>) -> Memo<line::Edges> {
        let (points, lows) = (self.points, self.lows);
        let columns = computed(super::columns_per_point);
        computed(move || {
            let (curve, columns) = (curve.get(), columns.get());
            points.with(|ps| lows.with(|ls| line::edges(ps, ls, curve, columns)))
        })
    }

    /// Adds the series to `plot` while the mark lives: its values, its
    /// bottom edge's and `also` in its y scale's domain, and a hover dot on its
    /// points, styled by `dot`.
    pub(super) fn join(
        &self,
        plot: PlotContext,
        also: impl Fn() -> Option<f64> + 'static,
        dot: HoverDot,
    ) {
        let (ys, lows) = (self.ys, self.low_values);
        let extent = computed(move || {
            let values = ys.get()?;
            let lows = lows.get();
            let lows = lows.as_deref().unwrap_or_default();
            extent(values.iter().chain(lows).copied().chain(also()))
        });
        let points = self.points;
        let points_index = computed(move || PointIndex::from_points(points.get()));
        let (dot_x, dot_y) = (animated_value(0.0), animated_value(0.0));
        let scale = self.scale;
        let value_axis = computed(move || Axis::from(scale.get()));
        plot.add(move |key| Mark {
            key,
            extent,
            value_axis,
            points,
            points_index: Some(points_index),
            dot_x,
            dot_y,
            dot: Some(dot),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::{hint::black_box, sync::Arc, time::Instant};

    use nsh_core::prelude::*;

    use super::{PointIndex, scan_near};

    #[test]
    fn point_index_matches_linear_scan_across_orderings_and_ties() {
        let cases: &[&[(f32, f32)]] = &[
            &[],
            &[(10.0, 1.0)],
            &[(0.0, 1.0), (5.0, 2.0), (5.0, 3.0), (10.0, 4.0), (15.0, 5.0)],
            &[
                (15.0, 1.0),
                (10.0, 2.0),
                (10.0, 3.0),
                (5.0, 4.0),
                (0.0, 5.0),
            ],
            &[
                (10.0, 1.0),
                (2.0, 2.0),
                (18.0, 3.0),
                (10.0, 4.0),
                (6.0, 5.0),
                (14.0, 6.0),
                (-0.0, 7.0),
                (0.0, 8.0),
            ],
        ];
        let queries = [
            -5.0, -0.0, 0.0, 2.0, 2.5, 4.0, 5.0, 7.5, 8.0, 10.0, 12.5, 15.0, 20.0,
        ];
        for &case in cases {
            let pts: Arc<[Point<Points>]> =
                case.iter().map(|&(x, y)| point(px(x), px(y))).collect();
            let index = PointIndex::from_points(pts.clone());
            for &q in &queries {
                assert_eq!(index.near(q), scan_near(&pts, q), "case={case:?}, q={q}");
            }
        }
        // Distinct x-groups whose `(x - at).abs()` rounds to the same f32 still
        // return the lowest index, matching `scan_near` exactly.
        let asc: Arc<[Point<Points>]> = [(0.0, 1.0), (0.25, 2.0), (0.5, 3.0)]
            .iter()
            .map(|&(x, y)| point(px(x), px(y)))
            .collect();
        assert_eq!(
            PointIndex::from_points(asc.clone()).near(1e7),
            scan_near(&asc, 1e7)
        );
        let desc: Arc<[Point<Points>]> = [(0.5, 1.0), (0.25, 2.0), (0.0, 3.0)]
            .iter()
            .map(|&(x, y)| point(px(x), px(y)))
            .collect();
        assert_eq!(
            PointIndex::from_points(desc.clone()).near(-1e7),
            scan_near(&desc, -1e7)
        );
    }

    /// Run with `cargo test --release -p nsh-base --lib plot::series::tests::bench_mark_near -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_mark_near() {
        let marks = 10usize;
        let frames = 120usize;
        for &n in &[1_000usize, 10_000, 50_000] {
            let series: Vec<Arc<[Point<Points>]>> = (0..marks)
                .map(|m| {
                    (0..n)
                        .map(|i| point(px(i as f32 * 0.5), px((i + m) as f32)))
                        .collect()
                })
                .collect();
            let indices: Vec<PointIndex> = series
                .iter()
                .cloned()
                .map(PointIndex::from_points)
                .collect();
            let queries: Vec<f32> = (0..frames)
                .map(|f| (f as f32 / frames as f32) * (n as f32 * 0.5))
                .collect();
            let t0 = Instant::now();
            for &q in &queries {
                for pts in &series {
                    black_box(scan_near(pts, black_box(q)));
                }
            }
            let scan_dt = t0.elapsed();
            let t1 = Instant::now();
            for &q in &queries {
                for idx in &indices {
                    black_box(idx.near(black_box(q)));
                }
            }
            let idx_dt = t1.elapsed();
            println!(
                "mark_near M={marks} N={n} ({frames} moves): scan={scan_dt:?}, indexed={idx_dt:?}, speedup={:.1}x",
                scan_dt.as_secs_f64() / idx_dt.as_secs_f64().max(1e-12)
            );
        }
    }
}
