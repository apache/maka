//! Frame geometry, rounding and text measurement helpers.

use super::*;

/// How far out of sight unbound list cells are moved.
pub(super) const HIDDEN: f32 = 1.0e6;

/// Where `x` is in `items`, looked for from both ends at once, and how
/// many items were looked at: few for an item near either end.
pub(super) fn position_from_ends<T: PartialEq>(items: &[T], x: &T) -> Option<(usize, usize)> {
    let (mut front, mut back) = (0, items.len());
    while front < back {
        if items[front] == *x {
            return Some((front, 2 * front + 1));
        }
        back -= 1;
        if items[back] == *x {
            return Some((back, 2 * (items.len() - back)));
        }
        front += 1;
    }
    None
}

/// Where `x` is in `items`, looked for outward from `near` (or the last
/// item, past the end), and how many items were looked at: few when it is
/// near.
pub(super) fn position_near<T: PartialEq>(
    items: &[T],
    x: &T,
    near: usize,
) -> Option<(usize, usize)> {
    let near = near.min(items.len().checked_sub(1)?);
    let mut looked = 0;
    // Every item is at most `len - 1` from `near`.
    for distance in 0..items.len() {
        let below = near.checked_sub(distance);
        let above = (distance > 0)
            .then_some(near + distance)
            .filter(|&i| i < items.len());
        for i in [below, above].into_iter().flatten() {
            looked += 1;
            if items[i] == *x {
                return Some((i, looked));
            }
        }
    }
    None
}

/// The content box (inside padding and border) of a laid-out node.
/// Taffy's rounding of a coordinate, to the nearest device pixel of
/// `ratio` pixels per point rather than to whole points: on a display whose
/// ratio is not a whole number (Android's 2.625) whole points fall between
/// pixels, so the platform rounding each view's frame to pixels in its parent
/// would make a child a pixel taller than its parent (a scroll view then cuts
/// its last row of pixels off).
pub(super) fn round(value: f32, ratio: f32) -> f32 {
    (pixel(value, ratio) / f64::from(ratio)) as f32
}

/// The device pixel [`round`] puts `value` on, counted from the root's
/// origin. `value` is an `f32` sum of offsets, a hair off the position it
/// stands for, and `/ ratio` is never exact at a fractional ratio: snapped
/// to a 64th of a pixel first, an edge on a half pixel (a 28 point row at
/// 2.625 is 73.5 pixels) always rounds the same way, wherever a scroll put
/// it, instead of taking one pixel or the next by that hair.
pub(super) fn pixel(value: f32, ratio: f32) -> f64 {
    (snapped(value, ratio) + 0.5).floor()
}

/// `value` in device pixels, snapped to a 64th of a pixel ([`pixel`]).
pub(super) fn snapped(value: f32, ratio: f32) -> f64 {
    let p = f64::from(value) * f64::from(ratio);
    (p * 64.0).round() / 64.0
}

/// The device pixels the edges of a box from `start`, `len` long, are on:
/// each edge's [`pixel`], but for a box under a pixel thick whose edges
/// both round to one pixel. It would take none (half a point at one pixel
/// per point vanished wherever it ended on a half pixel), and takes the
/// pixel on the side of that edge most of it is on instead: a rule against
/// its parent's edge stays inside the parent, and no other box's edge
/// moves, so neighbours still meet (the rule covers a pixel of one). A
/// length under a 64th of a pixel (zero but for `f32`) still takes none.
pub(super) fn edges(start: f32, len: f32, ratio: f32) -> (f64, f64) {
    let end = start + len;
    let (from, to) = (pixel(start, ratio), pixel(end, ratio));
    let (a, b) = (snapped(start, ratio), snapped(end, ratio));
    if from != to || b <= a {
        (from, to)
    } else if a + b < 2.0 * from {
        (from - 1.0, from)
    } else {
        (from, from + 1.0)
    }
}

/// Where the box a node is placed in (the view around it, or its
/// containing block) is in its layout root: unrounded, as Taffy's rounding
/// carries it down ([`Core::layout_origin`]), and whether [`edges`] put a
/// leading edge on the pixel before the one that position rounds to (a box
/// under a pixel thick mostly before it). A node's frame is from those
/// edges, so the children of such a box are on it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Origin {
    pub(super) at: taffy::Point<f32>,
    pub(super) back: taffy::Point<bool>,
}

impl Origin {
    /// The box at `at`, `size` large, rounded to `ratio`.
    pub(super) fn of(
        at: taffy::Point<f32>,
        size: taffy::Size<f32>,
        ratio: taffy::Size<f32>,
    ) -> Origin {
        let back =
            |start: f32, len: f32, ratio: f32| edges(start, len, ratio).0 < pixel(start, ratio);
        Origin {
            at,
            back: taffy::Point {
                x: back(at.x, size.width, ratio.width),
                y: back(at.y, size.height, ratio.height),
            },
        }
    }

    /// The device pixels its leading edges are on.
    pub(super) fn lead(self, ratio: taffy::Size<f32>) -> taffy::Point<f64> {
        taffy::Point {
            x: pixel(self.at.x, ratio.width) - f64::from(u8::from(self.back.x)),
            y: pixel(self.at.y, ratio.height) - f64::from(u8::from(self.back.y)),
        }
    }

    /// The offset in points from its leading edges to `to`'s, from the
    /// whole pixels between them ([`span`]).
    pub(super) fn to(self, to: Origin, ratio: taffy::Size<f32>) -> taffy::Point<f32> {
        let (from, to) = (self.lead(ratio), to.lead(ratio));
        taffy::Point {
            x: ((to.x - from.x) / f64::from(ratio.width)) as f32,
            y: ((to.y - from.y) / f64::from(ratio.height)) as f32,
        }
    }
}

/// The distance in points from `from` to `to`, each rounded to a device
/// pixel ([`round`]): computed from the whole pixels between them, so the
/// same pixels give the same `f32` wherever they are. The difference of two
/// rounded points (`round(to) - round(from)`) would differ in its last bits
/// as a scroll moves the edges, and every frame in a scrolled region would
/// be sent again unchanged.
pub(super) fn span(from: f32, to: f32, ratio: f32) -> f32 {
    ((pixel(to, ratio) - pixel(from, ratio)) / f64::from(ratio)) as f32
}

/// The width a text block is typeset in: the width Taffy measured its lines
/// in (`measured`, its unrounded content box), when its box rounded to
/// device pixels (`rounded`) is within a pixel of it. A box whose edges fall
/// between pixels can round a pixel narrower than the text was measured in
/// (a list item's content 21 points in, 57.75 pixels at 2.75): typeset in
/// that, a line that fit by less than the pixel wrapped once more than its
/// box was made tall for, and its last line ran over the block after it (a
/// browser) or was cut (a platform that clips text to its view). Typeset in
/// the width it was measured in, the lines are the ones its height has; the
/// text reaches less than a pixel past its rounded box.
pub(super) fn typeset_width(rounded: Points, measured: Points, ratio: f32) -> Points {
    if measured.0.is_finite() && ((measured.0 - rounded.0) * ratio).abs() < 1.0 {
        measured
    } else {
        rounded
    }
}

/// `value` rounded up to a device pixel of `ratio` pixels per point. A
/// value that is a whole pixel but for `f32` (`56.0 / 2.625 * 2.625` is
/// `56.000004`) stays that pixel; a value really over one gets the next
/// pixel even when it is over by less than the tolerance: a text measured
/// `78.000_49` points wide (a PingFang glyph's 1020 / 1028 em beside SF's
/// 1/128 point advances) wraps in a box of 78.
pub(super) fn ceil_to_pixel(value: Points, ratio: f32) -> Points {
    let up = (value.0 * ratio - 1.0e-3).ceil().max(0.0) / ratio;
    Points(if up < value.0 { up + 1.0 / ratio } else { up })
}

/// Restores a whole-pixel width that `f32` inset arithmetic left a hair
/// short (`(64.0 + 32.0 + 2.0 / 1.75) - (32.0 + 2.0 / 1.75)` is
/// `63.999996`, and `30` pixels less `padding` and `border` at `1.25` is
/// `23.999998`), so a text measured to fit `k` pixels does not wrap in the
/// box sized for it.
pub(super) fn snap_to_pixel(value: Points, ratio: f32) -> Points {
    if !value.0.is_finite() || value.0 <= 0.0 || ratio <= 0.0 {
        return value;
    }
    let pixels = f64::from(value.0) * f64::from(ratio);
    let whole = pixels.ceil();
    if whole - pixels < 1.0e-3 {
        Points(((whole / f64::from(ratio)) as f32).max(value.0))
    } else {
        value
    }
}

