//! `NshView`: the GTK widget of one node.
//!
//! The core lays everything out, so a view never measures itself: its
//! parent places it at the frame the core gave it (`size_allocate`, with
//! the frame's origin, the scroll offset, a sticky shift, a zoomed scroll
//! view's scale and the view's transform in one `gsk::Transform`; the
//! offset on device pixels, see [`placement`]). Sizes are kept as `f32`
//! points in [`ViewState::frame`] and drawing uses them; the integer
//! allocation only bounds picking.
//!
//! A view draws itself in `snapshot`: shadows and background
//! ([`crate::decor`]), its content (text, image, canvas, shader), its
//! border, its children, then its outline. A view that clips its children
//! (to the rounded bounds) or is filled by a GTK widget has the border over
//! them instead ([`ViewState::border_over_children`]). Views with text
//! widen their damage by the pixels glyphs paint outside their nodes
//! ([`TEXT_OVERHANG`]).
//!
//! Native GTK widgets a view hosts (a text field, a header) are
//! [`ViewState::natives`]: placed at their own rectangles, after the app's
//! children.

use std::cell::{Cell, Ref, RefCell, RefMut};

use gtk4::{self as gtk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
// The scroll position, extent and motion of a `ViewKind::Scroll` view.
pub(crate) use nsh_core::scroll::ScrollState;
use nsh_core::{
    Bounds, ClipPath, EdgeInsets, EventMask, Filter, NodeId, PointerEvents, Points, TransformKind,
    ViewKind, ViewProps, ViewStyle,
    animation::AnimValues,
    geometry::{AbsoluteLength, DefiniteLength, Point, REM_SIZE, point, size},
};
use rustc_hash::FxHashMap;

/// Safety margin (points) around the active clip rectangle when culling
/// offscreen children in [`NshView::snapshot_children`], covering descendant
/// shadows, outlines, text overhang and subpixel rounding.
const CULL_MARGIN: f32 = 64.0;

/// Axis-aligned clip rectangle in the current view's local coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ClipRect {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl ClipRect {
    fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    fn intersect(self, other: Self) -> Self {
        Self {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        }
    }

    fn translate(self, dx: f32, dy: f32) -> Self {
        Self {
            x0: self.x0 + dx,
            y0: self.y0 + dy,
            x1: self.x1 + dx,
            y1: self.y1 + dy,
        }
    }

    fn intersects_rect(self, x0: f32, y0: f32, x1: f32, y1: f32) -> bool {
        x1 > self.x0 && x0 < self.x1 && y1 > self.y0 && y0 < self.y1
    }
}

/// Snapshot-time viewport clip stack on the GTK main thread.
#[derive(Default)]
struct ClipStack {
    /// Active clip rectangle in the current view's local coordinates.
    current: Option<ClipRect>,
    /// Ancestors from the outermost active clipping view down to the current
    /// view, so a container that culls children registers for invalidation
    /// whenever an ancestor scrolls, moves or resizes.
    ancestors: Vec<NshView>,
}

thread_local! {
    /// How many times views were allocated: a count that moves when GTK
    /// lays views out again ([`allocations`]).
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
    /// Active viewport clip stack during `snapshot`.
    static CLIP: RefCell<ClipStack> = RefCell::new(ClipStack::default());
}

/// Restores [`CLIP`] when a `draw` or `snapshot_child` scope exits.
struct ClipGuard {
    prev: Option<ClipRect>,
    pushed_ancestor: bool,
}

impl Drop for ClipGuard {
    fn drop(&mut self) {
        CLIP.with(|c| {
            let mut stack = c.borrow_mut();
            stack.current = self.prev;
            if self.pushed_ancestor {
                stack.ancestors.pop();
            }
        });
    }
}

fn set_clip_current(next: Option<ClipRect>) -> ClipGuard {
    let prev = CLIP.with(|c| {
        let mut stack = c.borrow_mut();
        std::mem::replace(&mut stack.current, next)
    });
    ClipGuard {
        prev,
        pushed_ancestor: false,
    }
}

/// A count of views' allocations: unchanged, no view moved, resized or
/// changed its transform since it was read.
pub(crate) fn allocations() -> u64 {
    ALLOCATIONS.get()
}

/// A native GTK widget a view hosts at `rect` (view coordinates).
#[derive(Debug, Clone)]
pub(crate) struct Native {
    /// The widget (a child of the view).
    pub(crate) widget: gtk::Widget,
    /// Where it goes.
    pub(crate) rect: Bounds<Points>,
}

/// Everything the mounter set on one view.
///
/// Every view has one, and a long unculled list has tens of thousands of
/// views, so state only some kinds use (scroll, image, canvas, shader) is
/// boxed: inline, those took 2.6 KB of each view's 3 KB.
pub(crate) struct ViewState {
    /// Node id.
    pub(crate) id: NodeId,
    /// What it is.
    pub(crate) kind: ViewKind,
    /// Frame in the parent (points).
    pub(crate) frame: Bounds<Points>,
    /// Visual style.
    pub(crate) style: Box<ViewStyle>,
    /// Native animation values.
    pub(crate) anim: AnimValues,
    /// Events JS listens to.
    pub(crate) events: EventMask,
    /// Touch, accessibility and test properties.
    pub(crate) props: Box<ViewProps>,
    /// States to report (`TrackStates`), and the current ones.
    pub(crate) tracked: u16,
    /// Current interaction states (pressed, hovered, focused).
    pub(crate) states: u16,
    /// Extra translation (sticky list cells, screen transitions).
    pub(crate) shift: (f32, f32),
    /// Extra opacity (press feedback, screen and modal transitions).
    pub(crate) fade: f32,
    /// Scroll state (scroll views).
    pub(crate) scroll: Option<Box<ScrollState>>,
    /// Text content (text views).
    pub(crate) text: Option<crate::text::DrawnText>,
    /// The part of its selectable view's selection its text draws (UTF-16,
    /// `start < end`; [`crate::selectable_view`]).
    pub(crate) area_selection: Option<(u32, u32)>,
    /// Image content (image views).
    pub(crate) image: Option<Box<crate::image::ImageState>>,
    /// Canvas content.
    pub(crate) canvas: Option<Box<crate::canvas::CanvasState>>,
    /// What a shader draws under the children ([`crate::shader`]).
    pub(crate) shader: Option<Box<crate::shader::ShaderState>>,
    /// What a GPU view's renderer drew ([`crate::gpu`]).
    pub(crate) gpu: Option<crate::gpu::GpuState>,
    /// Text field (input views).
    pub(crate) input: Option<std::rc::Rc<crate::text_input::InputState>>,
    /// Hosted GTK widgets.
    pub(crate) natives: Vec<Native>,
    /// The area descendants cover outside the bounds (`MountItem::Overflow`):
    /// hit testing looks there too.
    pub(crate) overflow: Option<Bounds<Points>>,
    /// Running layout / style transitions and keyframes.
    pub(crate) live: Option<Box<crate::transition::Live>>,
    /// What accessibility last gave GTK.
    pub(crate) access: crate::access::Applied,
}

// Keeps the per-view state small (see `ViewState`).
const _: () = assert!(std::mem::size_of::<ViewState>() <= 640);

impl ViewState {
    fn new(id: NodeId, kind: ViewKind) -> Self {
        ViewState {
            id,
            kind,
            frame: Bounds::default(),
            style: Box::default(),
            anim: AnimValues::default(),
            events: EventMask::default(),
            props: Box::default(),
            tracked: 0,
            states: 0,
            shift: (0.0, 0.0),
            fade: 1.0,
            // Its children are placed, scaled and hit through the zoom
            // (`NshView::size_allocate`).
            scroll: matches!(kind, ViewKind::Scroll).then(|| {
                let mut s = ScrollState::default();
                s.can_zoom = true;
                Box::new(s)
            }),
            text: None,
            area_selection: None,
            image: None,
            canvas: None,
            shader: None,
            gpu: None,
            input: None,
            natives: Vec::new(),
            overflow: None,
            live: None,
            access: Default::default(),
        }
    }

    /// The opacity it is drawn with.
    pub(crate) fn opacity(&self) -> f32 {
        let live = self.live.as_ref().map_or(1.0, |l| l.opacity());
        self.anim.opacity.unwrap_or(self.style.opacity) * self.fade * live
    }

    /// Its borders, with an animated color.
    pub(crate) fn borders(&self) -> nsh_core::Borders {
        let mut b = self.style.borders;
        if let Some(c) = self.anim.border_color {
            b.colors = [c; 4];
        }
        b
    }

    /// Its background color, animated or not.
    pub(crate) fn background(&self) -> nsh_core::Color {
        self.anim.background.unwrap_or(self.style.background_color)
    }

    /// The corner radii (top left, top right, bottom right, bottom left),
    /// clamped as CSS clamps them to the box.
    pub(crate) fn radii(&self) -> [f32; 4] {
        let s = &self.style;
        let mut r: [f32; 4] = s
            .corner_radius
            .to_array()
            .map(|r| r.unwrap_or(s.border_radius).0);
        let (w, h) = (self.frame.size.width.0, self.frame.size.height.0);
        let sums = [r[0] + r[1], r[1] + r[2], r[2] + r[3], r[3] + r[0]];
        let lens = [w, h, w, h];
        let f = sums
            .iter()
            .zip(lens)
            .filter(|(s, _)| **s > 0.0)
            .map(|(s, l)| l / s)
            .fold(1.0f32, f32::min);
        if f < 1.0 {
            r.iter_mut().for_each(|v| *v *= f);
        }
        r
    }

    /// Widens the damage of its text by [`TEXT_OVERHANG`] with a clear
    /// node: GTK damages the bounds of the nodes that differ between frames
    /// and of the subtrees that moved, and this node is in both whenever
    /// the text is (`phase` flips in the first snapshot after a
    /// [`NshView::changed`]).
    fn draw_overhang(&self, snapshot: &gtk::Snapshot, phase: bool) {
        if self.text.is_none() && self.input.is_none() {
            return;
        }
        // Any change of its bounds damages the old and the new ones.
        let m = TEXT_OVERHANG + if phase { 1.0 / 64.0 } else { 0.0 };
        // Glyphs in a tight line and underlines reach past the frame.
        let (above, below) = crate::text::vertical_overflow(self);
        snapshot.append_color(
            &gtk::gdk::RGBA::TRANSPARENT,
            &graphene::Rect::new(
                -m,
                -m - above,
                self.frame.size.width.0 + 2.0 * m,
                self.frame.size.height.0 + 2.0 * m + above + below,
            ),
        );
    }

    /// True if its children are clipped to its rounded bounds: by its
    /// `overflow`, its kind, or a shared element's move
    /// ([`nsh_core::transition::Live::clips_content`]).
    pub(crate) fn clips(&self) -> bool {
        self.style.overflow_hidden
            || matches!(
                self.kind,
                ViewKind::Scroll | ViewKind::Image | ViewKind::Stack | ViewKind::Input
            )
            || self.live.as_ref().is_some_and(|l| l.clips_content())
    }

    /// True if its border is drawn over its children. A border is under them,
    /// as in CSS: one placed over it (a label on an outlined field) covers
    /// it. The clip of a view that clips is its border box, and the widget
    /// that fills a web view, a video or a native component is as large, so
    /// there the border goes on top to stay visible.
    fn border_over_children(&self) -> bool {
        self.clips()
            || matches!(
                self.kind,
                ViewKind::WebView | ViewKind::Video | ViewKind::Native
            )
    }

    /// While a shared element's move scales its children
    /// ([`nsh_core::transition::Live::content_scale`]): their scale and
    /// where their top left corner goes, at its current frame.
    pub(crate) fn content_scale(&self) -> Option<(f32, nsh_core::geometry::Point<Points>)> {
        self.live.as_ref()?.content_scale(self.frame.size)
    }