/// Whether a scroll view with `behavior` centers content smaller than its
/// viewport: a zoomable one with `centerContent` ([`ScrollState::centered`]).
///
/// [`ScrollState::centered`]: crate::scroll::ScrollState::centered
pub(super) fn centers_content(behavior: &ScrollBehavior) -> bool {
    behavior.zooms() && behavior.center_content
}

/// A scroll view's scrollable extent from its rounded layout. The overflow
/// rectangle is CSS's scrollable overflow, measured from the padding box
/// origin: a scroll container's in-flow content reaches its trailing
/// padding there (an empty one is its padding), and an absolutely
/// positioned child its own box. The borders on both sides are added: the
/// platforms scroll over the content less the whole view, borders and all,
/// so without the trailing one the end of the content stays under it. The
/// cross axis keeps the viewport's length, which the content spans (a
/// vertical scroll view's width, a horizontal one's height). The main axis
/// is the content's own extent, below the viewport too: a platform adds its
/// own insets around the viewport (iOS's bars under a large title), and a
/// floor there gives it a range to scroll over content that fits.
///
/// A zoomable view that `centers` its content ([`centers_content`]) takes
/// the content's own extent on the cross axis too: content narrower than
/// the viewport (an image) is what it centers, which a viewport-wide
/// extent would leave at the leading edge.
pub(super) fn scroll_extent(l: &taffy::Layout, horizontal: bool, centers: bool) -> Size<Points> {
    let o = l.scrollable_overflow_rect;
    let (width, height) = (
        l.border.left + o.right() + l.border.right,
        l.border.top + o.bottom() + l.border.bottom,
    );
    if centers {
        size_pt(width, height)
    } else if horizontal {
        size_pt(width, height.max(l.size.height))
    } else {
        size_pt(width.max(l.size.width), height)
    }
}

/// Where a laid-out node's frame goes ([`Core::frame_geometry`]).
pub(super) struct FrameGeometry {
    /// Placed in a containing block further up than its parent: `fixed`,
    /// or `absolute` in a parent that is not positioned.
    pub(super) escaping: bool,
    /// The origin of the block it is placed in: its parent's, or that
    /// containing block's when it escapes.
    pub(super) containing: Origin,
    /// Its layout rounded to device pixels in that block ([`rounded`]).
    pub(super) rounded: taffy::Layout,
    /// Its frame in its parent's view.
    pub(super) frame: Bounds<Points>,
    /// Resolved horizontal auto margins `(left, right)` for a text node's
    /// selection hit box (`(Points::ZERO, Points::ZERO)` for other nodes).
    pub(super) selection_margins: (Points, Points),
}

/// `layout` rounded as Taffy's rounding pass (`taffy::round_layout`) rounds
/// it, to device pixels of `ratio` pixels per point on each axis
/// ([`round`]; on a grid surface a Cell is a pixel: [`terminal_layout::Grid::ratio`]),
/// `origin` being the node around it in its layout root (its containing
/// block): edges are rounded where they are in the root, so adjacent
/// views stay adjacent, and a box under a pixel thick keeps one ([`edges`]).
/// The location is from the leading edges of the box around it as they
/// were rounded. The core rounds itself: Taffy's pass reaches the
/// absolutely positioned nodes through their containing block's list,
/// which it can leave holding removed nodes (a panic) or never fill (a
/// hidden subtree's), while here every node is reached through its parent,
/// its logical parent; out-of-flow offsets use their Taffy containing block.
pub(super) fn rounded(
    layout: &taffy::Layout,
    origin: Origin,
    ratio: taffy::Size<f32>,
) -> taffy::Layout {
    let mut out = *layout;
    let (x, y) = (
        origin.at.x + layout.location.x,
        origin.at.y + layout.location.y,
    );
    let (rx, ry) = (ratio.width, ratio.height);
    let (x0, x1) = edges(x, layout.size.width, rx);
    let (y0, y1) = edges(y, layout.size.height, ry);
    let lead = origin.lead(ratio);
    let points = |pixels: f64, ratio: f32| (pixels / f64::from(ratio)) as f32;
    out.location.x = points(x0 - lead.x, rx);
    out.location.y = points(y0 - lead.y, ry);
    out.size.width = points(x1 - x0, rx);
    out.size.height = points(y1 - y0, ry);
    out.scrollbar_size.width = round(layout.scrollbar_size.width, rx);
    out.scrollbar_size.height = round(layout.scrollbar_size.height, ry);
    out.border.left = span(x, x + layout.border.left, rx);
    out.border.right = span(
        x + layout.size.width - layout.border.right,
        x + layout.size.width,
        rx,
    );
    out.border.top = span(y, y + layout.border.top, ry);
    out.border.bottom = span(
        y + layout.size.height - layout.border.bottom,
        y + layout.size.height,
        ry,
    );
    // Padding is rounded from the border's inner edge, not from the outer
    // edge as the border is: rounded each from the outer edge, a border and
    // a padding of 1.5 and 6 points at 1.1 pixels per point took 2 + 7
    // pixels where their 8.25 pixels round to 8, and a text measured to fit
    // its content box (a label as wide as its content) wrapped in the pixel
    // or two its insets took from it. Rounded at its edges, the content box
    // is as many pixels as the text was measured.
    let (left, right) = (
        x + layout.border.left,
        x + layout.size.width - layout.border.right,
    );
    let (top, bottom) = (
        y + layout.border.top,
        y + layout.size.height - layout.border.bottom,
    );
    out.padding.left = span(left, left + layout.padding.left, rx);
    out.padding.right = span(right - layout.padding.right, right, rx);
    out.padding.top = span(top, top + layout.padding.top, ry);
    out.padding.bottom = span(bottom - layout.padding.bottom, bottom, ry);
    let o = layout.scrollable_overflow_rect;
    // Taffy packs the scroll-origin directions into the rectangle's signs;
    // keep them, and keep the origin inside the rounded rectangle.
    out.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
        taffy::Rect {
            left: points(pixel(x + o.left(), rx) - x0, rx).min(0.0),
            right: points(pixel(x + o.right(), rx) - x0, rx).max(0.0),
            top: points(pixel(y + o.top(), ry) - y0, ry).min(0.0),
            bottom: points(pixel(y + o.bottom(), ry) - y0, ry).max(0.0),
        },
        o.is_reversed(),
    );
    out
}

pub(super) fn content_box(l: &taffy::Layout) -> Bounds<Points> {
    rect(
        l.padding.left + l.border.left,
        l.padding.top + l.border.top,
        (l.size.width - l.padding.left - l.padding.right - l.border.left - l.border.right).max(0.0),
        (l.size.height - l.padding.top - l.padding.bottom - l.border.top - l.border.bottom)
            .max(0.0),
    )
}

pub(super) fn refresh_source_geometry<M: TextEngine>(
    engine: &M,
    cx: &mut TextContext<M::Prepared>,
) {
    if cx.source_geometry.is_none() {
        cx.source_geometry = if cx.sources.is_empty() {
            Some(SourceGeometry::default())
        } else {
            cx.laid_out.as_ref().map(|laid| {
                cx.sources
                    .geometry(&cx.text.text, engine.lines(&laid.layout))
            })
        };
    }
}

/// An image's minimum and maximum content-box sizes ([`image_size`]).
#[derive(Default)]
pub(super) struct ImageLimits {
    pub(super) min: taffy::Size<Option<f32>>,
    pub(super) max: taffy::Size<Option<f32>>,
}

impl ImageLimits {
    pub(super) fn width(&self, w: f32) -> f32 {
        clamp_side(w, self.min.width, self.max.width)
    }

    pub(super) fn height(&self, h: f32) -> f32 {
        clamp_side(h, self.min.height, self.max.height)
    }
}

pub(super) fn clamp_side(v: f32, min: Option<f32>, max: Option<f32>) -> f32 {
    let v = max.map_or(v, |max| v.min(max));
    min.map_or(v, |min| v.max(min))
}

/// Size of an image with a known natural size: fill a known dimension and
/// keep the aspect ratio for the other, within `limits`.
pub(super) fn image_size(
    natural: Size<Points>,
    w: Option<f32>,
    h: Option<f32>,
    limits: &ImageLimits,
) -> taffy::Size<f32> {
    if !(natural.width.0.is_finite()
        && natural.height.0.is_finite()
        && natural.width > Points::ZERO
        && natural.height > Points::ZERO)
    {
        return taffy::Size {
            width: w.unwrap_or(0.0),
            height: h.unwrap_or(0.0),
        };
    }
    // Finite extremes can still overflow or underflow their ratio.
    let ratio = natural.width / natural.height;
    if !(ratio.is_finite() && ratio > 0.0) {
        return taffy::Size {
            width: w.unwrap_or(0.0),
            height: h.unwrap_or(0.0),
        };
    }
    let (width, height) = match (w, h) {
        (Some(w), None) => (w, limits.height(w / ratio)),
        (None, Some(h)) => (limits.width(h * ratio), h),
        (Some(w), Some(h)) => (w, h),
        (None, None) => {
            let width = limits.width(natural.width.0);
            let height = width / ratio;
            let clamped = limits.height(height);
            if clamped == height {
                (width, height)
            } else {
                (limits.width(clamped * ratio), clamped)
            }
        }
    };
    taffy::Size { width, height }
}

/// Measures a text block: per-node cache, then the shared content-addressed
/// cache, then the platform engine.
/// Keeps a Rust component's text block's final layout for its
/// [`crate::Text::on_text_layout`] listener, which hears it with the
/// block's `TextLayout` event ([`Core::component_event`]). Only the core's
/// nodes (odd ids, the components'): JS hears the lines.
pub(super) fn keep_geometry(
    engine: &Option<Rc<dyn crate::text::GeometryEngine>>,
    geometries: &mut rustc_hash::FxHashMap<NodeId, crate::text::TextGeometry>,
    id: NodeId,
    layout: &TextLayout,
    text: &Arc<AttributedText>,
    spacers: &[u32],
) {
    if let Some(engine) = engine.as_ref().filter(|_| id % 2 == 1) {
        geometries.insert(
            id,
            crate::text::TextGeometry::new(engine.clone(), layout.clone(), text.clone(), spacers),
        );
    }
}

/// Whether the final layout of `cx`'s text may be taken from, and given to,
/// another text of the same content ([`MeasureCache::laid_out`]): plain text
/// whose colors the platform draws from the text. Attachments, spacers and
/// `text-pretty` are laid out per text, and a live resize shares nothing.
pub(super) fn shares_layout<M: TextEngine>(
    engine: &M,
    cache: &MeasureCache<M::Prepared>,
    cx: &TextContext<M::Prepared>,
) -> bool {
    engine.draws_colors_from_text()
        && cx.pretty.is_none()
        && cx.spacers.is_empty()
        && cx.text.attachments.is_empty()
        && cache.resizing.is_none()
}

/// Commits text block `key`'s final layout `layout` of `text` in its
/// `content` box: kept in its context as what it was laid out as, its
/// lines reported to its `TextLayout` listener when `report`, its
/// attachment views queued to be placed after the flush, and mounted.
///
/// A free function over the core's fields it writes, borrowed apart from
/// its layout tree, which holds `cx`.
#[allow(
    clippy::too_many_arguments,
    reason = "the core's fields, borrowed apart from the text context"
)]
pub(super) fn commit_text<M: TextEngine>(
    engine: &M,
    geometry_engine: &Option<Rc<dyn crate::text::GeometryEngine>>,
    geometries: &mut rustc_hash::FxHashMap<NodeId, crate::text::TextGeometry>,
    events: &mut Vec<crate::element::JsEvent>,
    mount: &mut Vec<MountItem>,
    placements: &mut Vec<(Key, TextLayout, Bounds<Points>)>,
    cx: &mut TextContext<M::Prepared>,
    key: Key,
    id: NodeId,
    content: Bounds<Points>,
    text: Arc<AttributedText>,
    layout: TextLayout,
    report: bool,
    shared: Option<(u64, Size<Points>)>,
) {
    cx.laid_out = Some(LaidText {
        content,
        layout: layout.clone(),
        text: text.clone(),
        shared,
    });
    cx.metadata_changed = false;
    cx.source_geometry = None;
    refresh_source_geometry(engine, cx);
    if report {
        events.push(crate::element::JsEvent::Event(
            id,
            EventKind::TextLayout,
            text_lines(engine, &text, &layout),
        ));
        keep_geometry(geometry_engine, geometries, id, &layout, &text, &cx.spacers);
    }
    if !text.attachments.is_empty() {
        placements.push((key, layout.clone(), content));
    }
    mount.push(MountItem::Text {
        id,
        text,
        layout,
        content,
    });
}

/// The lines of `layout` with their characters.
/// How many lines of a wrapping text fit a box `height` tall when its
/// lines are taller: `None` when they all fit, the text does not wrap, or
/// its `numberOfLines` already keeps fewer. At least one line shows (cut).
pub(super) fn lines_in_box<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    cx: &mut TextContext<M::Prepared>,
    width: Points,
    height: Points,
) -> Option<u32> {
    // Half a point of slack: rounding of the box to device pixels.
    const SLACK: f32 = 0.5;
    if cx.text.no_wrap || cx.text.text.is_empty() {
        return None;
    }
    let measured = measure_text(engine, cache, cx, Some(width.0));
    if measured.height.0 <= height.0 + SLACK {
        return None;
    }
    let prepared = prepared_of(engine, cache, cx);
    let layout = engine.layout(&prepared, Size::new(width, measured.height));
    let lines = engine.lines(&layout);
    let (fit, total) = match lines.as_slice() {
        [] => return None,
        // An engine reporting the block as one line (the estimating
        // one): lines as tall as it says, one under the other.
        [line] if line.height > Points::ZERO => (
            ((height.0 + SLACK) / line.height.0).floor() as u32,
            (measured.height.0 / line.height.0).round() as u32,
        ),
        [_] => return None,
        lines => (
            lines
                .iter()
                .take_while(|l| (l.y + l.height).0 <= height.0 + SLACK)
                .count() as u32,
            lines.len() as u32,
        ),
    };
    let fit = fit.max(1);
    let limit = cx.text.max_lines;
    (fit < total && (limit == 0 || fit < limit)).then_some(fit)
}

pub(super) fn text_lines<M: TextEngine>(
    engine: &M,
    text: &AttributedText,
    layout: &TextLayout,
) -> EventPayload {
    let units: Vec<u16> = text.text.encode_utf16().collect();
    let mut lines = engine.lines(layout);
    for line in &mut lines {
        let (start, end) = (line.start as usize, (line.end as usize).min(units.len()));
        if start < end {
            line.text = String::from_utf16_lossy(&units[start..end]);
        }
    }
    EventPayload::TextLayout(lines)
}