    /// True if GTK's own widget overflow clip (`gtk::Overflow::Hidden`)
    /// matches this view's clip without cutting off outer decorations,
    /// text overhang, continuous-corner antialiasing, hit slop or a
    /// draw-time extra transform.
    pub(crate) fn gtk_clips(&self, has_children: bool) -> bool {
        if !self.clips()
            || self.kind == ViewKind::Input
            || self.text.is_some()
            || self.input.is_some()
            || self.style.outline.is_visible()
            || self.style.clip_path().is_some()
            || self.props.hit_slop != EdgeInsets::default()
            || self.uses_draw_extra(has_children)
        {
            return false;
        }
        let has_radius = self.style.border_radius.0 > 0.0
            || self
                .style
                .corner_radius
                .to_array()
                .iter()
                .any(|r| r.is_some_and(|v| v.0 > 0.0));
        if self.style.continuous_corners && has_radius {
            return false;
        }
        if self
            .style
            .effects
            .as_deref()
            .is_some_and(|e| e.box_shadows.iter().any(|b| !b.inset && b.is_visible()))
            || self.has_spatial_filter()
        {
            return false;
        }
        true
    }

    /// True if a filter on this view samples outside a child's own box
    /// (blur or drop-shadow), so GTK's overflow clip or viewport culling
    /// must not cut pixels before the filter runs.
    fn has_spatial_filter(&self) -> bool {
        self.style.effects.as_deref().is_some_and(|e| {
            e.filters.iter().any(|f| {
                matches!(f, Filter::Blur(r) if r.0 > 0.0)
                    || matches!(
                        f,
                        Filter::DropShadow { color, .. } if !color.is_transparent()
                    )
            })
        })
    }

    /// Extra points this view's own text, outset shadows, outline or filters
    /// may paint outside its frame.
    fn outer_paint_margin(&self) -> f32 {
        let (above, below) = crate::text::vertical_overflow(self);
        let mut m = TEXT_OVERHANG.max(above).max(below);
        if self.style.outline.is_visible() {
            m = m.max(
                (self.style.outline.offset + self.style.outline.width)
                    .0
                    .max(0.0),
            );
        }
        if let Some(e) = self.style.effects.as_deref() {
            for b in &e.box_shadows {
                if !b.inset && b.is_visible() {
                    let reach = b.offset_x.0.abs().max(b.offset_y.0.abs())
                        + b.spread.0.max(0.0)
                        + b.blur.0.max(0.0) * 3.0;
                    m = m.max(reach);
                }
            }
            for f in &e.filters {
                match f {
                    Filter::Blur(r) if r.0 > 0.0 => {
                        m = m.max(r.0 * 3.0);
                    }
                    Filter::DropShadow {
                        offset_x,
                        offset_y,
                        blur,
                        color,
                    } if !color.is_transparent() => {
                        let reach = offset_x.0.abs().max(offset_y.0.abs()) + blur.0.max(0.0) * 3.0;
                        m = m.max(reach);
                    }
                    _ => {}
                }
            }
        }
        m
    }

    /// True when `live.extra()` (keyframes / presence) can be applied inside
    /// `draw()` via `snapshot.transform()` instead of `parent::size_allocate()`,
    /// avoiding a GTK layout pass on every animation frame without affecting
    /// hit-testing or decoration queries (`compute_transform`).
    pub(crate) fn uses_draw_extra(&self, has_children: bool) -> bool {
        let has_extra = self.live.as_ref().is_some_and(|l| l.extra().is_some());
        if !has_extra
            || !self.style.transform.ops().is_empty()
            || self.anim.transform.iter().any(Option::is_some)
            || !self.natives.is_empty()
            || self.style.continuous_corners
        {
            return false;
        }
        let non_target = self.props.pointer_events == PointerEvents::None;
        if !non_target && (has_children || !self.events.is_empty() || self.tracked != 0) {
            return false;
        }
        if let Some(e) = self.style.effects.as_deref()
            && e.box_shadows.iter().any(|b| !b.inset && b.is_visible())
        {
            return false;
        }
        true
    }

    /// Its live extra transform (keyframes / presence) around its transform
    /// origin, or `None` when it has none.
    pub(crate) fn extra_transform(&self) -> Option<gsk::Transform> {
        let extra = self.live.as_ref().and_then(|l| l.extra())?;
        let (w, h) = (self.frame.size.width.0, self.frame.size.height.0);
        let o = self.style.transform_origin;
        let at = |l: DefiniteLength, side: f32| {
            l.to_points(AbsoluteLength::Points(Points(side)), REM_SIZE)
                .0
        };
        let (ox, oy, oz) = (at(o.x, w), at(o.y, h), o.z.0);
        let mut m = gsk::Transform::new().translate(&graphene::Point::new(ox, oy));
        if oz != 0.0 {
            m = m.translate_3d(&graphene::Point3D::new(0.0, 0.0, oz));
        }
        m = crate::transition::apply_extra(extra, m, h);
        if oz != 0.0 {
            m = m.translate_3d(&graphene::Point3D::new(0.0, 0.0, -oz));
        }
        Some(m.translate(&graphene::Point::new(-ox, -oy)))
    }

    /// The rounded rectangle of its bounds.
    pub(crate) fn rounded_bounds(&self) -> gsk::RoundedRect {
        rounded(
            graphene::Rect::new(0.0, 0.0, self.frame.size.width.0, self.frame.size.height.0),
            self.radii(),
        )
    }

    /// Its transform (static entries, overridden by animated ones) around
    /// its transform origin, or `None` when it has none.
    pub(crate) fn transform(&self) -> Option<gsk::Transform> {
        let t = &self.style.transform;
        let animated = self.anim.transform.iter().any(Option::is_some);
        let extra = self.live.as_ref().and_then(|l| l.extra());
        if extra.is_none() && (t.ops().is_empty() || (!animated && t.is_identity())) {
            return None;
        }
        let (w, h) = (self.frame.size.width.0, self.frame.size.height.0);
        let o = self.style.transform_origin;
        let at = |l: DefiniteLength, side: f32| {
            l.to_points(AbsoluteLength::Points(Points(side)), REM_SIZE)
                .0
        };
        let (ox, oy, oz) = (at(o.x, w), at(o.y, h), o.z.0);
        let mut m = gsk::Transform::new().translate(&graphene::Point::new(ox, oy));
        if oz != 0.0 {
            m = m.translate_3d(&graphene::Point3D::new(0.0, 0.0, oz));
        }
        for (i, op) in t.ops().iter().enumerate() {
            let v = self.anim.transform[i].unwrap_or(op.value);
            m = match op.kind {
                TransformKind::TranslateX => m.translate(&graphene::Point::new(v, 0.0)),
                TransformKind::TranslateY => m.translate(&graphene::Point::new(0.0, v)),
                TransformKind::TranslateXFraction => m.translate(&graphene::Point::new(v * w, 0.0)),
                TransformKind::TranslateYFraction => m.translate(&graphene::Point::new(0.0, v * h)),
                TransformKind::Scale => m.scale(v, v),
                TransformKind::ScaleX => m.scale(v, 1.0),
                TransformKind::ScaleY => m.scale(1.0, v),
                TransformKind::Rotate => m.rotate(v),
                TransformKind::RotateX => m.rotate_3d(v, &graphene::Vec3::x_axis()),
                TransformKind::RotateY => m.rotate_3d(v, &graphene::Vec3::y_axis()),
                TransformKind::SkewX => m.skew(v, 0.0),
                TransformKind::SkewY => m.skew(0.0, v),
                TransformKind::Perspective => {
                    if v > 0.0 {
                        m.perspective(v)
                    } else {
                        m
                    }
                }
            };
        }
        if let Some(extra) = extra {
            m = crate::transition::apply_extra(extra, m, h);
        }
        if oz != 0.0 {
            m = m.translate_3d(&graphene::Point3D::new(0.0, 0.0, -oz));
        }
        Some(m.translate(&graphene::Point::new(-ox, -oy)))
    }

    /// Whether its children are placed through a scroll zoom that clip
    /// culling cannot follow: a zoomed scroll view, or one centering content
    /// smaller than the viewport.
    pub(crate) fn scroll_zoomed(&self) -> bool {
        self.scroll.as_ref().is_some_and(|s| {
            if !s.zooms() && s.zoom == 1.0 {
                return false;
            }
            let room = s.centered(self.frame.size);
            s.zoom != 1.0 || s.mirrored || room.x.0 != 0.0 || room.y.0 != 0.0
        })
    }
}

/// A rounded rectangle with radii clockwise from the top left.
pub(crate) fn rounded(rect: graphene::Rect, r: [f32; 4]) -> gsk::RoundedRect {
    let s = |v: f32| graphene::Size::new(v.max(0.0), v.max(0.0));
    gsk::RoundedRect::new(rect, s(r[0]), s(r[1]), s(r[2]), s(r[3]))
}

/// Shifts a translation `(dx, dy)` off GTK 4.22's inexact damage path:
/// `gsk_transform_node_diff` takes the shortcut for whole offsets when `dx`
/// is whole and `dy` is not (it tests `floorf (dy) != dy`; fixed upstream
/// to `==`), and that shortcut translates the damage region by the
/// truncated offsets. The damage of a subtree that changed then lands up to
/// a point off, and the pixels it misses keep what moved or shrank there.
/// A `dx` off the whole points by an invisible fraction takes the exact path.
fn exact_damage(dx: f32, dy: f32) -> f32 {
    if dx.floor() == dx && dy.floor() != dy {
        dx + 1.0 / 256.0
    } else {
        dx
    }
}

/// The transform that maps a child's coordinates to its parent: places it
/// at `(x, y)`, scales it by `zoom` (a zoomed scroll view's), and applies
/// its own `transform`.
///
/// The offset is rounded to the surface's device pixels (`scale` of them a
/// point; [`snap`]): frames already are (the core rounds layout to them),
/// inline attachments (placed where the text's line puts them), scroll
/// offsets and shifts are not. A view off the pixel grid has its textures
/// (a canvas' raster, an image) resampled across pixels, blurred; at a
/// fractional scale (1.6) a whole point is not a whole pixel either.
fn placement(
    x: f32,
    y: f32,
    zoom: f32,
    transform: Option<gsk::Transform>,
    scale: f32,
) -> gsk::Transform {
    let mut t =
        gsk::Transform::new().translate(&graphene::Point::new(snap(x, scale), snap(y, scale)));
    if zoom != 1.0 {
        t = t.scale(zoom, zoom);
    }
    let t = match transform {
        Some(own) => t.transform(Some(&own)),
        None => t,
    };
    if t.category() != gsk::TransformCategory::_2dTranslate {
        return t;
    }
    let (dx, dy) = t.to_translate();
    let nudge = exact_damage(dx, dy) - dx;
    if nudge == 0.0 {
        t
    } else {
        t.translate(&graphene::Point::new(nudge, 0.0))
    }
}

/// `v` (points) rounded to the nearest device pixel at `scale` pixels a point.
pub(crate) fn snap(v: f32, scale: f32) -> f32 {
    if scale <= 0.0 {
        return v.round();
    }
    (v * scale).round() / scale
}

/// The device pixels per point of `widget`'s surface, fractional scales
/// included (the integer scale factor before it is mapped).
fn surface_scale(widget: &impl IsA<gtk::Widget>) -> f32 {
    widget
        .native()
        .and_then(|n| n.surface())
        .map_or_else(|| widget.scale_factor() as f64, |s| s.scale()) as f32
}

thread_local! {
    /// The surface scale of the view whose snapshot or allocation is
    /// running, which its child views (on the same surface) reuse instead
    /// of each walking up to their native again: that walk is O(depth) a
    /// view, and was about a quarter of NSH's own snapshot time (T-15722).
    static SCALE: Cell<Option<f32>> = const { Cell::new(None) };
}

/// The scale of `widget`'s surface: the one its parent view is drawing or
/// placing at, else looked up. A root looks it up, as a root of another
/// window may be drawn while one window's views are.
fn inherited_scale(widget: &NshView, root: bool) -> f32 {
    match SCALE.get() {
        Some(scale) if !root => scale,
        _ => surface_scale(widget),
    }
}