/// `text` with its fonts scaled down (to at least `min`) until it fits
/// `size` within its line limit: the largest scale that fits, by
/// bisection. Adds the texts it prepares to `prepares`.
pub(super) fn fitted<M: TextEngine>(
    engine: &M,
    text: &AttributedText,
    alignments: &crate::AttachmentAlignments,
    options: &crate::TextOptions,
    size: Size<Points>,
    min: f32,
    prepares: &std::cell::Cell<u64>,
) -> AttributedText {
    let scaled = |scale: f32| {
        let mut t = text.clone();
        if let Some(strut) = &mut t.paragraph_strut {
            strut.font_size *= scale;
            strut.line_height *= scale;
        }
        for span in &mut t.spans {
            span.style.font_size *= scale;
            span.style.line_height *= scale;
            span.style.letter_spacing *= scale;
        }
        t
    };
    let fits = |t: &AttributedText| {
        // Untruncated, the text must be no taller than its truncated self
        // (nothing cut) and than the box.
        let all = AttributedText {
            max_lines: 0,
            ..t.clone()
        };
        prepares.set(prepares.get() + 1);
        let full = engine.measure(
            &engine.prepare_with(&all, alignments, options),
            Some(size.width),
        );
        let limited = if t.max_lines > 0 {
            prepares.set(prepares.get() + 1);
            engine
                .measure(
                    &engine.prepare_with(t, alignments, options),
                    Some(size.width),
                )
                .height
        } else {
            Points(f32::INFINITY)
        };
        full.height <= size.height.min(limited) + Points(0.5)
            && full.width <= size.width + Points(0.5)
    };
    if fits(text) {
        return text.clone();
    }
    let (mut lo, mut hi) = (min, 1.0f32);
    if !fits(&scaled(lo)) {
        return scaled(lo);
    }
    for _ in 0..7 {
        let mid = (lo + hi) / 2.0;
        if fits(&scaled(mid)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    scaled(lo)
}

/// Min-content keeps every unbreakable segment intact. Measure the styled
/// segments with the platform engine rather than estimating glyph advances.
/// The size a text far from the screen is laid out at until it is
/// measured (`cull.rs`): its characters at an average advance of its
/// largest font, broken into lines at `max_width`, each line as high as
/// its line height.
pub(super) fn estimate_text(
    text: &AttributedText,
    max_width: Option<f32>,
    line: Option<Points>,
) -> Size<Points> {
    let (_, approx) = text_metrics(text);
    let mut width = 0.0f32;
    let mut lines = 0u32;
    for paragraph in text.text.split('\n') {
        let w = estimate_line(text, paragraph).0;
        width = width.max(match max_width {
            Some(max) => w.min(max),
            None => w,
        });
        lines += match max_width {
            Some(max) if max > 0.0 && !text.no_wrap => (w / max).ceil().max(1.0) as u32,
            _ => 1,
        };
    }
    if text.max_lines > 0 {
        lines = lines.min(text.max_lines);
    }
    let height = match line {
        // As `measure_text` keeps a measured height: a line of the height
        // it set measures that height.
        Some(line) => line * lines as f32,
        None => Points((lines as f32 * approx).ceil()),
    };
    Size::new(Points(width.ceil()), height)
}

/// Single-character sample in `style` under `strut` used by [`line_height`]
/// and [`estimated_baseline`] to cache per-style metrics for deferred text.
fn line_sample(
    style: crate::text::ResolvedTextStyle,
    paragraph_strut: Option<crate::text::ResolvedTextStyle>,
) -> AttributedText {
    AttributedText {
        text: "x".to_owned(),
        spans: vec![crate::text::TextSpan {
            start: 0,
            end: 1,
            style,
        }],
        paragraph_strut,
        ..Default::default()
    }
}

/// The height the engine sets a line of `text` at, when all of it is in
/// one style: measured once a style on one character and kept
/// ([`MeasureCache::line`]). A text estimated far from the screen
/// (`cull.rs`) then has its real height when its lines are as many as
/// estimated, and making it as it comes near lays nothing out again
/// (`Core::measure_for_real`): a column of many rows is not laid out again
/// for each row a scroll makes.
pub(super) fn line_height<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    text: &AttributedText,
) -> Option<Points> {
    let [span] = text.spans.as_slice() else {
        return None;
    };
    if !text.attachments.is_empty() {
        return None;
    }
    if let Some(line) = cache.line(&span.style, &text.paragraph_strut) {
        return Some(line);
    }
    let started = cache.timing.then(crate::time::Instant::now);
    let one = line_sample(span.style, text.paragraph_strut);
    cache.prepares += 1;
    let height = engine.measure(&engine.prepare(&one), None).height;
    cache.measures += 1;
    if let Some(started) = started {
        cache.typeset += started.elapsed();
    }
    let size = Size::new(Points::ZERO, height);
    let line = cache.on_cells(size).map_or(height, |s| s.height);
    cache.learn_line(span.style, text.paragraph_strut, line);
    Some(line)
}

/// The first-line baseline of `text` estimated from a cached one-character
/// sample when all of `text` shares one style without inline attachments
/// ([`MeasureCache::line_baseline`]). Computed lazily only when a deferred
/// text is laid out inside an `items-baseline` row.
fn estimated_baseline<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    text: &AttributedText,
) -> Option<Points> {
    let [span] = text.spans.as_slice() else {
        return None;
    };
    if !text.attachments.is_empty() {
        return None;
    }
    if let Some(baseline) = cache.line_baseline(&span.style, &text.paragraph_strut) {
        return baseline;
    }
    if !cache.can_cache_line(&span.style, &text.paragraph_strut) {
        return None;
    }
    let started = cache.timing.then(crate::time::Instant::now);
    let one = line_sample(span.style, text.paragraph_strut);
    cache.prepares += 1;
    let prepared = engine.prepare(&one);
    let measured = engine.measure(&prepared, None);
    cache.measures += 1;
    let baseline = engine.first_baseline(&prepared, measured.width);
    if let Some(started) = started {
        cache.typeset += started.elapsed();
    }
    let size = Size::new(Points::ZERO, measured.height);
    let line = cache.on_cells(size).map_or(measured.height, |s| s.height);
    cache.learn_line_baseline(span.style, text.paragraph_strut, line, baseline);
    baseline
}

/// The estimated advance of `run`, in `text`'s largest font: wide
/// characters (CJK, emoji) a font size each, others a little over half.
pub(super) fn estimate_line(text: &AttributedText, run: &str) -> Points {
    let (size, _) = text_metrics(text);
    Points(
        run.chars()
            .map(|c| {
                if c as u32 >= 0x2e80 {
                    size
                } else {
                    size * 0.55
                }
            })
            .sum(),
    )
}

/// `text`'s largest font size and the line height it gives (the style's,
/// or 1.2 of the font size).
pub(super) fn text_metrics(text: &AttributedText) -> (f32, f32) {
    let (font, line) = text.approx_metrics();
    (font.0, line.0)
}

pub(super) fn min_content_width<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    cx: &mut TextContext<M::Prepared>,
) -> Points {
    if let Some(width) = cx.min_content {
        return width;
    }
    if cx.deferred {
        // Its longest word, estimated (not kept: measured once it is made).
        cx.mark_estimated(cache.commit_seq);
        return cx
            .text
            .text
            .split_whitespace()
            .map(|word| estimate_line(&cx.text, word))
            .fold(Points::ZERO, Points::max);
    }
    // `textIndent` moves a paragraph's first line in: its first word needs
    // that much more room to stay whole.
    let indent = cx.options.indent.unwrap_or(Points::ZERO);
    let text = &cx.text;
    // A text that extends the one walked last (a reply streamed in) goes on
    // from where that walk could stop, its earlier words unchanged.
    let from = match cx.min_content_walk.as_deref() {
        Some(walk) if walk.extended_by(text, indent) => walk.at,
        _ => WalkPoint {
            starts_paragraph: true,
            ..WalkPoint::default()
        },
    };
    // The opportunities after `safe` do not depend on the text before it,
    // whatever follows: the next walk may go on from the last word that
    // starts there or before.
    let safe = unicode_linebreak::split_at_safe(&text.text).0.len();
    let mut resume = from;
    let mut at = from;
    let mut utf16 = (from.byte, from.utf16);
    let mut span = 0;
    for (end, opportunity) in unicode_linebreak::linebreaks(&text.text[from.scan..]) {
        let end = from.scan + end;
        let start = at.byte;
        let word = text.text[start..end].trim_end_matches([' ', '\t', '\n', '\r', '\u{000c}']);
        let from_utf16 = advance_utf16(&text.text, &mut utf16, start);
        let to = from_utf16 + word.encode_utf16().count() as u32;
        if from_utf16 < to {
            let mut part = AttributedText {
                no_wrap: true,
                rtl: text.rtl,
                locale: text.locale,
                writing_direction: text.writing_direction,
                ..Default::default()
            };
            // The byte offset in `word` of a UTF-16 offset within it.
            let byte_at = |offset: u32| {
                let mut at16 = from_utf16;
                for (byte, ch) in word.char_indices() {
                    if at16 >= offset {
                        return byte;
                    }
                    at16 += ch.len_utf16() as u32;
                }
                word.len()
            };
            // Spans are sorted and do not overlap: those that end before
            // this word end before the next one too.
            while text.spans.get(span).is_some_and(|s| s.end <= from_utf16) {
                span += 1;
            }
            for run in text.spans[span..].iter().take_while(|s| s.start < to) {
                let (lo, hi) = (from_utf16.max(run.start), to.min(run.end));
                if lo < hi {
                    part.push(&word[byte_at(lo)..byte_at(hi)], run.style);
                }
            }
            for attachment in &text.attachments {
                if (from_utf16..to).contains(&attachment.index) {
                    let mut attachment = *attachment;
                    attachment.index -= from_utf16;
                    part.attachments.push(attachment);
                }
            }
            let hash = part.layout_hash_for(engine.shapes_across_paint_spans());
            let measured = cache.get(hash, None).unwrap_or_else(|| {
                cache.prepares += 1;
                let measured = engine.measure(&engine.prepare(&part), None);
                cache.insert(hash, None, measured);
                measured
            });
            let lead = if at.starts_paragraph {
                indent
            } else {
                Points::ZERO
            };
            at.width = at.width.max(measured.width + lead);
        }
        at.starts_paragraph = opportunity == unicode_linebreak::BreakOpportunity::Mandatory;
        at.byte = end;
        // Not the text's end, which a text extending it does not break at.
        if end <= safe && end < text.text.len() {
            at.utf16 = advance_utf16(&text.text, &mut utf16, end);
            resume = WalkPoint { scan: safe, ..at };
        }
    }
    let width = at.width;
    cx.min_content_walk = Some(Box::new(MinContentWalk {
        text: cx.text.clone(),
        indent,
        at: resume,
    }));
    cx.min_content = Some(width);
    width
}