/// Keeps a scale for child views until dropped.
struct ScaleScope(Option<f32>);

impl ScaleScope {
    fn enter(scale: f32) -> Self {
        Self(SCALE.replace(Some(scale)))
    }
}

impl Drop for ScaleScope {
    fn drop(&mut self) {
        SCALE.set(self.0);
    }
}

/// How far text may paint outside its node's bounds (points): GSK bounds a
/// text node by the glyphs' unhinted ink, while the cairo renderer draws
/// them hinted, with the baseline rounded to the pixel grid, a pixel or so
/// beyond. Damage that follows the bounds misses those pixels.
const TEXT_OVERHANG: f32 = 2.0;

struct OrderedReadingChildren {
    ordered: Vec<glib::WeakRef<gtk::Widget>>,
    positions: FxHashMap<usize, usize>,
}

/// Cached accessible reading-order children of a scroll or `screen_order` view.
pub(crate) struct ReadingOrderCache {
    epoch: u64,
    first_child: usize,
    last_child: usize,
    /// `None` when a non-`NshView` child forces fallback to GTK's default order.
    order: Option<OrderedReadingChildren>,
}

thread_local! {
    /// Monotonic epoch bumped whenever any view state or parent link changes,
    /// invalidating cached [`ReadingOrderCache`] entries in O(1).
    static READING_ORDER_EPOCH: Cell<u64> = const { Cell::new(0) };
}

fn reading_order_epoch() -> u64 {
    READING_ORDER_EPOCH.with(Cell::get)
}

/// Invalidates cached accessible reading-order lists (e.g. after in-place child
/// reordering).
pub(crate) fn bump_reading_order_epoch() {
    READING_ORDER_EPOCH.with(|e| e.set(e.get().wrapping_add(1)));
}

/// A resize callback ([`NshView::on_resize`]).
type Resized = Box<dyn Fn(f32, f32)>;

mod imp {
    use super::*;

    pub(crate) struct NshView {
        pub(crate) state: RefCell<ViewState>,
        /// Called with the new size when GTK resizes the view (the root:
        /// the window's content area).
        pub(crate) resized: RefCell<Option<Resized>>,
        /// The phase of the margin text adds to the damage
        /// ([`ViewState::draw_overhang`]), and whether it changed since
        /// the last snapshot ([`NshView::changed`]). A cell: GTK's signals
        /// call `changed` while the state may be borrowed.
        pub(crate) damage: std::cell::Cell<(bool, bool)>,
        /// The screen reader's focus is on it while the keyboard focus is
        /// elsewhere (`setAccessibilityFocus` on a view that takes no
        /// keyboard focus: [`crate::access::focus`]).
        pub(crate) reader_focus: std::cell::Cell<bool>,
        /// Descendant containers that culled offscreen children against this
        /// view's clip or placement: invalidated when this view scrolls,
        /// moves or resizes so GTK does not reuse their stale cached render
        /// nodes.
        pub(crate) culled_descendants: RefCell<Vec<(NodeId, glib::WeakRef<super::NshView>)>>,
        /// Last integer size given to `size_allocate`, to detect direct GTK
        /// resizes that invalidate culled descendants.
        pub(crate) last_size: Cell<(i32, i32)>,
        /// Scroll views in this subtree, including this view. Nested bars
        /// follow a parent that scrolled without walking the other children.
        pub(crate) scrolls: Cell<u32>,
        /// Last `NshView` parent counted in `scrolls`, so `"parent"`
        /// notifications keep ancestor counts in sync on attach, reparent and
        /// detach.
        pub(crate) tracked_parent: glib::WeakRef<super::NshView>,
        /// Cached screen-order children for `AccessibleImpl` traversal.
        pub(crate) reading_order: RefCell<Option<ReadingOrderCache>>,
    }