/// The UTF-16 offset of `byte` in `text`, counted on from `cursor` (a byte
/// offset and its UTF-16 offset at or before it), which it moves there.
pub(super) fn advance_utf16(text: &str, cursor: &mut (usize, u32), byte: usize) -> u32 {
    cursor.1 += text[cursor.0..byte]
        .chars()
        .map(|ch| ch.len_utf16() as u32)
        .sum::<u32>();
    cursor.0 = byte;
    cursor.1
}

/// Where [`min_content_width`] may go on in a text that extends the one it
/// walked: a streamed reply then measures its new words alone.
pub(super) struct MinContentWalk {
    /// The text walked.
    pub(super) text: Arc<AttributedText>,
    /// Its paragraphs' first-line indent.
    pub(super) indent: Points,
    pub(super) at: WalkPoint,
}

/// A break opportunity of a text and the widest word before it.
#[derive(Clone, Copy, Default)]
pub(super) struct WalkPoint {
    /// Where its line breaks are found from: an offset after which they do
    /// not depend on the text before it (`unicode_linebreak::split_at_safe`),
    /// with no opportunity between `byte` and it.
    pub(super) scan: usize,
    /// The opportunity's byte and UTF-16 offsets.
    pub(super) byte: usize,
    pub(super) utf16: u32,
    /// The widest word (with its paragraph's indent) before it.
    pub(super) width: Points,
    /// A paragraph starts there.
    pub(super) starts_paragraph: bool,
}

impl MinContentWalk {
    /// `text` begins with the text walked, styled as it was up to where
    /// the walk goes on: every word before that measures as it did.
    pub(super) fn extended_by(&self, text: &AttributedText, indent: Points) -> bool {
        let old = &*self.text;
        let upto = self.at.utf16;
        fn before(
            spans: &[crate::TextSpan],
            upto: u32,
        ) -> impl Iterator<Item = (u32, u32, &crate::ResolvedTextStyle)> {
            spans
                .iter()
                .take_while(move |s| s.start < upto)
                .map(move |s| (s.start, s.end.min(upto), &s.style))
        }
        self.indent == indent
            && text.rtl == old.rtl
            && text.locale == old.locale
            && text.writing_direction == old.writing_direction
            && text.text.starts_with(old.text.as_str())
            && before(&text.spans, upto).eq(before(&old.spans, upto))
            && text
                .attachments
                .iter()
                .filter(|a| a.index < upto)
                .eq(old.attachments.iter().filter(|a| a.index < upto))
    }
}

/// The space an attachment of a text is laid out in, as CSS lays out an
/// `inline-block` in its containing block: `width`, the text's content
/// box's, which its percentages are of, and its content's height. Before
/// the text has a width, its max-content. One with an auto width shrinks
/// to fit in it ([`Core::layout_attachment`]).
pub(super) fn attachment_space(width: Option<f32>) -> taffy::Size<AvailableSpace> {
    taffy::Size {
        width: width.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite),
        height: AvailableSpace::MaxContent,
    }
}

/// What measures the leaves in every layout pass ([`measure_leaf`]): one
/// closure type for all of them, so Taffy's algorithms, generic over it,
/// are made once.
pub(super) fn leaf_measure<'a, M: TextEngine>(
    engine: &'a M,
    cache: &'a mut MeasureCache<M::Prepared>,
) -> impl FnMut(
    taffy::LayoutInput,
    LayoutId,
    Option<&mut LeafContext<M::Prepared>>,
    &taffy::Style,
    layout_tree::Aligned,
) -> taffy::LayoutOutput
+ 'a {
    move |input, layout, mut cx, style, aligned| {
        let had_prepared =
            matches!(cx.as_deref(), Some(LeafContext::Text(t)) if t.prepared.is_some());
        let output = measure_leaf(engine, cache, input, cx.as_deref_mut(), style, aligned);
        if !had_prepared
            && matches!(cx.as_deref(), Some(LeafContext::Text(t)) if t.prepared.is_some())
        {
            cache.record_prepared(layout);
        }
        output
    }
}

/// The width of a leaf's content box when its style alone says it: a width
/// in points, less the padding and border in points. It is the width its
/// text is measured in unless its parent shrinks or grows it.
pub(super) fn styled_content_width(style: &taffy::Style) -> Option<f32> {
    use taffy::{MaybeResolve as _, ResolveOrZero as _};
    let width: f32 = style.size.width.maybe_resolve(None, |_, _| 0.0)?;
    let inset = (style.padding.resolve_or_zero(None, |_, _| 0.0)
        + style.border.resolve_or_zero(None, |_, _| 0.0))
    .horizontal_axis_sum();
    Some(match style.box_sizing {
        taffy::BoxSizing::BorderBox => (width - inset).max(0.0),
        taffy::BoxSizing::ContentBox => width,
    })
}

/// A leaf's layout (`taffy::compute_leaf_layout`): Taffy resolves its
/// style's sizes, padding, border, minimums, maximums and aspect ratio;
/// only its content (a text, an image's natural size, a native
/// component's own size) is measured here. A text aligned by baseline gives
/// its first line's baseline too ([`text_baseline`]): Taffy aligns a flex
/// row's items by baseline (`align-items: baseline`) with it, and by their
/// bottom edges without it.
pub(super) fn measure_leaf<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    input: taffy::LayoutInput,
    mut cx: Option<&mut LeafContext<M::Prepared>>,
    style: &taffy::Style,
    aligned: layout_tree::Aligned,
) -> taffy::LayoutOutput {
    let mut output = measure_leaf_size(engine, cache, input, cx.as_deref_mut(), style);
    // Taffy asks for baselines by laying the items out (its baseline pass),
    // so measuring alone typesets nothing more.
    if aligned == layout_tree::Aligned::Baseline
        && input.run_mode == taffy::RunMode::PerformLayout
        && let Some(LeafContext::Text(cx)) = cx
    {
        use taffy::util::ResolveOrZero;
        let resolve = |_: taffy::CalcHandle, _: f32| 0.0;
        let padding = style
            .padding
            .resolve_or_zero(input.parent_size.width, resolve);
        let border = style
            .border
            .resolve_or_zero(input.parent_size.width, resolve);
        let mut width =
            (output.size.width - padding.left - padding.right - border.left - border.right)
                .max(0.0);
        if !cache.on_grid() {
            width = snap_to_pixel(Points(width), cache.pixel_ratio()).0;
        }
        if let Some(baseline) = text_baseline(engine, cache, cx, width) {
            output.baselines.first = Some(padding.top + border.top + baseline.0);
        }
    }
    output
}

/// How far below the top of `cx`'s text its first line's baseline is, laid
/// out `width` wide ([`TextEngine::first_baseline`]). A deferred text
/// (`cull.rs`) is not typeset yet and returns a cached single-style sample
/// baseline while marking itself estimated so `measure_for_real` verifies the
/// real baseline once materialized.
pub(super) fn text_baseline<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    cx: &mut TextContext<M::Prepared>,
    width: f32,
) -> Option<Points> {
    if cx.deferred {
        cx.mark_estimated(cache.commit_seq);
        return estimated_baseline(engine, cache, &cx.text);
    }
    if let Some((w, baseline)) = cx.baseline
        && w == width
    {
        return baseline;
    }
    let prepared = prepared_of(engine, cache, cx);
    let baseline = engine.first_baseline(&prepared, Points(width));
    cx.baseline = Some((width, baseline));
    baseline
}

/// A leaf's size ([`measure_leaf`]).
pub(super) fn measure_leaf_size<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    input: taffy::LayoutInput,
    cx: Option<&mut LeafContext<M::Prepared>>,
    style: &taffy::Style,
) -> taffy::LayoutOutput {
    use taffy::{MaybeResolve as _, ResolveOrZero as _};
    // An input's text scrolls within its maximum height: its content is
    // never taller than its content box can be. Taffy leaves the maximum out
    // of the content size it asks for a flex basis (`SizingMode::ContentSize`)
    // and a column container sizes itself from the flex bases, so without
    // this a long value grew the input's parent past the input.
    let input_max_height = match &cx {
        Some(LeafContext::Text(cx)) if cx.field.is_some() => {
            let parent = input.parent_size;
            let max: Option<f32> = style
                .max_size
                .height
                .maybe_resolve(parent.height, |_, _| 0.0);
            max.map(|max| {
                let inset = (style.padding.resolve_or_zero(parent.width, |_, _| 0.0)
                    + style.border.resolve_or_zero(parent.width, |_, _| 0.0))
                .vertical_axis_sum();
                match style.box_sizing {
                    taffy::BoxSizing::BorderBox => (max - inset).max(0.0),
                    taffy::BoxSizing::ContentBox => max,
                }
            })
        }
        _ => None,
    };
    // A wrapping text sized by its content is no narrower than its longest
    // word ([`fit_content_width`]), but its box is no wider than its
    // maximum width: Taffy clamps what is measured to it, and the text
    // breaks within that width. Every text, wrapping or not, measures no
    // wider than its maximum width: Taffy leaves the maximum out of the
    // content size it asks for a flex basis, and a row sized by its items
    // grew past a clamped text (#6322), as a column did past an input.
    let text_max_width = match &cx {
        Some(LeafContext::Text(cx)) if cx.field.is_none() => {
            let parent = input.parent_size;
            let max: Option<f32> = style.max_size.width.maybe_resolve(parent.width, |_, _| 0.0);
            max.map(|max| {
                let inset = (style.padding.resolve_or_zero(parent.width, |_, _| 0.0)
                    + style.border.resolve_or_zero(parent.width, |_, _| 0.0))
                .horizontal_axis_sum();
                match style.box_sizing {
                    taffy::BoxSizing::BorderBox => (max - inset).max(0.0),
                    taffy::BoxSizing::ContentBox => max,
                }
            })
        }
        _ => None,
    };
    // Taffy hands a size it asks for (`RunMode::ComputeSize`) the known
    // sizes of the border box, as a stretched item's width is, and the
    // available space of the content box. What is measured fits the
    // content box: a text measured as wide as its border box wraps fewer
    // lines than it is laid out in, and the platforms cut the rest.
    let inset = {
        let parent = input.parent_size.width;
        let mut inset = (style.padding.resolve_or_zero(parent, |_, _| 0.0)
            + style.border.resolve_or_zero(parent, |_, _| 0.0))
        .sum_axes();
        // Scroll bars' gutters, as Taffy reserves them.
        if style.overflow.y == taffy::Overflow::Scroll {
            inset.width += style.scrollbar_width;
        }
        if style.overflow.x == taffy::Overflow::Scroll {
            inset.height += style.scrollbar_width;
        }
        inset
    };
    let image = matches!(cx, Some(LeafContext::Image(_)));
    let input_leaf = matches!(&cx, Some(LeafContext::Text(cx)) if cx.field.is_some());
    let bounded_text = matches!(
        &cx,
        Some(LeafContext::Text(cx))
            if cx.field.is_none()
                && !cx.text.no_wrap
                && cx
                    .text
                    .attachments
                    .iter()
                    .all(|a| cx.spacers.contains(&a.index))
    );
    // In `PerformLayout` Taffy clears `known` in the measure callback to
    // measure overflow, while `available` still holds the content box of an
    // assigned width. Restore it for bounded wrapping text so it measures at
    // its layout width instead of its longest word (content-sized grid items
    // can still arrive in `PerformLayout` without an assigned width).
    let assigned_width = bounded_text
        && input.run_mode == taffy::RunMode::PerformLayout
        && (input.known_dimensions.width.is_some()
            || style
                .size
                .width
                .maybe_resolve(input.parent_size.width, |_, _| 0.0)
                .is_some());
    // Inputs clip and scroll their text inside their box (their scrollable
    // overflow is cleared below). When an input's positive height is already
    // assigned in `PerformLayout`, Taffy's final size and margin-collapsing
    // flags do not read the measured text height, so restore `known.height`
    // to avoid shaping the value solely for discarded overflow.
    let assigned_height = input_leaf
        && input.run_mode == taffy::RunMode::PerformLayout
        && (input.known_dimensions.height.is_some_and(|h| h > 0.0)
            || (input.sizing_mode == taffy::SizingMode::InherentSize
                && style
                    .size
                    .height
                    .maybe_resolve(input.parent_size.height, |_, _| 0.0)
                    .is_some_and(|h| h > 0.0)));
    // An image with a natural size keeps its aspect ratio within its
    // minimum and maximum sizes, as CSS's replaced elements do: a 60 × 30
    // image with a 40 point maximum width is 40 × 20, not 40 × 30. Taffy
    // clamps the measured size afterwards, one axis at a time.
    let image_limits = match &cx {
        Some(LeafContext::Image(Some(_))) => {
            let parent = input.parent_size;
            let content = |v: Option<f32>, inset: f32| {
                v.map(|v| match style.box_sizing {
                    taffy::BoxSizing::BorderBox => (v - inset).max(0.0),
                    taffy::BoxSizing::ContentBox => v,
                })
            };
            let inset = (style.padding.resolve_or_zero(parent.width, |_, _| 0.0)
                + style.border.resolve_or_zero(parent.width, |_, _| 0.0))
            .sum_axes();
            let min: taffy::Size<Option<f32>> = style.min_size.maybe_resolve(parent, |_, _| 0.0);
            let max: taffy::Size<Option<f32>> = style.max_size.maybe_resolve(parent, |_, _| 0.0);
            ImageLimits {
                min: taffy::Size {
                    width: content(min.width, inset.width),
                    height: content(min.height, inset.height),
                },
                max: taffy::Size {
                    width: content(max.width, inset.width),
                    height: content(max.height, inset.height),
                },
            }
        }
        _ => ImageLimits::default(),
    };
    let mut output = taffy::compute_leaf_layout(
        input,
        style,
        |_, _| 0.0,
        |known, available| {
            // The space Taffy offers the content box is the space around
            // the box less its padding and border, negative where that
            // space is narrower than they are (a column squeezed while it
            // resizes). The content then has no room, as with a known
            // size: an input measured as wide as that negative space gave
            // Taffy a negative overflow, which its debug assertions reject.
            let available = taffy::Size {
                width: available.width.map_definite_value(|w| w.max(0.0)),
                height: available.height.map_definite_value(|h| h.max(0.0)),
            };
            let known = taffy::Size {
                width: known.width.map(|w| (w - inset.width).max(0.0)).or_else(|| {
                    assigned_width
                        .then(|| available.width.into_option())
                        .flatten()
                }),
                height: known
                    .height
                    .map(|h| (h - inset.height).max(0.0))
                    .or_else(|| {
                        assigned_height
                            .then(|| available.height.into_option())
                            .flatten()
                    }),
            };
            if let Some(LeafContext::Image(Some(natural))) = cx {
                return image_size(*natural, known.width, known.height, &image_limits);
            }
            let max = taffy::Size {
                width: text_max_width,
                height: input_max_height,
            };
            measure_content(engine, cache, cx, known, available, max)
        },
    );
    // Images, inputs, and wrapping text without inline views are drawn inside
    // their box (only `no_wrap` text and inline views paint past it), so none
    // adds scrollable overflow beyond its own border box. Taffy propagates a
    // leaf's border box independently and offsets `scrollable_overflow_rect`
    // by `border`, so clearing it to `ZERO` avoids phantom overflow from
    // `RunMode::PerformLayout` (including bordered fixed-height / `maxHeight`
    // text, inputs, and scaled images).
    if image || bounded_text || input_leaf {
        output.scrollable_overflow_rect = taffy::ScrollableOverflow::ZERO;
    }
    output
}