    impl Default for NshView {
        fn default() -> Self {
            NshView {
                state: RefCell::new(ViewState::new(0, ViewKind::View)),
                resized: RefCell::new(None),
                damage: Default::default(),
                reader_focus: Default::default(),
                culled_descendants: RefCell::new(Vec::new()),
                last_size: Cell::new((0, 0)),
                scrolls: Cell::new(0),
                tracked_parent: glib::WeakRef::new(),
                reading_order: RefCell::new(None),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for NshView {
        const NAME: &'static str = "NshView";
        type Type = super::NshView;
        type ParentType = gtk::Widget;
        // `gtk::Accessible` again, as GObject installs a subclass's
        // overrides only for the interfaces it lists: the reading order
        // below. Range roles (sliders, progress bars) expose their value to
        // assistive technologies through `gtk::AccessibleRange`
        // (`crate::access`).
        type Interfaces = (gtk::Accessible, gtk::AccessibleRange);
    }

    // Screen readers go through a scroll view's content, and a list's
    // cells in its parent's viewport, in the order they are on screen
    // (`super::NshView::reading_children`): a list recycles its cells, so
    // their widgets are not in their rows' order, and the widgets' order
    // is the order they paint in, so it stays.
    impl AccessibleImpl for NshView {
        // AT-SPI's `focusable` and `focused` states, and the `focused`
        // event GTK sends as they change: the screen reader's focus, which
        // GTK otherwise only knows as the keyboard focus.
        fn platform_state(&self, state: gtk::AccessiblePlatformState) -> bool {
            match state {
                gtk::AccessiblePlatformState::Focusable | gtk::AccessiblePlatformState::Focused
                    if self.reader_focus.get() =>
                {
                    true
                }
                _ => self.parent_platform_state(state),
            }
        }

        fn first_accessible_child(&self) -> Option<gtk::Accessible> {
            match self.obj().first_reading_child() {
                Some(child) => child.map(|w| w.upcast()),
                None => self.parent_first_accessible_child(),
            }
        }

        fn next_accessible_sibling(&self) -> Option<gtk::Accessible> {
            let obj = self.obj();
            let next = obj
                .parent()
                .and_downcast::<super::NshView>()
                .and_then(|parent| parent.next_reading_sibling(obj.upcast_ref::<gtk::Widget>()));
            match next {
                Some(sibling) => sibling.map(|w| w.upcast()),
                None => self.parent_next_accessible_sibling(),
            }
        }
    }

    impl AccessibleRangeImpl for NshView {
        fn set_current_value(&self, _value: f64) -> bool {
            // Values change from the app, not from assistive technologies.
            false
        }
    }

    impl NshView {
        /// Draws the view and its children.
        pub(super) fn draw(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            // A picture of what is behind a view stops at it.
            if crate::shader::skipped(&obj) {
                return;
            }
            let state = self.state.borrow();
            if state.style.hidden || crate::decor::backface_away(&state) {
                return;
            }
            let opacity = state.opacity();
            if opacity <= 0.0 {
                return;
            }
            let draw_extra = state
                .uses_draw_extra(obj.first_child().is_some())
                .then(|| state.extra_transform())
                .flatten();
            if let Some(t) = &draw_extra {
                snapshot.save();
                snapshot.transform(Some(t));
            }
            if opacity < 1.0 {
                snapshot.push_opacity(opacity as f64);
            }
            // Masked after the filters, as CSS does.
            let masked = crate::decor::push_mask(snapshot, &state);
            // `clipPath`: everything below is drawn inside it, the view's
            // shadows, border and children included.
            let clipped = state.style.clip_path().is_some();
            match state.style.clip_path() {
                Some(ClipPath::Inset(inset)) => {
                    let (r, radii) = inset.resolve(state.frame.size);
                    let rect = graphene::Rect::new(
                        r.origin.x.0,
                        r.origin.y.0,
                        r.size.width.0,
                        r.size.height.0,
                    );
                    snapshot.push_rounded_clip(&rounded(rect, radii.to_array().map(|r| r.0)));
                }
                Some(clip) => crate::decor::push_clip_path(snapshot, clip, state.frame.size),
                None => {}
            }
            let filters = crate::decor::push_filters(snapshot, &state);
            let (phase, changed) = self.damage.get();
            let phase = phase ^ changed;
            if !crate::shader::tracing() {
                self.damage.set((phase, false));
            }
            state.draw_overhang(snapshot, phase);
            let soft = crate::decor::soft_shadows(obj.upcast_ref(), &state);
            crate::decor::draw_background(snapshot, &state, soft, obj.upcast_ref());
            let clip = state.clips();
            // A continuous-cornered clip is drawn in pieces from a node of
            // what it clips ([`crate::decor::append_clipped`]), not as a
            // path mask over all of it.
            let piecewise = if clip {
                crate::decor::piecewise_clip(obj.upcast_ref(), &state)
            } else {
                None
            };
            let outer = snapshot;
            let inner = piecewise.as_ref().map(|_| gtk::Snapshot::new());
            let snapshot = inner.as_ref().unwrap_or(outer);
            if clip && piecewise.is_none() {
                crate::decor::push_clip(snapshot, &state);
            }
            // The view's own content stays inside it, as a UIKit view's
            // drawing stays in its backing store: a cell the core has not
            // placed yet (no frame) draws nothing.
            if !clip {
                // Glyphs in a tight line and underlines may reach past it.
                let (above, below) = crate::text::vertical_overflow(&state);
                snapshot.push_clip(&graphene::Rect::new(
                    0.0,
                    -above,
                    state.frame.size.width.0,
                    state.frame.size.height.0 + above + below,
                ));
            }
            crate::shader::draw(snapshot, &state);
            crate::gpu::draw(snapshot, &state);
            crate::decor::draw_text_background(snapshot, &state);
            crate::text::draw(snapshot, &state);
            // The surface's own scale, fractional ones included.
            let scale = inherited_scale(&obj, self.resized.borrow().is_some()) as f64;
            crate::image::draw(snapshot, &state, scale as f32);
            if state.canvas.is_some() {
                crate::canvas::draw(snapshot, &obj, &state, scale);
            }
            if !clip {
                snapshot.pop();
            }
            let border_over = state.border_over_children();
            if !border_over {
                crate::decor::draw_border(snapshot, &state);
            }
            let effect = crate::shader::effect(&state);
            let clip_guard = if !crate::shader::tracing()
                && !effect
                && draw_extra.is_none()
                && !state.has_spatial_filter()
            {
                let own_clip = state.clips().then(|| {
                    ClipRect::new(
                        0.0,
                        0.0,
                        state.frame.size.width.0,
                        state.frame.size.height.0,
                    )
                });
                let (prev, pushed_ancestor) = CLIP.with(|c| {
                    let mut stack = c.borrow_mut();
                    let prev = stack.current;
                    let next = match (prev, own_clip) {
                        (Some(p), Some(o)) => Some(p.intersect(o)),
                        (None, Some(o)) => Some(o),
                        (Some(p), None) => Some(p),
                        (None, None) => None,
                    };
                    let pushed = next.is_some();
                    if pushed {
                        stack.ancestors.push(obj.clone());
                    }
                    stack.current = next;
                    (prev, pushed)
                });
                ClipGuard {
                    prev,
                    pushed_ancestor,
                }
            } else {
                set_clip_current(None)
            };
            // A shared element's move scales its children
            // ([`ViewState::content_scale`]), over their places.
            let scale = state.content_scale();
            drop(state);
            if let Some((k, at)) = scale {
                snapshot.save();
                snapshot.translate(&graphene::Point::new(at.x.0, at.y.0));
                snapshot.scale(k, k);
            }
            // An effect's children are its shader's content.
            if !effect || !crate::shader::draw_effect(snapshot, &obj) {
                // Scaled, the children are not culled against the clip,
                // which is in unscaled coordinates (as for a zoom).
                let _unclipped = scale.is_some().then(|| set_clip_current(None));
                obj.snapshot_children(snapshot);
            }
            if scale.is_some() {
                snapshot.restore();
            }
            drop(clip_guard);
            let state = self.state.borrow();
            // What a picture of what is behind a view leaves out (above it).
            let above = crate::shader::past();
            if !above {
                crate::scroll::draw_indicator(snapshot, &obj, &state);
            }
            if let (Some(piecewise), Some(inner)) = (&piecewise, &inner) {
                if let Some(node) = inner.clone().to_node() {
                    crate::decor::append_clipped(outer, piecewise, &node);
                }
            } else if clip {
                snapshot.pop();
            }
            let snapshot = outer;
            if !above {
                if border_over {
                    crate::decor::draw_border(snapshot, &state);
                }
                crate::decor::draw_outline(snapshot, &state);
            }
            for _ in 0..filters {
                snapshot.pop();
            }
            if clipped {
                snapshot.pop();
            }
            if masked {
                snapshot.pop();
            }
            if opacity < 1.0 {
                snapshot.pop();
            }
            if draw_extra.is_some() {
                snapshot.restore();
            }
        }
    }

    impl ObjectImpl for NshView {
        fn notify(&self, pspec: &glib::ParamSpec) {
            if pspec.name() == "parent" {
                bump_reading_order_epoch();
                self.obj().sync_parent_scrolls();
            }
            self.parent_notify(pspec);
        }

        fn dispose(&self) {
            self.reading_order.borrow_mut().take();
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for NshView {
        fn focus(&self, direction: gtk::DirectionType) -> bool {
            let view = self.obj();
            if crate::key_focus::traversal_skips(&view)
                || crate::key_focus::refuses_traversal(&view)
            {
                return false;
            }
            if let Some(moved) = crate::key_focus::tab_through_overlays(&view, direction) {
                return moved;
            }
            match crate::native::traverse(&view, direction) {
                crate::native::Traversal::Default => {}
                crate::native::Traversal::Within => return self.parent_focus(direction),
                crate::native::Traversal::Done(moved) => return moved,
            }
            crate::key_focus::offer(&view);
            let moved = self.parent_focus(direction);
            crate::key_focus::offered(&view);
            moved
        }

        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            // The core sizes every view; GTK's own sizing never applies.
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            ALLOCATIONS.set(ALLOCATIONS.get().wrapping_add(1));
            if self.last_size.replace((width, height)) != (width, height) {
                self.obj().invalidate_culled();
            }
            if let Some(resized) = &*self.resized.borrow() {
                resized(width as f32, height as f32);
            }
            let state = self.state.borrow();
            // A zoomed scroll view places each child where its zoomed origin
            // shows (`ScrollState::to_viewport`), scaled by the zoom.
            let zoom_place = state.scroll.as_ref().and_then(|s| {
                (s.zooms() || s.zoom != 1.0).then(|| {
                    let o = s.origin();
                    let room = s.centered(state.frame.size);
                    (s.zoom, (o.x.0, o.y.0), (room.x.0, room.y.0))
                })
            });
            let (sx, sy) = match &state.scroll {
                Some(s) if zoom_place.is_none() => {
                    let inset = s.behavior.content_inset.map(|v| v.0);
                    (s.x.0 - inset.left, s.y.0 - inset.top)
                }
                _ => (0.0, 0.0),
            };
            // Mirrored lists place each child at the mirror image of its
            // frame in the viewport, which also keeps cells unflipped.
            let mirror = (zoom_place.is_none()
                && state.scroll.as_ref().is_some_and(|s| s.mirrored))
            .then_some(state.frame.size.width.0);
            let natives: Vec<Native> = state.natives.clone();
            drop(state);
            let scale = inherited_scale(&self.obj(), self.resized.borrow().is_some());
            let _inherit = ScaleScope::enter(scale);
            let mut child = self.obj().first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                // GTK expects a measure before every allocation of a widget
                // with a queued resize (added, shown, restyled), and warns
                // without one. It is cheap: an `NshView`'s is constant, and
                // GTK caches a native's until its next queued resize.
                if let Some(rect) = natives.iter().find(|n| n.widget == widget).map(|n| n.rect) {
                    let t = placement(rect.origin.x.0, rect.origin.y.0, 1.0, None, scale);
                    widget.measure(gtk::Orientation::Horizontal, -1);
                    // `GtkText` centers its line by the ascent and descent of
                    // its last vertical measure, and an input's was taken
                    // before GTK applied its style sheet's font.
                    widget.measure(gtk::Orientation::Vertical, -1);
                    widget.allocate(
                        rect.size.width.0.ceil().max(0.0) as i32,
                        rect.size.height.0.ceil().max(0.0) as i32,
                        -1,
                        Some(t),
                    );
                    continue;
                }
                // Popovers (context menus) size and place themselves, on
                // their parent's allocation.
                if let Some(popover) = widget.downcast_ref::<gtk::Popover>() {
                    popover.present();
                    continue;
                }
                let Some(view) = widget.downcast_ref::<super::NshView>() else {
                    continue;
                };
                let s = view.state();
                let f = s.frame;
                let (x, y, zoom) = match zoom_place {
                    Some((zoom, (ox, oy), (rx, ry))) => (
                        (f.origin.x.0 + s.shift.0) * zoom - ox + rx,
                        (f.origin.y.0 + s.shift.1) * zoom - oy + ry,
                        zoom,
                    ),
                    None => {
                        let mut x = f.origin.x.0 - sx + s.shift.0;
                        if let Some(w) = mirror {
                            x = w - x - f.size.width.0;
                        }
                        (x, f.origin.y.0 - sy + s.shift.1, 1.0)
                    }
                };
                let own_transform = if s.uses_draw_extra(view.first_child().is_some()) {
                    None
                } else {
                    s.transform()
                };
                let t = placement(x, y, zoom, own_transform, scale);
                drop(s);
                widget.measure(gtk::Orientation::Horizontal, -1);
                widget.allocate(
                    f.size.width.0.ceil().max(0.0) as i32,
                    f.size.height.0.ceil().max(0.0) as i32,
                    -1,
                    Some(t),
                );
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            // The root's snapshot is the whole tree's that changed, which
            // the performance monitor reports ([`crate::fps`]).
            let root = self.resized.borrow().is_some();
            if root {
                // Its window is laid out, and this frame not yet shown.
                crate::window::root_drawing(&self.obj());
            }
            let started = (root && crate::fps::measuring()).then(nsh_core::time::Instant::now);
            let _inherit = ScaleScope::enter(inherited_scale(&self.obj(), root));
            self.draw(snapshot);
            if let Some(started) = started {
                crate::fps::snapshotted(started.elapsed());
            }
        }

        fn contains(&self, x: f64, y: f64) -> bool {
            let s = self.state.borrow();
            if s.style.hidden || matches!(s.props.pointer_events, PointerEvents::BoxNone) {
                return false;
            }
            let h = s.props.hit_slop.map(|v| v.0);
            let at = nsh_core::geometry::point(Points(x as f32), Points(y as f32));
            x >= -(h.left as f64)
                && y >= -(h.top as f64)
                && x < (s.frame.size.width.0 + h.right) as f64
                && y < (s.frame.size.height.0 + h.bottom) as f64
                // Outside its clip path, nothing of it is hit.
                && s.style.clip_path().is_none_or(|c| c.contains(s.frame.size, at))
        }
    }
}

glib::wrapper! {
    /// The widget of one node.
    pub(crate) struct NshView(ObjectSubclass<imp::NshView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::AccessibleRange, gtk::Buildable, gtk::ConstraintTarget;
}

impl NshView {
    /// A new, detached view of node `id`.
    pub(crate) fn new(id: NodeId, kind: ViewKind) -> Self {
        let view = SPARE
            .with_borrow_mut(|spare| spare.views.pop())
            .unwrap_or_else(Self::blank);
        *view.imp().state.borrow_mut() = ViewState::new(id, kind);
        view.imp().scrolls.set(u32::from(kind == ViewKind::Scroll));
        view.sync_overflow();
        view
    }

    /// A new widget that was never a node's: what [`NshView::new`] starts
    /// from, made ahead of time by [`warm_spares`].
    fn blank() -> Self {
        let view: NshView = glib::Object::new();
        // Only while Tab or `focus()` picks them (`key_focus`); hosted fields
        // take it as usual.
        view.set_focusable(false);
        view
    }

    /// Synchronizes GTK's widget-level `overflow` property with this view's
    /// clip state (`gtk::Overflow::Hidden` when clipped with no outer paint).
    pub(crate) fn sync_overflow(&self) {
        let desired = if self.state().gtk_clips(self.first_child().is_some()) {
            gtk::Overflow::Hidden
        } else {
            gtk::Overflow::Visible
        };
        if self.overflow() != desired {
            self.set_overflow(desired);
            self.invalidate_culled();
        }
    }

    /// Whether `live.extra()` is currently applied during `draw()` instead of
    /// `parent::size_allocate()`.
    pub(crate) fn uses_draw_extra(&self) -> bool {
        self.state().uses_draw_extra(self.first_child().is_some())
    }

    /// Invalidates descendant containers that culled offscreen children
    /// against this view's clip or placement so they re-snapshot at the new
    /// viewport instead of reusing stale cached render nodes.
    pub(crate) fn invalidate_culled(&self) {
        let descendants = std::mem::take(&mut *self.imp().culled_descendants.borrow_mut());
        for (_, weak) in descendants {
            if let Some(view) = weak.upgrade() {
                view.queue_draw();
            }
        }
    }

    fn register_culled(&self) {
        let id = self.id();
        CLIP.with(|c| {
            let stack = c.borrow();
            for ancestor in &stack.ancestors {
                if ancestor == self {
                    continue;
                }
                let mut list = ancestor.imp().culled_descendants.borrow_mut();
                if !list.iter().any(|(existing, _)| *existing == id) {
                    list.push((id, self.downgrade()));
                }
            }
        });
    }

    /// Puts the screen reader's focus on it or takes it off, for GTK to
    /// report as its accessible `focused` state ([`crate::access::focus`]);
    /// whether it had it.
    pub(crate) fn set_reader_focus(&self, on: bool) -> bool {
        self.imp().reader_focus.replace(on)
    }

    /// Its state.
    pub(crate) fn state(&self) -> Ref<'_, ViewState> {
        self.imp().state.borrow()
    }

    /// Read-only native queries can arrive while a batch is changing this view.
    pub(crate) fn try_state(&self) -> Result<Ref<'_, ViewState>, std::cell::BorrowError> {
        self.imp().state.try_borrow()
    }

    /// Its state, to change. Call [`NshView::changed`] or
    /// [`NshView::moved`] afterwards.
    pub(crate) fn state_mut(&self) -> RefMut<'_, ViewState> {
        bump_reading_order_epoch();
        self.imp().state.borrow_mut()
    }

    /// Node id.
    pub(crate) fn id(&self) -> NodeId {
        self.state().id
    }

    /// Kind.
    pub(crate) fn kind(&self) -> ViewKind {
        self.state().kind
    }

    fn reading_axis(&self) -> Option<nsh_core::geometry::Axis> {
        let s = self.state();
        match &s.scroll {
            Some(scroll) if scroll.horizontal => Some(nsh_core::geometry::Axis::Horizontal),
            Some(_) => Some(nsh_core::geometry::Axis::Vertical),
            None => s.props.screen_order,
        }
    }

    /// Runs `f` on the cached reading-order `(ordered, positions)` for this
    /// view, rebuilding at most once per [`READING_ORDER_EPOCH`]. Returns
    /// `None` when this view uses GTK's default child order.
    fn with_reading_order<R>(&self, f: impl FnOnce(&OrderedReadingChildren) -> R) -> Option<R> {
        let axis = self.reading_axis()?;
        let epoch = reading_order_epoch();
        let first_child = self.first_child().map_or(0, |w| w.as_ptr() as usize);
        let last_child = self.last_child().map_or(0, |w| w.as_ptr() as usize);
        {
            let cache = self.imp().reading_order.borrow();
            if let Some(entry) = cache.as_ref()
                && entry.epoch == epoch
                && entry.first_child == first_child
                && entry.last_child == last_child
            {
                return entry.order.as_ref().map(f);
            }
        }
        let mut kids = Vec::new();
        let mut child = self.first_child();
        let mut all_views = true;
        while let Some(widget) = child {
            child = widget.next_sibling();
            let Ok(view) = widget.clone().downcast::<NshView>() else {
                all_views = false;
                break;
            };
            let origin = view.state().frame.origin;
            kids.push((origin, widget));
        }
        let order = if all_views {
            nsh_core::scroll::reading_order(axis, &mut kids, |(origin, _)| *origin);
            let mut ordered = Vec::with_capacity(kids.len());
            let mut positions = FxHashMap::with_capacity_and_hasher(kids.len(), Default::default());
            for (i, (_, widget)) in kids.into_iter().enumerate() {
                positions.insert(widget.as_ptr() as usize, i);
                ordered.push(widget.downgrade());
            }
            Some(OrderedReadingChildren { ordered, positions })
        } else {
            None
        };
        let result = order.as_ref().map(f);
        *self.imp().reading_order.borrow_mut() = Some(ReadingOrderCache {
            epoch,
            first_child,
            last_child,
            order,
        });
        result
    }

    /// The first accessible child in reading order, or `None` if this view
    /// uses GTK's default tree order.
    fn first_reading_child(&self) -> Option<Option<gtk::Widget>> {
        self.with_reading_order(|c| c.ordered.first().and_then(glib::WeakRef::upgrade))
    }

    /// The next accessible sibling after `widget` in reading order, or `None`
    /// if this view uses GTK's default tree order.
    fn next_reading_sibling(&self, widget: &gtk::Widget) -> Option<Option<gtk::Widget>> {
        let ptr = widget.as_ptr() as usize;
        self.with_reading_order(|c| {
            let at = *c.positions.get(&ptr)?;
            c.ordered.get(at + 1).and_then(glib::WeakRef::upgrade)
        })
    }

    /// Its child widgets in the order screen readers go through them, when
    /// that is not the tree's: a scroll view's, and a list's in its parent's
    /// viewport (`ViewProps::screen_order`), as they are on screen, along
    /// its axis, then across it ([`nsh_core::scroll::reading_order`]: a
    /// list's recycled cells are not in their rows' order); `None` for any
    /// other view, or one holding a widget that is not a view.
    #[allow(dead_code)]
    pub(crate) fn reading_children(&self) -> Option<Vec<gtk::Widget>> {
        self.with_reading_order(|c| {
            c.ordered
                .iter()
                .filter_map(glib::WeakRef::upgrade)
                .collect::<Vec<_>>()
        })
    }

    /// Something it draws changed.
    pub(crate) fn changed(&self) {
        self.redraw();
        crate::shader::ui_changed(self);
    }

    /// Draws again: what it draws changed, and nothing else needs to know
    /// (a shader's own picture).
    pub(crate) fn redraw(&self) {
        let damage = &self.imp().damage;
        damage.set((damage.get().0, true));
        self.queue_draw();
    }

    /// Its frame, transform or shift changed: the parent places it again.
    pub(crate) fn moved(&self) {
        bump_reading_order_epoch();
        self.invalidate_culled();
        if let Some(parent) = self.parent() {
            parent.queue_allocate();
        }
        self.queue_draw();
        crate::shader::ui_changed(self);
    }

    /// Draws its child widgets into `snapshot`, bottom to top. While a
    /// picture of what is behind a view is taken ([`crate::shader`]), its
    /// child views draw anew (GTK's render nodes of the last frame have the
    /// view in them), and the widgets it hosts draw GTK's nodes until the
    /// picture reaches that view ([`crate::shader::past`]). A scroll view's
    /// content fades at its fading edges ([`crate::scroll::content_fade`]),
    /// its built-in bar does not: the mask is pushed around the content
    /// only, inside the view's own `maskImage` when it has one.
    pub(crate) fn snapshot_children(&self, snapshot: &gtk::Snapshot) {
        let fade = {
            let state = self.state();
            crate::scroll::content_fade(&state)
                .map(|fade| (fade, (state.frame.size.width.0, state.frame.size.height.0)))
        };
        // Whether the fade's mask is open: around each run of content,
        // closed before chrome pinned over the viewport so it draws in
        // order, unfaded.
        let mut fading = false;
        let tracing = crate::shader::tracing();
        let zoomed = self.state().scroll_zoomed();
        let active_clip = if tracing || zoomed {
            None
        } else {
            CLIP.with(|c| c.borrow().current)
        };
        let (sx, sy, mirror) = if active_clip.is_some() {
            let state = self.state();
            let (sx, sy) = match &state.scroll {
                Some(s) => {
                    let inset = s.behavior.content_inset.map(|v| v.0);
                    (s.x.0 - inset.left, s.y.0 - inset.top)
                }
                None => (0.0, 0.0),
            };
            let mirror = state
                .scroll
                .as_ref()
                .is_some_and(|s| s.mirrored)
                .then_some(state.frame.size.width.0);
            (sx, sy, mirror)
        } else {
            (0.0, 0.0, None)
        };
        let mut culled_any = false;
        let mut child = self.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if let Some((stops, size)) = fade {
                let chrome = widget.downcast_ref::<NshView>().is_some_and(|view| {
                    crate::scroll::pinned_to_viewport(&self.state(), view.id())
                });
                if chrome && fading {
                    snapshot.pop();
                    fading = false;
                } else if !chrome && !fading {
                    crate::scroll::push_fade(snapshot, stops, size);
                    fading = true;
                }
            }
            // A view inserted (or given a size) by a batch applied since
            // the last layout has no allocation until the next frame's;
            // snapshots taken in between (images of a screen the app
            // removed) skip it, as GTK would after warning.
            if let Some(view) = widget.downcast_ref::<NshView>()
                && widget.width() == 0
                && widget.height() == 0
                && view.state().frame.size.width.0 >= 1.0
                && view.state().frame.size.height.0 >= 1.0
            {
                continue;
            }
            match widget.downcast_ref::<NshView>() {
                Some(view) if tracing => {
                    if !widget.is_drawable() {
                        continue;
                    }
                    snapshot.save();
                    if let Some(m) = widget.compute_transform(self) {
                        snapshot.transform_matrix(&m);
                    }
                    view.draw(snapshot);
                    snapshot.restore();
                }
                // A widget it hosts (a text field, navigation's layers)
                // drawn after the view the picture is behind is above it,
                // as a view would be ([`crate::shader::skipped`]).
                _ if tracing && crate::shader::past() => {}
                // An overlay shown in a popup of its own draws there.
                _ if crate::popup::any_open() && crate::popup::capture(self, &widget) => {}
                Some(view) => {
                    if zoomed {
                        // The children are placed and scaled by the zoom (the
                        // clip stack is in unzoomed coordinates).
                        let _guard = set_clip_current(None);
                        self.snapshot_child(&widget, snapshot);
                    } else if let Some(clip) = active_clip {
                        let (child_clip, cull) = child_clip_rect(view, clip, sx, sy, mirror);
                        if cull {
                            culled_any = true;
                            continue;
                        }
                        let _guard = set_clip_current(child_clip);
                        self.snapshot_child(&widget, snapshot);
                    } else {
                        self.snapshot_child(&widget, snapshot);
                    }
                }
                None => {
                    if zoomed {
                        let _guard = set_clip_current(None);
                        self.snapshot_child(&widget, snapshot);
                    } else {
                        let _guard = active_clip.map(|_| set_clip_current(None));
                        self.snapshot_child(&widget, snapshot);
                    }
                }
            }
        }
        if fading {
            snapshot.pop();
        }
        if culled_any {
            self.register_culled();
        }
    }