/// The size of a leaf's content: `known` and `available` are its content
/// box's ([`measure_leaf_size`]).
pub(super) fn measure_content<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    cx: Option<&mut LeafContext<M::Prepared>>,
    known: taffy::Size<Option<f32>>,
    available: taffy::Size<AvailableSpace>,
    max: taffy::Size<Option<f32>>,
) -> taffy::Size<f32> {
    match cx {
        Some(LeafContext::Text(cx)) => {
            // An input's text scrolls in it (or wraps at its width):
            // the input's width does not come from the text.
            let field = cx.field.as_deref_mut().map(|field| {
                let size = measure_text(engine, cache, field, None);
                // `field` is only measured unconstrained and cached in `field.cache`.
                field.prepared = None;
                size
            });
            let field_width = field.map(|size| size.width.0);
            let ratio = cache.pixel_ratio();
            let on_grid = cache.on_grid();
            let snap = |w: f32| {
                if on_grid {
                    w
                } else {
                    snap_to_pixel(Points(w), ratio).0
                }
            };
            let known_width = known.width.map(snap);
            let available_width = available.width.map_definite_value(snap);
            let max_width = match (known_width, available_width, field_width) {
                _ if cx.text.no_wrap => None,
                (Some(known), _, _) => Some(known),
                (None, AvailableSpace::Definite(w), Some(field)) => Some(field.min(w)),
                (None, AvailableSpace::Definite(w), None) => {
                    Some(fit_content_width(engine, cache, cx, w, max.width))
                }
                (None, _, Some(field)) => Some(field),
                (None, AvailableSpace::MinContent, None) => {
                    Some(min_content_width(engine, cache, cx).0)
                }
                (None, AvailableSpace::MaxContent, None) => None,
            };
            // A text sized by its content wraps within its maximum width.
            let max_width = match (known_width, max.width) {
                (None, Some(limit)) if !cx.text.no_wrap => {
                    Some(max_width.map_or(limit, |w| w.min(limit)))
                }
                _ => max_width,
            };
            let width = known.width.or(field_width.and(max_width));
            // An input uses the field sample's width. When its height is
            // already known, or its single-line height depends only on its
            // text style, shaping the edited value would change neither
            // dimension.
            let measured = match field {
                Some(sample)
                    if width.is_some()
                        && (known.height.is_some()
                            || (cx.text.max_lines == 1 && engine.uniform_input_line_height())) =>
                {
                    sample
                }
                _ => measure_text(engine, cache, cx, max_width),
            };
            let content_width = match max.width {
                Some(limit) if width.is_none() => measured.width.0.min(limit),
                _ => measured.width.0,
            };
            taffy::Size {
                width: width.unwrap_or(content_width),
                height: known.height.unwrap_or(match max.height {
                    Some(max) => measured.height.0.min(max),
                    None => measured.height.0,
                }),
            }
        }
        Some(LeafContext::Image(Some(natural))) => {
            image_size(*natural, known.width, known.height, &ImageLimits::default())
        }
        Some(LeafContext::Native(Some(own))) => taffy::Size {
            width: known.width.unwrap_or(own.width.0),
            height: known.height.unwrap_or(own.height.0),
        },
        _ => taffy::Size::ZERO,
    }
}

/// `cx`'s typesetting state: its own, an equal text's
/// ([`crate::text::SharedPrepared`]), or prepared now and kept for the
/// next equal text.
pub(super) fn prepared_of<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    cx: &mut TextContext<M::Prepared>,
) -> Rc<M::Prepared> {
    if let Some(prepared) = &cx.prepared {
        return prepared.clone();
    }
    let key = cx.layout_hash;
    let shared = cache.shared.get(
        key,
        &cx.text,
        &cx.alignments,
        &cx.options,
        engine.draws_colors_from_text(),
    );
    let prepared = shared.unwrap_or_else(|| {
        cache.prepares += 1;
        let prepared = Rc::new(engine.prepare_with(&cx.text, &cx.alignments, &cx.options));
        cache
            .shared
            .insert(key, &cx.text, &cx.alignments, &cx.options, &prepared);
        prepared
    });
    cx.prepared = Some(prepared.clone());
    prepared
}

/// The width a wrapping text whose box takes its width from its content
/// (an absolutely positioned label, an item aligned to the start of a
/// column) breaks its lines in, given `available` points of room: CSS's
/// fit-content, `min(max(min-content, available), max-content)`, as Taffy
/// expects of a measure. Its words stay whole in less room than its
/// longest one ([`min_content_width`]): the text is then as wide as that
/// word, unless its box's maximum width (`limit`) is narrower still, a
/// width it was given and breaks its words in, as a box given a width
/// does. A text whose words fit is measured in `available`, as without
/// the floor.
///
/// A box given its width (a size, a stretched or flexed item) keeps it,
/// and the platform breaks a word wider than it between characters.
pub(super) fn fit_content_width<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    cx: &mut TextContext<M::Prepared>,
    available: f32,
    limit: Option<f32>,
) -> f32 {
    // A terminal gives each text the Cells it has room for and keeps a
    // row's texts at their longest words itself (`terminal_layout`): a
    // text wider than its room would run off the grid.
    if cache.on_grid() {
        return available;
    }
    let longest = match cx.min_content {
        Some(longest) => longest,
        None => {
            if !cx.deferred && fits_unbroken(engine, cache, cx, available) {
                return available;
            }
            min_content_width(engine, cache, cx)
        }
    };
    // Rounded up as a measured width is: in exactly its natural width, a
    // word measured in its line could come out a hair wider and break.
    let longest = ceil_to_pixel(longest, cache.pixel_ratio()).0;
    available.max(limit.map_or(longest, |limit| longest.min(limit)))
}

/// Whether `cx` fits in `available` on the lines it has with no limit, so
/// its words do too and need not be looked up: most labels do. Measured
/// whole only when it is known that way already or looks short enough to
/// fit; a longer text (a paragraph, streamed) has its words looked up
/// instead, kept by the measure cache, rather than typeset once more.
pub(super) fn fits_unbroken<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    cx: &mut TextContext<M::Prepared>,
    available: f32,
) -> bool {
    let known = match cx.cache {
        Some((None, size)) => Some(size),
        // Measured in a width already (a stretched label is measured in
        // its box first) and on one line there: no word of it broke, so
        // that is its size unbroken too, and it is not typeset again.
        Some((Some(_), size)) if cx.text.max_lines == 0 && single_line(engine, cache, cx, size) => {
            Some(size)
        }
        _ => cache.get(cx.layout_hash, None),
    };
    let unbroken = match known {
        Some(size) => size,
        None if estimate_fits(&cx.text, available) => measure_text(engine, cache, cx, None),
        None => return false,
    };
    if unbroken.width.0 > available {
        return false;
    }
    // It measures the same in its room: kept for that width, which the
    // layout asks for next, as it would without the floor.
    let typed = Some(Points(available));
    if cache.get(cx.layout_hash, typed).is_none() {
        cache.insert(cx.layout_hash, typed, unbroken);
    }
    true
}

/// Whether `size`, a measure of `cx`'s text, holds a single line of it:
/// lower than two of its lines ([`line_height`], typeset once a style
/// and kept). A text in more than one style is not known to.
pub(super) fn single_line<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    cx: &TextContext<M::Prepared>,
    size: Size<Points>,
) -> bool {
    !cx.text.text.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        && line_height(engine, cache, &cx.text).is_some_and(|line| size.height.0 < line.0 * 1.5)
}

/// Whether `text`'s estimated width ([`estimate_line`]) is at most
/// `available`, looking no further than that.
pub(super) fn estimate_fits(text: &AttributedText, available: f32) -> bool {
    let (size, _) = text_metrics(text);
    let mut width = 0.0;
    for c in text.text.chars() {
        width += if c as u32 >= 0x2e80 {
            size
        } else {
            size * 0.55
        };
        if width > available {
            return false;
        }
    }
    true
}