    /// Draws itself and its subtree into `snapshot` anew, in its own
    /// coordinates (not GTK's render nodes of the last frame).
    pub(crate) fn draw(&self, snapshot: &gtk::Snapshot) {
        self.imp().draw(snapshot);
    }

    /// The view's parent view, if it is attached to one.
    pub(crate) fn parent_view(&self) -> Option<NshView> {
        self.parent().and_then(|p| p.downcast::<NshView>().ok())
    }

    fn sync_parent_scrolls(&self) {
        let new_parent = self.parent_view();
        let old_parent = self.imp().tracked_parent.upgrade();
        if old_parent == new_parent {
            return;
        }
        let count = self.imp().scrolls.get();
        if let Some(old) = old_parent {
            old.track_scrolls(count, false);
        }
        if let Some(new) = &new_parent {
            new.track_scrolls(count, true);
        }
        self.imp().tracked_parent.set(new_parent.as_ref());
    }

    fn track_scrolls(&self, count: u32, attached: bool) {
        if count == 0 {
            return;
        }
        let mut cur = Some(self.clone());
        while let Some(view) = cur {
            let scrolls = &view.imp().scrolls;
            let current = scrolls.get();
            debug_assert!(attached || current >= count);
            scrolls.set(if attached {
                current + count
            } else {
                current.saturating_sub(count)
            });
            cur = view.parent_view();
        }
    }

    /// Scroll views in this subtree, including this view.
    pub(crate) fn scroll_count(&self) -> u32 {
        self.imp().scrolls.get()
    }

    /// The part of this view (its coordinates, an axis-aligned box) that
    /// the views clipping around it leave in sight: where a scroll view
    /// taller or wider than the scroll view it is in draws its indicator
    /// ([`ScrollState::thumb_within`]), so its bar stays in view. Its own
    /// bounds when nothing clips it.
    ///
    /// Computed from live `ViewState` transforms (matching `size_allocate`)
    /// so it reflects the current scroll offset before GTK runs allocation.
    pub(crate) fn visible_bounds(&self) -> Bounds<Points> {
        let frame_size = self.state().frame.size;
        let full = Bounds::new(Point::default(), frame_size);
        let (mut left, mut top) = (0.0f32, 0.0f32);
        let (mut right, mut bottom) = (frame_size.width.0, frame_size.height.0);
        // Maps `self`'s coordinates into `view`'s.
        let mut to_ancestor = gsk::Transform::new();
        let mut view = self.clone();
        while let Some(parent) = view.parent_view() {
            let local = child_to_parent(&parent, &view);
            to_ancestor = local.transform(Some(&to_ancestor));
            let clip = {
                let p = parent.state();
                p.clips().then_some(p.frame.size)
            };
            if let Some(clip) = clip {
                let is_2d = matches!(
                    to_ancestor.category(),
                    gsk::TransformCategory::Identity
                        | gsk::TransformCategory::_2dTranslate
                        | gsk::TransformCategory::_2dAffine
                        | gsk::TransformCategory::_2d
                );
                if is_2d {
                    let Ok(inv) = to_ancestor.clone().invert() else {
                        return full;
                    };
                    let r = inv.transform_bounds(&graphene::Rect::new(
                        0.0,
                        0.0,
                        clip.width.0,
                        clip.height.0,
                    ));
                    left = left.max(r.x());
                    top = top.max(r.y());
                    right = right.min(r.x() + r.width());
                    bottom = bottom.min(r.y() + r.height());
                } else {
                    let mut min = (f32::MAX, f32::MAX);
                    let mut max = (f32::MIN, f32::MIN);
                    for (cx, cy) in [
                        (0.0, 0.0),
                        (clip.width.0, 0.0),
                        (0.0, clip.height.0),
                        (clip.width.0, clip.height.0),
                    ] {
                        let Some(p) = parent.compute_point(self, &graphene::Point::new(cx, cy))
                        else {
                            return full;
                        };
                        min = (min.0.min(p.x()), min.1.min(p.y()));
                        max = (max.0.max(p.x()), max.1.max(p.y()));
                    }
                    left = left.max(min.0);
                    top = top.max(min.1);
                    right = right.min(max.0);
                    bottom = bottom.min(max.1);
                }
            }
            view = parent;
        }
        Bounds::new(
            point(Points(left), Points(top)),
            size(
                Points((right - left).max(0.0)),
                Points((bottom - top).max(0.0)),
            ),
        )
    }

    /// Its child views, bottom to top.
    pub(crate) fn child_views(&self) -> Vec<NshView> {
        let mut out = Vec::new();
        let mut child = self.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if let Ok(view) = widget.downcast::<NshView>() {
                out.push(view);
            }
        }
        out
    }

    /// Hosts `widget` at `rect` (or moves it there).
    pub(crate) fn set_native(&self, widget: &impl IsA<gtk::Widget>, rect: Bounds<Points>) {
        let widget = widget.as_ref();
        let was_draw_extra = self.uses_draw_extra();
        {
            let mut s = self.state_mut();
            match s.natives.iter_mut().find(|n| &n.widget == widget) {
                Some(n) => n.rect = rect,
                None => s.natives.push(Native {
                    widget: widget.clone(),
                    rect,
                }),
            }
        }
        if widget.parent().as_ref() != Some(self.upcast_ref()) {
            widget.set_parent(self);
        }
        if was_draw_extra != self.uses_draw_extra() {
            self.sync_overflow();
            self.moved();
        }
        self.queue_allocate();
    }

    /// Stops hosting `widget`.
    pub(crate) fn remove_native(&self, widget: &impl IsA<gtk::Widget>) {
        let widget = widget.as_ref();
        let was_draw_extra = self.uses_draw_extra();
        self.state_mut().natives.retain(|n| &n.widget != widget);
        if widget.parent().as_ref() == Some(self.upcast_ref()) {
            widget.unparent();
        }
        if was_draw_extra != self.uses_draw_extra() {
            self.sync_overflow();
            self.moved();
        }
    }

    /// Calls `f` with the size GTK gives the view on every allocation.
    pub(crate) fn on_resize(&self, f: impl Fn(f32, f32) + 'static) {
        *self.imp().resized.borrow_mut() = Some(Box::new(f));
    }
}

/// Live child-to-parent transform matching `size_allocate`, without
/// depending on GTK having run allocation for the current scroll frame.
fn child_to_parent(parent: &NshView, child: &NshView) -> gsk::Transform {
    let ps = parent.state();
    let zoom_place = ps.scroll.as_ref().and_then(|s| {
        (s.zooms() || s.zoom != 1.0).then(|| {
            let o = s.origin();
            let room = s.centered(ps.frame.size);
            (s.zoom, (o.x.0, o.y.0), (room.x.0, room.y.0))
        })
    });
    let (sx, sy) = match &ps.scroll {
        Some(s) if zoom_place.is_none() => {
            let inset = s.behavior.content_inset.map(|v| v.0);
            (s.x.0 - inset.left, s.y.0 - inset.top)
        }
        _ => (0.0, 0.0),
    };
    let mirror = (zoom_place.is_none() && ps.scroll.as_ref().is_some_and(|s| s.mirrored))
        .then_some(ps.frame.size.width.0);
    drop(ps);
    let cs = child.state();
    let f = cs.frame;
    let (x, y, zoom) = match zoom_place {
        Some((zoom, (ox, oy), (rx, ry))) => (
            (f.origin.x.0 + cs.shift.0) * zoom - ox + rx,
            (f.origin.y.0 + cs.shift.1) * zoom - oy + ry,
            zoom,
        ),
        None => {
            let mut x = f.origin.x.0 - sx + cs.shift.0;
            if let Some(w) = mirror {
                x = w - x - f.size.width.0;
            }
            (x, f.origin.y.0 - sy + cs.shift.1, 1.0)
        }
    };
    let own = cs.transform();
    drop(cs);
    let mut t = gsk::Transform::new().translate(&graphene::Point::new(x, y));
    if zoom != 1.0 {
        t = t.scale(zoom, zoom);
    }
    match own {
        Some(own) => t.transform(Some(&own)),
        None => t,
    }
}

/// Computes the active clip rectangle in `view`'s local coordinates and
/// whether `view` lies completely outside `clip` (in its parent's local
/// coordinates) and can be skipped during [`NshView::snapshot_children`].
fn child_clip_rect(
    view: &NshView,
    clip: ClipRect,
    sx: f32,
    sy: f32,
    mirror: Option<f32>,
) -> (Option<ClipRect>, bool) {
    let s = view.state();
    if s.transform().is_some() {
        return (None, false);
    }
    let f = s.frame;
    let mut cx = f.origin.x.0 - sx + s.shift.0;
    if let Some(w) = mirror {
        cx = w - cx - f.size.width.0;
    }
    let cy = f.origin.y.0 - sy + s.shift.1;
    let child_clip = Some(clip.translate(-cx, -cy));
    let can_cull = s.live.is_none()
        && s.natives.is_empty()
        && !matches!(
            s.kind,
            ViewKind::Modal
                | ViewKind::HeaderItem
                | ViewKind::InputAccessory
                | ViewKind::WebView
                | ViewKind::PluginSurface
                | ViewKind::Video
                | ViewKind::Native
                | ViewKind::Input
        );
    if !can_cull {
        return (child_clip, false);
    }
    let (mut bx0, mut by0, mut bx1, mut by1) = (0.0f32, 0.0f32, f.size.width.0, f.size.height.0);
    if !s.clips()
        && let Some(ov) = s.overflow
    {
        bx0 = bx0.min(ov.origin.x.0);
        by0 = by0.min(ov.origin.y.0);
        bx1 = bx1.max(ov.origin.x.0 + ov.size.width.0);
        by1 = by1.max(ov.origin.y.0 + ov.size.height.0);
    }
    let margin = CULL_MARGIN.max(s.outer_paint_margin());
    let x0 = cx + bx0 - margin;
    let y0 = cy + by0 - margin;
    let x1 = cx + bx1 + margin;
    let y1 = cy + by1 + margin;
    if !clip.intersects_rect(x0, y0, x1, y1) {
        return (None, true);
    }
    (child_clip, false)
}

#[cfg(test)]
mod tests {
    use gtk4::{self as gtk, prelude::*};
    use nsh_core::{
        ViewKind,
        geometry::{Axis, bounds, point, px, size},
    };

    use super::{NshView, exact_damage, snap};

    /// A list's recycled cells are read in the order they show, not in the
    /// order their widgets were made in: a scroll view's content, and a
    /// list's in its parent's viewport (`ViewProps::screen_order`), go to
    /// screen readers in screen order; a plain view's children keep the
    /// tree's.
    #[test]
    fn a_scroll_views_content_is_read_in_screen_order() {
        crate::gtk_test::run(|| {
            let read = |view: &NshView| {
                let mut ids = Vec::new();
                let mut at = view.first_accessible_child();
                while let Some(next) = at {
                    let cell = next.downcast::<NshView>().expect("a view");
                    ids.push(cell.id());
                    at = cell.next_accessible_sibling();
                }
                ids
            };
            for (kind, screen_order) in [
                (ViewKind::Scroll, None),
                (ViewKind::View, Some(Axis::Vertical)),
                (ViewKind::View, None),
            ] {
                let list = NshView::new(2, kind);
                list.state_mut().props.screen_order = screen_order;
                for (id, y) in [(4, 160.0), (6, 200.0), (8, 80.0), (10, 120.0)] {
                    let cell = NshView::new(id, ViewKind::View);
                    cell.state_mut().frame =
                        bounds(point(px(0.0), px(y)), size(px(100.0), px(40.0)));
                    cell.insert_before(&list, None::<&gtk::Widget>);
                }
                let expected = if kind == ViewKind::Scroll || screen_order.is_some() {
                    [8, 10, 4, 6]
                } else {
                    [4, 6, 8, 10]
                };
                assert_eq!(read(&list), expected, "{kind:?} {screen_order:?}");
            }
        });
    }

    #[test]
    fn reading_order_cache_invalidates_on_frame_and_tree_changes() {
        crate::gtk_test::run(|| {
            let read = |view: &NshView| {
                let mut ids = Vec::new();
                let mut at = view.first_accessible_child();
                while let Some(next) = at {
                    let cell = next.downcast::<NshView>().expect("a view");
                    ids.push(cell.id());
                    at = cell.next_accessible_sibling();
                }
                ids
            };
            let list = NshView::new(2, ViewKind::Scroll);
            let a = NshView::new(4, ViewKind::View);
            let b = NshView::new(6, ViewKind::View);
            let c = NshView::new(8, ViewKind::View);
            a.state_mut().frame = bounds(point(px(0.0), px(120.0)), size(px(100.0), px(40.0)));
            b.state_mut().frame = bounds(point(px(0.0), px(40.0)), size(px(100.0), px(40.0)));
            c.state_mut().frame = bounds(point(px(0.0), px(80.0)), size(px(100.0), px(40.0)));
            a.insert_before(&list, None::<&gtk::Widget>);
            b.insert_before(&list, None::<&gtk::Widget>);
            c.insert_before(&list, None::<&gtk::Widget>);
            assert_eq!(read(&list), [6, 8, 4]);

            // Moving a child updates reading order.
            a.state_mut().frame = bounds(point(px(0.0), px(0.0)), size(px(100.0), px(40.0)));
            assert_eq!(read(&list), [4, 6, 8]);

            // Removing a child updates reading order.
            c.unparent();
            assert_eq!(read(&list), [4, 6]);

            // Adding a child updates reading order.
            let d = NshView::new(10, ViewKind::View);
            d.state_mut().frame = bounds(point(px(0.0), px(20.0)), size(px(100.0), px(40.0)));
            d.insert_before(&list, None::<&gtk::Widget>);
            assert_eq!(read(&list), [4, 10, 6]);
        });
    }

    #[test]
    #[ignore = "micro-benchmark; run with --ignored --nocapture"]
    fn bench_reading_order_traversal() {
        crate::gtk_test::run(|| {
            let n = 1_000u32;
            let list = NshView::new(1, ViewKind::Scroll);
            for i in 0..n {
                let cell = NshView::new(10 + i, ViewKind::View);
                // Pseudo-shuffled positions simulating recycled list cells.
                let row = (i.wrapping_mul(2654435761) >> 16) % n;
                cell.state_mut().frame = bounds(
                    point(px(0.0), px((row * 32) as f32)),
                    size(px(200.0), px(32.0)),
                );
                cell.insert_before(&list, None::<&gtk::Widget>);
            }

            // BEFORE: uncached full collect + sort + linear scan per step.
            let uncached_collect = |parent: &NshView| -> Vec<gtk::Widget> {
                let mut kids = Vec::new();
                let mut child = parent.first_child();
                while let Some(widget) = child {
                    child = widget.next_sibling();
                    let view = widget.clone().downcast::<NshView>().unwrap();
                    let origin = view.state().frame.origin;
                    kids.push((origin, widget));
                }
                nsh_core::scroll::reading_order(Axis::Vertical, &mut kids, |(origin, _)| *origin);
                kids.into_iter().map(|(_, w)| w).collect()
            };
            let t0 = std::time::Instant::now();
            let mut before_count = 0usize;
            let mut cur = uncached_collect(&list).into_iter().next();
            while let Some(w) = cur {
                before_count += 1;
                let kids = uncached_collect(&list);
                let pos = kids.iter().position(|x| x == &w).unwrap();
                cur = kids.get(pos + 1).cloned();
            }
            let before = t0.elapsed();

            // AFTER: cached AccessibleImpl traversal.
            super::bump_reading_order_epoch();
            let t1 = std::time::Instant::now();
            let mut after_count = 0usize;
            let mut at = list.first_accessible_child();
            while let Some(next) = at {
                after_count += 1;
                let cell = next.downcast::<NshView>().unwrap();
                at = cell.next_accessible_sibling();
            }
            let after = t1.elapsed();

            assert_eq!(before_count, n as usize);
            assert_eq!(after_count, n as usize);
            println!(
                "Linux GTK reading-order traversal (N={n}): before={before:?}, after={after:?}, speedup={:.1}x",
                before.as_secs_f64() / after.as_secs_f64()
            );
        });
    }