pub(super) fn measure_text<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    cx: &mut TextContext<M::Prepared>,
    max_width: Option<f32>,
) -> Size<Points> {
    if let Some((w, size)) = cx.cache
        && w == max_width
    {
        cache.hits += 1;
        return size;
    }
    let typed = max_width.map(Points);
    // Far from the screen with no view: estimated, unless the size is
    // known (`cull.rs`).
    if cx.deferred {
        let size = match cache.get(cx.layout_hash, typed) {
            Some(size) => {
                cache.hits += 1;
                size
            }
            None => {
                cx.mark_estimated(cache.commit_seq);
                let line = line_height(engine, cache, &cx.text);
                estimate_text(&cx.text, max_width, line)
            }
        };
        cx.cache = Some((max_width, size));
        return size;
    }
    if let (Some(width), Some(same)) = (max_width, cx.same_lines)
        && (same.narrowest..=same.widest).contains(&width)
    {
        cx.cache = Some((max_width, same.size));
        cache.hits += 1;
        return same.size;
    }
    // A limit on lines cuts the last one to the width.
    let greedy = engine.breaks_lines_greedily() && cx.text.max_lines == 0;
    let size = match cache.get(cx.layout_hash, typed) {
        Some(size) => {
            cache.hits += 1;
            size
        }
        None => {
            // Far from the screen during a resize: it keeps its height for
            // now ([`Core::set_resizing`]).
            if let (Some(commit), Some((_, last))) = (cache.resizing, cx.cache)
                && cx.near_screen != commit
            {
                cx.held = true;
                return Size::new(
                    max_width.map_or(last.width, |w| last.width.min(Points(w))),
                    last.height,
                );
            }
            let started = cache.timing.then(crate::time::Instant::now);
            let prepared = prepared_of(engine, cache, cx);
            let prepared = &*prepared;
            // Round the width up to a device pixel so the text is never
            // laid out narrower than it measured (and wraps).
            let ratio = cache.pixel_ratio();
            let on_pixels = |size: Size<Points>| {
                cache.on_cells(size).unwrap_or_else(|| {
                    // Only the width: a wider text box keeps the last
                    // glyph on its line. The height stays exact, so a
                    // fractional line height stacks as a View of that
                    // height does, snapped once by layout rounding
                    // instead of a pixel up per label (#4717).
                    Size::new(ceil_to_pixel(size.width, ratio), size.height)
                })
            };
            // Growing: measured a little wider, the next widths are known
            // too, unless a line takes another word by then.
            let ahead = max_width.filter(|width| {
                greedy && !cx.no_ahead && cx.same_lines.is_some_and(|same| *width > same.widest)
            });
            let mut measures = 0;
            let ahead = ahead.and_then(|width| {
                let wider = Points(width + SAME_LINES_AHEAD);
                measures += 1;
                let size = on_pixels(engine.measure(prepared, Some(wider)));
                cx.no_ahead = size.width.0 > width;
                (size.width.0 <= width).then_some((wider.0, size))
            });
            let (measured, size) = match ahead {
                Some(found) => found,
                None => {
                    measures += 1;
                    (
                        max_width.unwrap_or(f32::INFINITY),
                        on_pixels(engine.measure(prepared, typed)),
                    )
                }
            };
            cache.measures += measures;
            if let Some(started) = started {
                cache.typeset += started.elapsed();
            }
            cache.insert(cx.layout_hash, typed, size);
            if greedy && size.width.0 <= measured {
                cx.same_lines = Some(SameLines {
                    narrowest: size.width.0,
                    widest: measured,
                    size,
                });
            }
            size
        }
    };
    cx.cache = Some((max_width, size));
    size
}

/// Whether `laid`, the layout of `cx`'s text, stands for a box of `size`:
/// both widths break its lines the same ([`SameLines`]) and its lines start
/// at the box's left, wherever its right is.
/// The width `text-pretty` breaks a text's lines at in a box `width` wide:
/// narrower when its last line would hold less than a quarter of it (a
/// word or two left alone below a paragraph), as narrow as it takes for
/// that line to hold a quarter of the width without adding a line. The
/// platform's own line breaking decides where the lines break at it; a
/// text that cannot do better keeps the box's width.
pub(super) fn pretty_width<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    cx: &mut TextContext<M::Prepared>,
    width: Points,
) -> Points {
    if let Some(p) = cx.pretty.as_deref()
        && p.asked == width.0
    {
        return p.gave;
    }
    let out = narrower_lines(engine, cache, cx, width).unwrap_or(width);
    if let Some(p) = &mut cx.pretty {
        p.asked = width.0;
        p.gave = out;
    }
    out
}

/// How short a last line `text-pretty` leaves alone: a quarter of the box.
pub(super) const PRETTY_LAST_LINE: f32 = 0.25;

/// How far inside the edge where a word moves back up `text-pretty`
/// breaks lines, when the lines stay the same there.
pub(super) const PRETTY_MARGIN: Points = Points(2.0);

pub(super) fn narrower_lines<M: TextEngine>(
    engine: &M,
    cache: &mut MeasureCache<M::Prepared>,
    cx: &mut TextContext<M::Prepared>,
    width: Points,
) -> Option<Points> {
    let text = &cx.text;
    if text.no_wrap || width <= Points::ZERO || text.text.contains('\n') {
        return None;
    }
    // A clamped text is broken without its clamp, which its engine would
    // cut a narrower width's lines to. That is prepared once, as its own
    // preparation is, whatever the widths it is broken at.
    let clamp = text.max_lines as usize;
    let unclamped = || {
        let mut free = crate::AttributedText::clone(&cx.text);
        free.max_lines = 0;
        engine.prepare_with(&free, &cx.alignments, &cx.options)
    };
    let (local, own);
    let prepared = match cx.pretty.as_deref_mut() {
        _ if clamp == 0 => {
            own = prepared_of(engine, cache, cx);
            &*own
        }
        Some(p) => &*p.unclamped.get_or_insert_with(|| {
            cache.prepares += 1;
            unclamped()
        }),
        None => {
            cache.prepares += 1;
            local = unclamped();
            &local
        }
    };
    let height = engine.measure(prepared, Some(width)).height;
    // How short the last line is at `w`, `None` past a line more.
    let short = |w: Points| -> Option<bool> {
        let size = engine.measure(prepared, Some(w));
        if size.height > height {
            return None;
        }
        let lines = engine.lines(&engine.layout(prepared, Size { width: w, height }));
        let last = lines.last()?;
        Some(lines.len() > 1 && last.width < w * PRETTY_LAST_LINE)
    };
    if short(width) != Some(true) {
        return None;
    }
    // Narrowing moves words down to the last line: find the widest width
    // whose last line is no longer short, between the box and the
    // narrowest width with as many lines.
    let lines = engine
        .lines(&engine.layout(prepared, Size { width, height }))
        .len();
    // Lines past the clamp are cut where they break at the box's width;
    // narrowing never adds a line, so a text within its clamp stays uncut.
    if clamp > 0 && lines > clamp {
        return None;
    }
    let (mut lo, mut hi) = (width * ((lines - 1) as f32 / lines as f32), width);
    let mut found = None;
    for _ in 0..8 {
        let mid = (lo + hi) * 0.5;
        match short(mid) {
            Some(false) => {
                found = Some(mid);
                lo = mid;
            }
            Some(true) => hi = mid,
            None => lo = mid,
        }
        if hi - lo < Points(1.0) {
            break;
        }
    }
    // The widest such width is within a point of the one that puts the
    // word back up; a platform drawing its glyphs a fraction wider than it
    // measured them would. Stepped in by a margin when that keeps the lines.
    found.map(|w| {
        let inner = w - PRETTY_MARGIN;
        if short(inner) == Some(false) {
            inner
        } else {
            w
        }
    })
}

pub(super) fn keeps_lines<P>(cx: &TextContext<P>, laid: &LaidText, size: Size<Points>) -> bool {
    let Some(same) = cx.same_lines else {
        return false;
    };
    let widths = same.narrowest..=same.widest;
    laid.content.size.height == size.height
        && widths.contains(&laid.content.size.width.0)
        && widths.contains(&size.width.0)
        && Arc::ptr_eq(&laid.text, &cx.text)
        && lines_start_left(&cx.text)
}

/// Whether every line of `text` starts at the left of its box. A paragraph's
/// direction may come from its first strong character, so `auto` alignment
/// with a character of a right-to-left script does not count.
pub(super) fn lines_start_left(text: &AttributedText) -> bool {
    match text.align {
        TextAlign::Left => !text.text.chars().any(is_right_to_left),
        TextAlign::Auto => {
            !text.rtl
                && text.writing_direction != Some(true)
                && !text.text.chars().any(is_right_to_left)
        }
        TextAlign::Center | TextAlign::Right | TextAlign::Justify => false,
    }
}

/// Whether `c` is in a block of a right-to-left script.
pub(super) fn is_right_to_left(c: char) -> bool {
    matches!(
        c as u32,
        0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF
    )
}

pub(super) fn definite(size: Size<Points>) -> taffy::Size<AvailableSpace> {
    taffy::Size {
        width: AvailableSpace::Definite(size.width.0),
        height: AvailableSpace::Definite(size.height.0),
    }
}