    #[test]
    fn snap_lands_on_device_pixels() {
        // At 1.6 a point is not a pixel: an inline chip Pango puts at
        // 441.6963 lands on 707 px, not 442 pt (707.2 px, resampled).
        let x = snap(441.6963, 1.6);
        assert_eq!(x * 1.6, (x * 1.6).round());
        assert!((x - 441.875).abs() < 1e-4);
        // Frames the core rounded to the grid stay where they are.
        assert_eq!(snap(16.25, 1.6), 16.25);
        assert_eq!(snap(0.625, 1.6), 0.625);
        // Whole scales round as before.
        assert_eq!(snap(10.4, 1.0), 10.0);
        assert_eq!(snap(10.3, 2.0), 10.5);
        assert_eq!(snap(-3.2, 1.0), -3.0);
    }

    #[test]
    fn exact_damage_moves_whole_dx_off_the_truncating_path() {
        // The path GTK 4.22 truncates: whole dx, fractional dy.
        let dx = exact_damage(10.0, 3.5);
        assert!(dx != dx.floor() && (dx - 10.0).abs() < 0.01);
        // Exact paths stay as they are.
        assert_eq!(exact_damage(10.0, 3.0), 10.0);
        assert_eq!(exact_damage(10.25, 3.5), 10.25);
        assert_eq!(exact_damage(-4.5, 0.0), -4.5);
    }

    #[test]
    fn gtk_overflow_tracks_clipping_and_outer_paint() {
        use std::sync::Arc;

        use nsh_core::{
            BorderStyle, BoxShadow, Color, Effects, MountItem, Outline, Points, ROOT_ID, ViewStyle,
        };

        use crate::gtk_test::{apply, run, surface, view};

        run(|| {
            let surface = surface();
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::Scroll,
                    },
                    MountItem::Create {
                        id: 4,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 4,
                        before: None,
                    },
                ],
            );
            let scroll = view(&surface, 2);
            let box_view = view(&surface, 4);
            assert_eq!(scroll.overflow(), gtk::Overflow::Hidden);
            assert_eq!(box_view.overflow(), gtk::Overflow::Visible);

            let hidden = ViewStyle {
                overflow_hidden: true,
                ..Default::default()
            };
            apply(
                &surface,
                &[MountItem::ViewStyle {
                    id: 4,
                    style: Box::new(hidden.clone()),
                }],
            );
            assert_eq!(box_view.overflow(), gtk::Overflow::Hidden);

            // An outset box-shadow paints outside bounds, so GTK must not clip it.
            let mut shadowed = hidden.clone();
            shadowed.effects = Some(Arc::new(Effects {
                box_shadows: vec![BoxShadow {
                    offset_x: Points(0.0),
                    offset_y: Points(4.0),
                    blur: Points(12.0),
                    spread: Points(0.0),
                    color: Color::rgba(0, 0, 0, 128),
                    inset: false,
                }],
                ..Effects::default()
            }));
            apply(
                &surface,
                &[MountItem::ViewStyle {
                    id: 4,
                    style: Box::new(shadowed),
                }],
            );
            assert_eq!(box_view.overflow(), gtk::Overflow::Visible);

            // A visible outline also paints outside bounds.
            let mut outlined = hidden;
            outlined.outline = Outline {
                width: Points(2.0),
                color: Color::rgba(0, 120, 255, 255),
                style: BorderStyle::Solid,
                offset: Points(2.0),
            };
            apply(
                &surface,
                &[MountItem::ViewStyle {
                    id: 4,
                    style: Box::new(outlined),
                }],
            );
            assert_eq!(box_view.overflow(), gtk::Overflow::Visible);
        });
    }

    /// The parent's border is red, the child over it blue.
    fn border_and_child(
        kind: ViewKind,
        style: impl Fn(&mut nsh_core::ViewStyle) + Send + 'static,
        hosted: bool,
        check: impl Fn(&dyn Fn(f32, f32) -> &'static str) + Send + 'static,
    ) {
        use nsh_core::{Color, EdgeInsets, MountItem, ROOT_ID, ViewStyle};

        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(move || {
            let surface = surface();
            let mut parent = ViewStyle::default();
            parent.borders.widths = EdgeInsets::all(px(10.0));
            parent.borders.colors = [Color::rgba(255, 0, 0, 255); 4];
            parent.background_color = Color::rgba(255, 255, 255, 255);
            style(&mut parent);
            let create = |id, kind, parent, at| {
                [
                    MountItem::Create { id, kind },
                    MountItem::Insert {
                        parent,
                        child: id,
                        before: None,
                    },
                    MountItem::Frame { id, frame: at },
                ]
            };
            apply(
                &surface,
                &create(2, kind, ROOT_ID, frame(20.0, 20.0, 100.0, 100.0)),
            );
            apply(
                &surface,
                &[MountItem::ViewStyle {
                    id: 2,
                    style: Box::new(parent),
                }],
            );
            // Over the left border and 10 points past it.
            let at = frame(-10.0, 30.0, 60.0, 40.0);
            let child: gtk::Widget = if hosted {
                let area = gtk::DrawingArea::new();
                area.set_draw_func(|_, cx, _, _| {
                    cx.set_source_rgb(0.0, 0.0, 1.0);
                    let _ = cx.paint();
                });
                view(&surface, 2).set_native(&area, frame(0.0, 0.0, 100.0, 100.0));
                area.upcast()
            } else {
                apply(&surface, &create(4, ViewKind::View, 2, at));
                let blue = ViewStyle {
                    background_color: Color::rgba(0, 0, 255, 255),
                    ..Default::default()
                };
                apply(
                    &surface,
                    &[MountItem::ViewStyle {
                        id: 4,
                        style: Box::new(blue),
                    }],
                );
                view(&surface, 4).upcast()
            };
            let window = show(&surface);
            assert!(wait_until(|| child.width() > 0), "the views are laid out");
            let snapshot = gtk::Snapshot::new();
            surface.root.draw(&snapshot);
            let area = gtk::graphene::Rect::new(0.0, 0.0, 200.0, 200.0);
            let texture = window
                .renderer()
                .expect("a shown window has a renderer")
                .render_texture(snapshot.to_node().expect("a drawing"), Some(&area));
            let mut downloader = gtk::gdk::TextureDownloader::new(&texture);
            downloader.set_format(gtk::gdk::MemoryFormat::R8g8b8a8Premultiplied);
            let (bytes, stride) = downloader.download_bytes();
            // The color at a point of the parent.
            check(&|x, y| {
                let i = (y + 20.0) as usize * stride + (x + 20.0) as usize * 4;
                match bytes[i..i + 3] {
                    [255, 0, 0] => "red",
                    [0, 0, 255] => "blue",
                    [0, 255, 0] => "green",
                    _ => "other",
                }
            });
            window.destroy();
        });
    }

    /// Square, rounded and continuous corners.
    const CORNERS: [(f32, bool); 3] = [(0.0, false), (20.0, false), (20.0, true)];

    /// As in CSS, a child placed over its parent's border covers it, and the
    /// parent's outline is over both.
    #[test]
    fn a_child_over_the_border_covers_it() {
        for (radius, continuous) in CORNERS {
            border_and_child(
                ViewKind::View,
                move |s| {
                    s.border_radius = px(radius);
                    s.continuous_corners = continuous;
                    s.outline = nsh_core::Outline {
                        width: px(4.0),
                        color: nsh_core::Color::rgba(0, 255, 0, 255),
                        style: nsh_core::BorderStyle::Solid,
                        offset: px(0.0),
                    };
                },
                false,
                move |color| {
                    let case = format!("radius {radius}, continuous {continuous}");
                    assert_eq!(color(5.0, 50.0), "blue", "the border under it, {case}");
                    assert_eq!(color(-7.0, 50.0), "blue", "past the border, {case}");
                    assert_eq!(color(-2.0, 50.0), "green", "the outline, {case}");
                    assert_eq!(color(5.0, 25.0), "red", "the border beside it, {case}");
                },
            );
        }
    }

    /// A view that clips its children clips them to its border box: its
    /// border stays over them.
    #[test]
    fn a_clipped_child_stays_under_the_border() {
        for (radius, continuous) in CORNERS {
            border_and_child(
                ViewKind::View,
                move |s| {
                    s.overflow_hidden = true;
                    s.border_radius = px(radius);
                    s.continuous_corners = continuous;
                },
                false,
                move |color| {
                    let case = format!("radius {radius}, continuous {continuous}");
                    assert_eq!(color(5.0, 50.0), "red", "the border, {case}");
                    assert_eq!(color(15.0, 50.0), "blue", "the child inside, {case}");
                    assert_ne!(color(-7.0, 50.0), "blue", "clipped, {case}");
                },
            );
        }
        border_and_child(
            ViewKind::Scroll,
            |_| {},
            false,
            |color| {
                assert_eq!(color(5.0, 50.0), "red", "a scroll view's border");
                assert_eq!(color(15.0, 50.0), "blue", "a scroll view's content");
            },
        );
    }

    /// The GTK widget of a video, a web view or a native component is as
    /// large as its view: the border stays over it.
    #[test]
    fn a_widget_that_fills_its_view_stays_under_the_border() {
        for kind in [ViewKind::Native, ViewKind::Video, ViewKind::WebView] {
            border_and_child(
                kind,
                |_| {},
                true,
                move |color| {
                    assert_eq!(color(5.0, 50.0), "red", "{kind:?}: the border");
                    assert_eq!(color(50.0, 50.0), "blue", "{kind:?}: the widget");
                },
            );
        }
    }

    #[test]
    fn same_parent_reorder_keeps_child_mapped_and_updates_order() {
        use std::{cell::Cell, rc::Rc};

        use nsh_core::{MountItem, ROOT_ID};

        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            let surface = surface();
            let window = show(&surface);
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::View,
                    },
                    MountItem::Create {
                        id: 4,
                        kind: ViewKind::View,
                    },
                    MountItem::Create {
                        id: 6,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 4,
                        before: None,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 6,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: frame(0.0, 0.0, 50.0, 20.0),
                    },
                    MountItem::Frame {
                        id: 4,
                        frame: frame(0.0, 20.0, 50.0, 20.0),
                    },
                    MountItem::Frame {
                        id: 6,
                        frame: frame(0.0, 40.0, 50.0, 20.0),
                    },
                ],
            );
            let child6 = view(&surface, 6);
            assert!(wait_until(|| child6.is_mapped()));

            let unmaps = Rc::new(Cell::new(0u32));
            let count = unmaps.clone();
            child6.connect_unmap(move |_| count.set(count.get() + 1));

            // Reorder child 6 before child 2 inside the same parent.
            apply(
                &surface,
                &[MountItem::Insert {
                    parent: ROOT_ID,
                    child: 6,
                    before: Some(2),
                }],
            );
            let ids = || -> Vec<u32> {
                surface
                    .root
                    .child_views()
                    .into_iter()
                    .map(|v| v.id())
                    .collect()
            };
            assert_eq!(ids(), [6, 2, 4]);
            assert_eq!(unmaps.get(), 0, "same-parent reorder must not unmap child");

            // Re-inserting in the exact same position is a no-op.
            apply(
                &surface,
                &[MountItem::Insert {
                    parent: ROOT_ID,
                    child: 6,
                    before: Some(2),
                }],
            );
            assert_eq!(ids(), [6, 2, 4]);
            assert_eq!(unmaps.get(), 0);
            window.destroy();
        });
    }

    #[test]
    fn viewport_culling_skips_offscreen_rows_and_tracks_overflow() {
        use super::{ClipRect, child_clip_rect};

        crate::gtk_test::run(|| {
            let clip = ClipRect::new(0.0, 0.0, 300.0, 400.0);

            let visible = NshView::new(2, ViewKind::View);
            visible.state_mut().frame =
                bounds(point(px(0.0), px(120.0)), size(px(300.0), px(40.0)));
            let (child_clip, culled) = child_clip_rect(&visible, clip, 0.0, 0.0, None);
            assert!(!culled);
            assert_eq!(child_clip, Some(ClipRect::new(0.0, -120.0, 300.0, 280.0)));

            let offscreen = NshView::new(4, ViewKind::View);
            offscreen.state_mut().frame =
                bounds(point(px(0.0), px(2000.0)), size(px(300.0), px(40.0)));
            let (child_clip, culled) = child_clip_rect(&offscreen, clip, 0.0, 0.0, None);
            assert!(culled);
            assert!(child_clip.is_none());

            // Once scrolled down so y=2000 enters the viewport, it is no longer culled.
            let (_, culled) = child_clip_rect(&offscreen, clip, 0.0, 1800.0, None);
            assert!(!culled);

            // An offscreen row whose overflow extent reaches back into the viewport is kept.
            offscreen.state_mut().overflow = Some(bounds(
                point(px(0.0), px(-1900.0)),
                size(px(300.0), px(1940.0)),
            ));
            let (_, culled) = child_clip_rect(&offscreen, clip, 0.0, 0.0, None);
            assert!(!culled);
        });
    }

    #[test]
    fn stopping_a_bounce_restores_the_allocated_position() {
        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};
        use nsh_core::{KeyframeAnimation, Keyframes, MountItem, ROOT_ID, ViewStyle};

        run(|| {
            let surface = surface();
            let window = show(&surface);
            let style = |animation| MountItem::ViewStyle {
                id: 2,
                style: Box::new(ViewStyle {
                    animation,
                    continuous_corners: true,
                    ..Default::default()
                }),
            };
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: frame(10.0, 50.0, 40.0, 40.0),
                    },
                    style(Some(KeyframeAnimation::new(Keyframes::Bounce))),
                ],
            );
            let child = view(&surface, 2);
            let y = || {
                child
                    .compute_point(&surface.root, &gtk::graphene::Point::new(0.0, 0.0))
                    .unwrap()
                    .y()
            };
            assert!(wait_until(|| child.width() == 40 && y() < 48.0));
            let mut env = surface.environment.get();
            env.reduce_motion = true;
            surface.environment.set(env);
            apply(&surface, &[style(None)]);
            assert!(wait_until(|| (y() - 50.0).abs() < 0.01));
            window.destroy();
        });
    }

    #[test]
    fn spin_and_pulse_keyframes_tick_without_parent_reallocation() {
        use nsh_core::{KeyframeAnimation, Keyframes, MountItem, ROOT_ID, ViewStyle};

        use super::allocations;
        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            let surface = surface();
            let window = show(&surface);
            let spin_style = ViewStyle {
                animation: Some(KeyframeAnimation::new(Keyframes::Spin)),
                ..Default::default()
            };
            let pulse_style = ViewStyle {
                animation: Some(KeyframeAnimation::new(Keyframes::Pulse)),
                ..Default::default()
            };
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::View,
                    },
                    MountItem::Create {
                        id: 4,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 4,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: frame(10.0, 10.0, 20.0, 20.0),
                    },
                    MountItem::Frame {
                        id: 4,
                        frame: frame(40.0, 10.0, 20.0, 20.0),
                    },
                    MountItem::ViewStyle {
                        id: 2,
                        style: Box::new(spin_style),
                    },
                    MountItem::ViewStyle {
                        id: 4,
                        style: Box::new(pulse_style),
                    },
                ],
            );
            let spinner = view(&surface, 2);
            let pulser = view(&surface, 4);
            assert!(wait_until(|| spinner.width() == 20 && pulser.width() == 20));

            let before = allocations();
            let now = gtk::glib::monotonic_time() as f64 / 1000.0;
            crate::transition::step_for_test(&spinner, now + 250.0);
            crate::transition::step_for_test(&pulser, now + 250.0);
            assert!(spinner.uses_draw_extra());
            let until = std::time::Instant::now() + std::time::Duration::from_millis(50);
            wait_until(|| std::time::Instant::now() >= until);
            assert_eq!(
                allocations(),
                before,
                "spin and pulse ticks must not trigger GTK parent allocation"
            );
            window.destroy();
        });
    }

    #[test]
    #[ignore = "micro-benchmark; run with --ignored --nocapture"]
    fn bench_linux_reorder_and_culling() {
        use std::time::Instant;

        use gtk::prelude::WidgetExt;
        use nsh_core::{MountItem, ROOT_ID, ViewKind, ViewStyle};

        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            let n = 1_500u32;
            let surface = surface();
            let window = show(&surface);
            let mut items = Vec::with_capacity(n as usize * 16 + 6);
            items.push(MountItem::Create {
                id: 2,
                kind: ViewKind::Scroll,
            });
            items.push(MountItem::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            });
            items.push(MountItem::Frame {
                id: 2,
                frame: frame(0.0, 0.0, 400.0, 400.0),
            });
            let row_style = ViewStyle {
                background_color: nsh_core::Color::from(nsh_core::Hsla::blue()),
                opacity: 1.0,
                ..Default::default()
            };
            for i in 0..n {
                let row_id = 10 + i * 5;
                items.push(MountItem::Create {
                    id: row_id,
                    kind: ViewKind::View,
                });
                items.push(MountItem::Insert {
                    parent: 2,
                    child: row_id,
                    before: None,
                });
                items.push(MountItem::Frame {
                    id: row_id,
                    frame: frame(0.0, i as f32 * 40.0, 400.0, 38.0),
                });
                items.push(MountItem::ViewStyle {
                    id: row_id,
                    style: Box::new(row_style.clone()),
                });
                for c in 1..=4u32 {
                    let cid = row_id + c;
                    items.push(MountItem::Create {
                        id: cid,
                        kind: ViewKind::View,
                    });
                    items.push(MountItem::Insert {
                        parent: row_id,
                        child: cid,
                        before: None,
                    });
                    items.push(MountItem::Frame {
                        id: cid,
                        frame: frame((c - 1) as f32 * 90.0, 4.0, 80.0, 30.0),
                    });
                    items.push(MountItem::ViewStyle {
                        id: cid,
                        style: Box::new(row_style.clone()),
                    });
                }
            }
            apply(&surface, &items);
            let scroll = view(&surface, 2);
            let last = view(&surface, 10 + (n - 1) * 5 + 4);
            assert!(wait_until(|| last.is_mapped() && last.width() == 80));

            // 1. Snapshot culling benchmark (before reorder): count total GSK nodes emitted for 1,500 rows with vs without viewport clip.
            fn count_gsk_nodes(node: &gtk::gsk::RenderNode) -> usize {
                if let Ok(c) = node.clone().downcast::<gtk::gsk::ContainerNode>() {
                    (0..c.n_children())
                        .map(|i| count_gsk_nodes(&c.child(i)))
                        .sum::<usize>()
                        + 1
                } else if let Ok(c) = node.clone().downcast::<gtk::gsk::ClipNode>() {
                    count_gsk_nodes(&c.child()) + 1
                } else if let Ok(c) = node.clone().downcast::<gtk::gsk::RoundedClipNode>() {
                    count_gsk_nodes(&c.child()) + 1
                } else if let Ok(c) = node.clone().downcast::<gtk::gsk::TransformNode>() {
                    count_gsk_nodes(&c.child()) + 1
                } else if let Ok(c) = node.clone().downcast::<gtk::gsk::OpacityNode>() {
                    count_gsk_nodes(&c.child()) + 1
                } else {
                    1
                }
            }
            let invalidate_rows = || {
                for i in 0..n {
                    view(&surface, 10 + i * 5).queue_draw();
                }
            };

            let mut culled_nodes = 0usize;
            let t2 = Instant::now();
            for _ in 0..10 {
                invalidate_rows();
                let snap = gtk::Snapshot::new();
                scroll.draw(&snap);
                culled_nodes = snap.to_node().as_ref().map_or(0, count_gsk_nodes);
            }
            let culled_snap = t2.elapsed() / 10;

            let mut unculled_nodes = 0usize;
            let t3 = Instant::now();
            for _ in 0..10 {
                invalidate_rows();
                let snap = gtk::Snapshot::new();
                scroll.snapshot_children(&snap);
                unculled_nodes = snap.to_node().as_ref().map_or(0, count_gsk_nodes);
            }
            let unculled_snap = t3.elapsed() / 10;

            // 2. Reorder benchmark: before (unparent + insert_before) vs after (in-place MountItem::Insert).
            let mut reverse_ops = Vec::with_capacity(n as usize);
            let mut anchor = Some(10u32);
            for i in (1..n).rev() {
                let id = 10 + i * 5;
                reverse_ops.push(MountItem::Insert {
                    parent: 2,
                    child: id,
                    before: anchor,
                });
                anchor = Some(id);
            }

            let t0 = Instant::now();
            let mut before_anchor: Option<NshView> = Some(view(&surface, 10));
            for i in (1..n).rev() {
                let child = view(&surface, 10 + i * 5);
                child.unparent();
                child.insert_before(&scroll, before_anchor.as_ref());
                before_anchor = Some(child);
            }
            let unparent_reorder = t0.elapsed();

            let t1 = Instant::now();
            apply(&surface, &reverse_ops);
            let inplace_reorder = t1.elapsed();

            eprintln!(
                "bench_linux_reorder_and_culling ({n} rows × 5 views = {} widgets): reorder unparent={:.2}ms vs in_place={:.2}ms ({:.1}x); snapshot unculled={:.2}ms ({unculled_nodes} gsk nodes) vs culled={:.2}ms ({culled_nodes} gsk nodes) ({:.1}x)",
                n * 5,
                unparent_reorder.as_secs_f64() * 1e3,
                inplace_reorder.as_secs_f64() * 1e3,
                unparent_reorder.as_secs_f64() / inplace_reorder.as_secs_f64().max(1e-9),
                unculled_snap.as_secs_f64() * 1e3,
                culled_snap.as_secs_f64() * 1e3,
                unculled_snap.as_secs_f64() / culled_snap.as_secs_f64().max(1e-9),
            );
            window.destroy();
        });
    }
}

/// How many blank widgets [`warm_spares`] keeps ready.
const SPARE_TARGET: usize = 256;
/// How long one idle pass of [`warm_spares`] may make widgets for.
const SPARE_SLICE: std::time::Duration = std::time::Duration::from_micros(500);

#[derive(Default)]
struct Spare {
    views: Vec<NshView>,
    scheduled: bool,
}

thread_local! {
    /// Blank widgets made while the main thread is idle. Making a GTK widget
    /// (its CSS node and accessibility context) is most of a view's mount
    /// cost, about 2.5 us each; a first frame of a thousand views otherwise
    /// pays it all at once on the main thread, while the engine was building
    /// that frame on its own thread and the main thread had nothing to do.
    static SPARE: RefCell<Spare> = RefCell::new(Spare::default());
}

/// Tops the spare widgets up to [`SPARE_TARGET`] at low priority, in
/// slices of [`SPARE_SLICE`], so frames and input always go first.
pub(crate) fn warm_spares() {
    let schedule = SPARE.with_borrow_mut(|spare| {
        let needed = spare.views.len() < SPARE_TARGET && !spare.scheduled;
        spare.scheduled |= needed;
        needed
    });
    if !schedule {
        return;
    }
    glib::idle_add_local_full(glib::Priority::LOW, || {
        let started = std::time::Instant::now();
        loop {
            let full = SPARE.with_borrow(|spare| spare.views.len() >= SPARE_TARGET);
            if full {
                SPARE.with_borrow_mut(|spare| spare.scheduled = false);
                return glib::ControlFlow::Break;
            }
            let view = NshView::blank();
            SPARE.with_borrow_mut(|spare| spare.views.push(view));
            if started.elapsed() >= SPARE_SLICE {
                return glib::ControlFlow::Continue;
            }
        }
    });
}

/// The spare widgets ready now.
#[cfg(test)]
pub(crate) fn spare_count() -> usize {
    SPARE.with_borrow(|spare| spare.views.len())
}

/// Drops the spare widgets, as before the first idle pass.
#[cfg(test)]
pub(crate) fn drop_spares() {
    SPARE.with_borrow_mut(|spare| spare.views.clear());
}

/// Runs the main loop until [`warm_spares`] filled the spares.
#[cfg(test)]
pub(crate) fn fill_spares() {
    warm_spares();
    let context = glib::MainContext::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while spare_count() < SPARE_TARGET && std::time::Instant::now() < deadline {
        context.iteration(false);
    }
}
