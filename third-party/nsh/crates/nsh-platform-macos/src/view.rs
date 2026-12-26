//! `NshView`: the AppKit view of one node.
//!
//! The core lays everything out, so a view never measures itself: it sits
//! at the frame the core gave it ([`NshView::place`]: the frame's origin,
//! a sticky shift, mirrored lists, and the view's transform on its layer).
//! Views are flipped (y down) and layer-backed; scroll views move their
//! children by the bounds origin of their [`container`](NshView::container)
//! (as `NSClipView` scrolls), so a scroll is one call.
//!
//! What a view looks like is mostly Core Animation: its layer's background,
//! corners, border and shadow, and sublayers for the rest
//! ([`crate::decor`]). Every view uses `updateLayer` and gets no backing
//! store; text and canvas drawings (CoreText / Core Graphics) go into a
//! content sublayer whose delegate draws them (`drawLayer:inContext:`,
//! [`NshView::redraw`]).
//!
//! Children are subviews of the view, or of its container when it has one:
//! scroll views always do, and a view that clips its children and casts a
//! shadow does (clipping a layer clips its shadow too). Native AppKit views
//! a view hosts (a text field, a header) are [`ViewState::natives`]: they
//! sit above the children, at their own rectangles.
//!
//! A child appended without a sibling to go below goes below the lowest
//! subview that is not ours ([`is_ours`]: a hosted AppKit view, or one a
//! host app added itself), which a scan of the subviews finds. Each view of
//! ours that holds subviews ([`ViewObj`], [`Container`]) remembers whether
//! one that may not stay ours can have come in since a scan last found none
//! (AppKit's `didAddSubview:`, and `setSubviews:` and `replaceSubview:with:`
//! whatever they bring); until then appends skip the scan, so appending N
//! children no longer scans N² subviews ([`first_foreign`]). Removals keep
//! the mark: the next append scans once.
//!
//! The root view of a surface takes every mouse event over an app's view
//! (`hitTest:`) and hands it to [`crate::input`], which picks the view
//! itself (transforms, `overflow`, `pointerEvents`, hit slop); hosted
//! native views get their own events.

use std::{
    cell::{Cell, Ref, RefCell, RefMut},
    rc::Weak,
    sync::LazyLock,
};

#[cfg(feature = "terminal")]
use nsh_core::Size;
use nsh_core::{
    Bounds, EventMask, Matrix, NodeId, PointerEvents, Points, ROOT_ID, ViewKind, ViewProps,
    ViewStyle,
    animation::AnimValues,
    desktop::MenuRole,
    geometry::{Point, point},
};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSDragOperation, NSDraggingDestination, NSDraggingInfo,
    NSEvent, NSEventType, NSResponder, NSTextInputClient, NSTextInputContext, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSViewLayerContentsRedrawPolicy, NSWindowOrderingMode,
};
use objc2_core_foundation::{CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGContext;
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSObject, NSObjectProtocol, NSPoint,
    NSRange, NSRect, NSSize, NSString,
};
use objc2_quartz_core::{CALayer, CALayerDelegate, CATransform3D, kCAGravityBottomLeft};

use crate::surface::Surface;

/// Scroll position and extent of a [`ViewKind::Scroll`] view.
#[derive(Debug, Clone)]
pub(crate) struct ScrollState {
    /// Current offset (points; content coordinates of the viewport's top
    /// left).
    pub(crate) x: f32,
    /// Vertical offset.
    pub(crate) y: f32,
    /// Size of the scrollable content (unzoomed).
    pub(crate) content: (f32, f32),
    /// How far a zoomable scroll view is zoomed (1 for the others): its
    /// container's bounds are its size over it, so AppKit draws, hit tests
    /// and converts the children zoomed.
    pub(crate) zoom: f32,
    /// Scrolls horizontally.
    pub(crate) horizontal: bool,
    /// Shows the scroll indicator.
    pub(crate) indicator: bool,
    /// How it scrolls (paging, snapping, insets...).
    pub(crate) behavior: nsh_core::ScrollBehavior,
    /// Scrolls the core asked for (`ScrollBy`, `scrollTo`) that were
    /// applied: reported with each offset.
    pub(crate) applied: u32,
    /// The sticky cells: (cell, start, end). Shared, so pinning them on
    /// every scroll frame takes the list without copying it.
    pub(crate) sticky: std::rc::Rc<[nsh_core::StickyCell]>,
    /// A horizontal list laid out right to left: children are placed
    /// mirrored (offsets stay left to right).
    pub(crate) mirrored: bool,
    /// Gestures, glides and the indicator ([`crate::scroll`]).
    pub(crate) live: crate::scroll::Live,
}

impl Default for ScrollState {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            content: (0.0, 0.0),
            // Unzoomed: a zoom of 0 would scale the content away.
            zoom: 1.0,
            horizontal: false,
            indicator: false,
            behavior: Default::default(),
            applied: 0,
            sticky: Default::default(),
            mirrored: false,
            live: Default::default(),
        }
    }
}

impl ScrollState {
    /// The largest offsets (of the zoomed content).
    pub(crate) fn max(&self, viewport: (f32, f32)) -> (f32, f32) {
        let inset = self.behavior.content_inset.map(|v| v.0);
        (
            (self.content.0 * self.zoom + inset.left + inset.right - viewport.0).max(0.0),
            (self.content.1 * self.zoom + inset.top + inset.bottom - viewport.1).max(0.0),
        )
    }
}

/// A native AppKit view a view hosts at `rect` (view coordinates).
#[derive(Debug, Clone)]
pub(crate) struct Native {
    /// The view (a subview of the node's view, or of its container when
    /// `above` is set).
    pub(crate) view: Retained<NSView>,
    /// Where it goes.
    pub(crate) rect: Bounds<Points>,
    /// The child it is hosted directly above in the node's container (a
    /// lifted input's pad), or `None` for a subview of the node's view.
    /// Weak: that child is the root of the subtree holding the input, so a
    /// strong reference here would keep the whole subtree, the input and
    /// its state included, alive after the child is deleted, and the
    /// input's drop, which forgets this entry, would never run (#4473).
    pub(crate) above: Option<objc2::rc::Weak<NSView>>,
}

/// Shared default [`ViewStyle`] returned by [`ViewState::style`] before any
/// non-default style is mounted.
static DEFAULT_STYLE: LazyLock<ViewStyle> = LazyLock::new(ViewStyle::default);
/// Shared default [`ViewProps`] returned by [`ViewState::props`] before any
/// non-default props are mounted.
static DEFAULT_PROPS: LazyLock<ViewProps> = LazyLock::new(ViewProps::default);
/// Shared default [`AnimValues`] returned by [`ViewState::anim`] when no
/// native animation targets the view.
static DEFAULT_ANIM: LazyLock<AnimValues> = LazyLock::new(AnimValues::default);

/// Everything the mounter set on one view.
///
/// Every view allocates one inside its AppKit `NshView`, so optional or
/// non-default state (`style`, `props`, `anim`, `text`, `scroll`, `image`,
/// `canvas`, `shader`, `gpu`, `natives`, `overflow`, `live`, `decor`,
/// `access`) is allocated lazily behind `Option<Box<_>>`.
pub(crate) struct ViewState {
    /// Node id.
    pub(crate) id: NodeId,
    /// What it is.
    pub(crate) kind: ViewKind,
    /// Frame in the parent (points).
    pub(crate) frame: Bounds<Points>,
    /// Visual style (`None` while identical to [`ViewStyle::default`]).
    pub(crate) style: Option<Box<ViewStyle>>,
    /// Native animation values (`None` while inactive / default).
    pub(crate) anim: Option<Box<AnimValues>>,
    /// Events JS listens to.
    pub(crate) events: EventMask,
    /// Touch, accessibility and test properties (`None` while default).
    pub(crate) props: Option<Box<ViewProps>>,
    /// States to report (`TrackStates`), and the current ones.
    pub(crate) tracked: u16,
    /// Current interaction states (pressed, hovered, focused).
    pub(crate) states: u16,
    /// Extra translation (sticky list cells, screen transitions).
    pub(crate) shift: (f32, f32),
    /// Extra opacity (screen and modal transitions).
    pub(crate) fade: f32,
    /// A modal retained only for its exit animation, outside keyboard navigation.
    pub(crate) modal_exiting: bool,
    /// Hidden by navigation (a screen under the top one, a header item
    /// other than the `header`), whatever its style says
    /// ([`NshView::sync_hidden`]).
    pub(crate) nav_hidden: bool,
    /// Scroll state (scroll views). Boxed, as the image, canvas and
    /// shader states: few views have one, and every view's state is
    /// allocated with its AppKit view.
    pub(crate) scroll: Option<Box<ScrollState>>,
    /// Text content (text views).
    pub(crate) text: Option<Box<crate::text::DrawnText>>,
    /// Image content (image views).
    pub(crate) image: Option<Box<crate::image::ImageState>>,
    /// Canvas content.
    pub(crate) canvas: Option<Box<crate::canvas::CanvasState>>,
    /// What a shader draws under the children ([`crate::shader`]).
    pub(crate) shader: Option<Box<crate::shader::ShaderState>>,
    /// What a GPU view's renderer draws under the children
    /// ([`crate::gpu_view`]).
    pub(crate) gpu: Option<Box<crate::gpu_view::GpuState>>,
    /// Text field (input views).
    pub(crate) input: Option<std::rc::Rc<crate::text_input::InputState>>,
    /// Inputs in this subtree, including this view: their drawing needs
    /// AppKit's scroll geometry to follow the live offset.
    pub(crate) input_count: u32,
    /// Hosted AppKit views (`None` when the view hosts none). Boxed so views
    /// without hosted native controls pay 8 B instead of 24 B inline.
    #[allow(clippy::box_collection)]
    pub(crate) natives: Option<Box<Vec<Native>>>,
    /// The area descendants cover outside the bounds (`MountItem::Overflow`):
    /// hit testing looks there too.
    pub(crate) overflow: Option<Box<Bounds<Points>>>,
    /// Running layout / style transitions and keyframes.
    pub(crate) live: Option<Box<crate::transition::Live>>,
    /// The layers decoration added ([`crate::decor`]), allocated on first use.
    pub(crate) decor: Option<Box<crate::decor::Decor>>,
    /// What accessibility last gave AppKit, allocated on first use.
    pub(crate) access: Option<Box<crate::access::Applied>>,
}

// Keeps per-view state compact (see `ViewState` and `Ivars`).
const _: () = assert!(std::mem::size_of::<ViewState>() <= 256);

impl ViewState {
    pub(crate) fn new(id: NodeId, kind: ViewKind) -> Self {
        ViewState {
            modal_exiting: false,
            nav_hidden: false,
            id,
            kind,
            frame: Bounds::default(),
            style: None,
            anim: None,
            events: EventMask::default(),
            props: None,
            tracked: 0,
            states: 0,
            shift: (0.0, 0.0),
            fade: 1.0,
            scroll: matches!(kind, ViewKind::Scroll).then(Box::default),
            text: None,
            image: None,
            canvas: None,
            shader: None,
            gpu: None,
            input: None,
            input_count: u32::from(kind == ViewKind::Input),
            natives: None,
            overflow: None,
            live: None,
            decor: None,
            access: None,
        }
    }

    /// The shared default [`ViewStyle`].
    pub(crate) fn default_style() -> &'static ViewStyle {
        &DEFAULT_STYLE
    }

    /// The shared default [`ViewProps`].
    pub(crate) fn default_props() -> &'static ViewProps {
        &DEFAULT_PROPS
    }

    /// Its visual style, falling back to the shared default without allocating.
    pub(crate) fn style(&self) -> &ViewStyle {
        self.style.as_deref().unwrap_or(&DEFAULT_STYLE)
    }

    /// Its boxed visual style for APIs that take `&mut Box<ViewStyle>`.
    pub(crate) fn style_box_mut(&mut self) -> &mut Box<ViewStyle> {
        self.style.get_or_insert_with(Box::default)
    }

    /// Its props, falling back to the shared default without allocating.
    pub(crate) fn props(&self) -> &ViewProps {
        self.props.as_deref().unwrap_or(&DEFAULT_PROPS)
    }

    /// Its props for mutation, allocating on first write.
    pub(crate) fn props_mut(&mut self) -> &mut ViewProps {
        self.props.get_or_insert_with(Box::default)
    }

    /// Its active native animation values, falling back to the shared default.
    pub(crate) fn anim(&self) -> &AnimValues {
        self.anim.as_deref().unwrap_or(&DEFAULT_ANIM)
    }

    /// Updates active native animation values, freeing the box once cleared.
    pub(crate) fn set_anim(&mut self, values: AnimValues) {
        if values == *DEFAULT_ANIM {
            self.anim = None;
        } else {
            **self.anim.get_or_insert_with(Box::default) = values;
        }
    }

    /// Its hosted native AppKit views.
    pub(crate) fn natives(&self) -> &[Native] {
        self.natives.as_deref().map_or(&[], Vec::as_slice)
    }

    /// Its hosted native AppKit views for mutation, allocating on first insert.
    pub(crate) fn natives_mut(&mut self) -> &mut Vec<Native> {
        self.natives.get_or_insert_with(Box::default)
    }

    /// Its descendant overflow bounds (`MountItem::Overflow`).
    pub(crate) fn overflow(&self) -> Option<Bounds<Points>> {
        self.overflow.as_deref().copied()
    }

    /// Its decoration state, if any has been applied.
    pub(crate) fn decor(&self) -> Option<&crate::decor::Decor> {
        self.decor.as_deref()
    }

    /// Its decoration state for mutation, allocating on first write.
    pub(crate) fn decor_mut(&mut self) -> &mut crate::decor::Decor {
        self.decor.get_or_insert_with(Box::default)
    }

    /// Its accessibility state, if any has been written to AppKit.
    pub(crate) fn access(&self) -> Option<&crate::access::Applied> {
        self.access.as_deref()
    }

    /// Its accessibility state for mutation, allocating on first write.
    pub(crate) fn access_mut(&mut self) -> &mut crate::access::Applied {
        self.access.get_or_insert_with(Box::default)
    }

    /// The opacity it is drawn with.
    pub(crate) fn opacity(&self) -> f32 {
        let style = self.style();
        let live = self.live.as_ref().map_or(1.0, |l| l.opacity());
        // `filter: opacity()` scales it like the property.
        let filters = style.effects.as_ref().map_or(1.0, |e| {
            e.filters
                .iter()
                .map(|f| match *f {
                    nsh_core::Filter::Opacity(o) => o,
                    _ => 1.0,
                })
                .product()
        });
        self.anim().opacity.unwrap_or(style.opacity) * self.fade * live * filters
    }

    /// Its borders, with an animated color.
    pub(crate) fn borders(&self) -> nsh_core::Borders {
        let mut b = self.style().borders;
        if let Some(c) = self.anim().border_color {
            b.colors = [c; 4];
        }
        b
    }

    /// Its box's background color, animated or not: none when
    /// `backgroundClip: "text"` paints it inside its text instead
    /// ([`Self::text_background`]).
    pub(crate) fn background(&self) -> nsh_core::Color {
        if self.clips_background_to_text() {
            return nsh_core::Color::TRANSPARENT;
        }
        self.anim()
            .background
            .unwrap_or(self.style().background_color)
    }

    /// Whether `backgroundClip: "text"` paints its background (color and
    /// gradients) inside its text's glyphs instead of its box.
    pub(crate) fn clips_background_to_text(&self) -> bool {
        self.style()
            .effects
            .as_deref()
            .is_some_and(|e| e.background_clip_text)
    }

    /// The background color and gradients (top first) its text's glyphs
    /// show, under `backgroundClip: "text"`.
    pub(crate) fn text_background(&self) -> Option<(nsh_core::Color, &[nsh_core::Gradient])> {
        let style = self.style();
        let effects = style
            .effects
            .as_deref()
            .filter(|e| e.background_clip_text)?;
        let color = self.anim().background.unwrap_or(style.background_color);
        Some((color, &effects.background_images[..]))
    }

    /// True if its children are clipped to its rounded bounds: by its
    /// `overflow`, its kind, or a shared element's move
    /// ([`nsh_core::transition::Live::clips_content`]).
    pub(crate) fn clips(&self) -> bool {
        self.style().overflow_hidden
            || matches!(
                self.kind,
                ViewKind::Scroll | ViewKind::Image | ViewKind::Stack | ViewKind::Input
            )
            || self.live.as_ref().is_some_and(|l| l.clips_content())
    }

    /// While a shared element's move scales its children
    /// ([`nsh_core::transition::Live::content_scale`]): their scale and
    /// where their top left corner goes, at its current frame. Never for
    /// a scroll view, whose container's sublayer transform shows its
    /// offset.
    pub(crate) fn content_scale(&self) -> Option<(f32, nsh_core::geometry::Point<Points>)> {
        if self.scroll.is_some() {
            return None;
        }
        self.live.as_ref()?.content_scale(self.frame.size)
    }

    /// True if it draws content into its content layer (text, canvas).
    pub(crate) fn draws(&self) -> bool {
        self.text.is_some() || self.canvas.is_some()
    }

    /// Its transform (static entries, overridden by animated ones) around
    /// its transform origin, as a row-vector matrix about its top left
    /// corner (the layer's anchor), or `None` when it has none.
    pub(crate) fn transform(&self) -> Option<Matrix> {
        let style = self.style();
        let t = &style.transform;
        let anim = self.anim.as_deref();
        let animated = anim.is_some_and(|a| a.transform.iter().any(Option::is_some));
        let extra = self.live.as_ref().and_then(|l| l.extra());
        if extra.is_none() && (t.ops().is_empty() || (!animated && t.is_identity())) {
            return None;
        }
        let (w, h) = (self.frame.size.width.0, self.frame.size.height.0);
        let mut m = t.matrix(|i| anim.and_then(|a| a.transform.get(i).copied().flatten()));
        if let Some(extra) = extra {
            m = crate::transition::apply_extra(extra, m, h);
        }
        let o = style.transform_origin;
        let at = |len: nsh_core::geometry::DefiniteLength, side: f32| {
            len.to_points(
                nsh_core::geometry::AbsoluteLength::Points(Points(side)),
                nsh_core::geometry::REM_SIZE,
            )
            .0 as f64
        };
        let (ox, oy, oz) = (at(o.x, w), at(o.y, h), o.z.0 as f64);
        // To the origin, transform, and back (row vectors).
        Some(
            translation(-ox, -oy, -oz)
                .mul(&m)
                .mul(&translation(ox, oy, oz)),
        )
    }
}

/// A translation matrix (row vectors, as Core Animation).
pub(crate) fn translation(x: f64, y: f64, z: f64) -> Matrix {
    let mut m = Matrix::IDENTITY;
    (m.0[12], m.0[13], m.0[14]) = (x, y, z);
    m
}

/// Where `(x, y)` of the plane lands under row-vector transform `m` (`None` behind the viewer).
#[cfg(feature = "terminal")]
pub(crate) fn map_point(m: &Matrix, x: f32, y: f32) -> Option<(f32, f32)> {
    let m = &m.0;
    let (x, y) = (x as f64, y as f64);
    let w = x * m[3] + y * m[7] + m[15];
    if w <= 1e-6 {
        return None;
    }
    Some((
        ((x * m[0] + y * m[4] + m[12]) / w) as f32,
        ((x * m[1] + y * m[5] + m[13]) / w) as f32,
    ))
}

/// The axis-aligned bounds of `bounds` once mapped by `m`.
#[cfg(feature = "terminal")]
pub(crate) fn map_bounds(m: &Matrix, bounds: Bounds<Points>) -> Option<Bounds<Points>> {
    let (x, y) = (bounds.origin.x.0, bounds.origin.y.0);
    let (w, h) = (bounds.size.width.0, bounds.size.height.0);
    let mut min = (f32::MAX, f32::MAX);
    let mut max = (f32::MIN, f32::MIN);
    for (cx, cy) in [(x, y), (x + w, y), (x, y + h), (x + w, y + h)] {
        let (px, py) = map_point(m, cx, cy)?;
        min = (min.0.min(px), min.1.min(py));
        max = (max.0.max(px), max.1.max(py));
    }
    Some(Bounds::new(
        Point::new(Points(min.0), Points(min.1)),
        Size::new(Points(max.0 - min.0), Points(max.1 - min.1)),
    ))
}

/// `m` as a Core Animation matrix.
pub(crate) fn ca_transform(m: &Matrix) -> CATransform3D {
    let m = m.0;
    CATransform3D {
        m11: m[0],
        m12: m[1],
        m13: m[2],
        m14: m[3],
        m21: m[4],
        m22: m[5],
        m23: m[6],
        m24: m[7],
        m31: m[8],
        m32: m[9],
        m33: m[10],
        m34: m[11],
        m41: m[12],
        m42: m[13],
        m43: m[14],
        m44: m[15],
    }
}

/// The scale a Core Animation transform applies to the 2D axes it maps
/// content onto.
fn transform_scale(t: &CATransform3D) -> f64 {
    // Row-vector matrix: the x axis maps to (m11, m12), y to (m21, m22).
    let x = (t.m11 * t.m11 + t.m12 * t.m12).sqrt();
    let y = (t.m21 * t.m21 + t.m22 * t.m22).sqrt();
    if x.is_finite() && y.is_finite() {
        x.max(y)
    } else {
        1.0
    }
}

/// Whether two transforms change the density their content draws at.
fn scale_changed(before: &CATransform3D, after: &CATransform3D) -> bool {
    let (before, after) = (transform_scale(before), transform_scale(after));
    (before - after).abs() > 1e-4 * before.max(after).max(1.0)
}

/// The density multiplier a content layer draws at for `scale`: the next
/// 1.25x step, never below the backing scale and at most 25% above what
/// the scale needs. A smooth zoom then redraws at a few densities, not
/// every frame.
fn raster_zoom(scale: f64) -> f64 {
    const STEP: f64 = 1.25;
    // Below this the stretch is in glyph antialiasing only.
    const CLEAR: f64 = 1.1;
    if !scale.is_finite() || scale < CLEAR {
        return 1.0;
    }
    let scale = scale.min(64.0);
    STEP.powf((scale.ln() / STEP.ln()).ceil())
}

/// The density a content layer of `size` draws at for `zoom` times the
/// window's backing `scale`: at most 4096 pixels a side, and never below
/// the backing scale. Every content and overlay layer gets its density
/// here, whether it existed during a sharpening walk or was made after.
fn content_density(scale: CGFloat, zoom: f64, size: CGSize) -> CGFloat {
    let side = size.width.max(size.height).max(1.0);
    (scale * zoom).min(4096.0 / side).max(scale)
}

/// The identity transform.
pub(crate) const IDENTITY: CATransform3D = CATransform3D {
    m11: 1.0,
    m12: 0.0,
    m13: 0.0,
    m14: 0.0,
    m21: 0.0,
    m22: 1.0,
    m23: 0.0,
    m24: 0.0,
    m31: 0.0,
    m32: 0.0,
    m33: 1.0,
    m34: 0.0,
    m41: 0.0,
    m42: 0.0,
    m43: 0.0,
    m44: 1.0,
};

/// A rectangle in points.
pub(crate) fn ns_rect(x: f32, y: f32, width: f32, height: f32) -> NSRect {
    CGRect::new(
        CGPoint::new(x as CGFloat, y as CGFloat),
        CGSize::new(width.max(0.0) as CGFloat, height.max(0.0) as CGFloat),
    )
}

/// Root-view-only state (`surface`, secondary `window`, and tracking area).
#[derive(Default)]
struct RootIvars {
    /// The surface (root views only): mouse, keyboard and resizes go there.
    surface: Weak<Surface>,
    /// The surface whose window of the app's own (`Window.open`) this view
    /// is the root of: its mouse and keyboard go there, picked in this
    /// view ([`crate::input::enter`]); its resizes are the window's
    /// ([`crate::window`]).
    window: Weak<Surface>,
    /// Set once the root's tracking area is installed.
    tracking: bool,
}

/// A layer paired with its [`Drawer`] delegate for text or canvas painting.
type ContentLayer = (Retained<CALayer>, Retained<Drawer>);

/// Canvas-only auxiliary layers (animated suffix overlay and panned clip).
#[derive(Default)]
struct CanvasLayers {
    /// A canvas's small animated suffix, above its static content.
    overlay: Option<ContentLayer>,
    /// A panned canvas's content layer draws past its bounds: this layer
    /// holds it and clips it to them ([`NshView::clip_content`]).
    pan_clip: Option<Retained<CALayer>>,
}

/// Bookkeeping for views that host layer-only leaf children (#2066).
#[derive(Default)]
struct LeafChildren {
    /// Its children that are leaves. A view has either these or child
    /// views, never both, so the layer order is the child order. Between
    /// reads it may hold `gone` leaves that left it and be out of that
    /// order: read it after [`NshView::compact_leaves`] and
    /// [`NshView::order_leaves`] (bottom to top).
    leaves: Vec<Retained<ViewObj>>,
    /// How many of `leaves` left it since it was last compacted.
    /// Taking each out as it leaves scans and shifts the list, so clearing
    /// thousands of leaves cost O(n²); they go in one pass instead.
    gone: usize,
    /// `leaves` may not be in the order of their layers
    /// ([`NshView::order_leaves`]).
    unordered: bool,
    /// Its children in their order, once a cell leaf went into it: its
    /// layer's sublayers do not keep it among child views, which AppKit
    /// restacks (none until then, as for most views).
    kids_order: Vec<Retained<ViewObj>>,
}

/// Ivars of [`ViewObj`].
pub(crate) struct Ivars {
    state: RefCell<ViewState>,
    /// Holds the children (scroll views; views that clip their children
    /// and cast a shadow).
    container: RefCell<Option<Retained<Container>>>,
    /// The contentView AppKit embeds in glass, when mounted.
    glass_content: RefCell<Option<Retained<NSView>>>,
    /// Root-only surface / window / tracking state (boxed so non-root views
    /// pay one pointer instead of two `Weak`s + flag).
    root: RefCell<Option<Box<RootIvars>>>,
    /// Text and canvas views: the layer their content is drawn in
    /// ([`NshView::redraw`]), and its delegate.
    content: RefCell<Option<Box<ContentLayer>>>,
    /// Canvas-only extra layers (overlay and pan clip).
    canvas_layers: RefCell<Option<Box<CanvasLayers>>>,
    /// Its content changed while it could not be seen
    /// ([`crate::mount::Mounter::draw_when_shown`]).
    stale: Cell<bool>,
    /// Its frame waits to be placed ([`crate::mount::Mounter`]'s `unplaced`).
    unplaced: Cell<bool>,
    /// A subview that may not stay ours ([`stays_ours`]) can have come in
    /// since a scan of its subviews last found none ([`first_foreign`]).
    foreign: Cell<bool>,
    /// `drawLayer:inContext:` returned while `state` was borrowed, leaving
    /// Core Animation's cleared region unpainted.
    dropped_draw: Cell<bool>,
    /// Its content layer shows a text painted off the main thread
    /// ([`crate::text::show_raster`]), not a backing store of Core
    /// Animation's, which a partial redraw would start empty.
    rastered: Cell<bool>,
    /// Deferred drawing and placement marks in this subtree, including
    /// this view. Only their transforms can reveal deferred work.
    waiting: Cell<u32>,
    /// Scroll views in this subtree, including this view. Nested bars
    /// follow a parent that scrolled without walking the other children.
    scrolls: Cell<u32>,
    /// The unquantized scale (its own and its ancestors' transforms and
    /// its scroll zoom) at which its content subtree was last drawn, or 0
    /// before it was. A translation never re-draws; a scale change
    /// compares against it before walking anything. The scale is not
    /// quantized: a descendant's density can step even when this view's
    /// does not, so only an unchanged scale may skip the subtree.
    sharpened: Cell<f64>,
    /// The parent view (`NshView`), for both child views and leaves
    /// ([`NshView::insert_view`], [`NshView::insert_leaf`],
    /// [`NshView::unparent`]). Weak: the parent holds its child views (through
    /// AppKit) or leaves ([`LeafChildren::leaves`]).
    parent: RefCell<Option<objc2::rc::Weak<ViewObj>>>,
    /// The parent's [`NodeId`], mirrored from [`Ivars::parent`] so visibility
    /// passes walk the tree without weak-reference loads or Objective-C calls.
    parent_id: Cell<Option<NodeId>>,
    /// The last `setHidden` value written to this `NSView`
    /// ([`NshView::sync_hidden`]).
    ns_hidden: Cell<bool>,
    /// A unit test's answer for a root in no window ([`NshView::top_shown`]).
    #[cfg(test)]
    test_top_shown: Cell<Option<bool>>,
    /// The last frame written to this `NSView` by [`NshView::place`].
    ns_frame: Cell<NSRect>,
    /// Its layer shows its shift, its `NSView` frame not yet
    /// ([`NshView::shift_layer`]).
    layer_shifted: Cell<bool>,
    /// The address of the parent whose [`LeafChildren::leaves`] holds this view as
    /// a leaf layer (0: not a leaf layer).
    leaf_of: Cell<usize>,
    /// Leaf-child bookkeeping, allocated only for views that host leaves.
    leaf_kids: RefCell<Option<Box<LeafChildren>>>,
    /// The view whose [`LeafChildren::leaves`] list it (0: none; its address), and
    /// that view: it stays listed there after it leaves until the list is
    /// compacted.
    listed_in: Cell<usize>,
    listed_by: RefCell<Option<objc2::rc::Weak<ViewObj>>>,
    /// A table cell's layer in its row's, or a view's in a cell's, while
    /// it is a leaf (#2066): it stands for the view, which is in no
    /// hierarchy, holds its leaves and clips them when the view clips.
    /// Kept once made, in its own view's layer while it is a view.
    cell_box: RefCell<Option<Retained<CALayer>>>,
    /// What its box shows of its decoration ([`crate::decor::box_paint`]):
    /// a leaf's box draws its background and corners itself, a box in its
    /// own view's layer nothing (that layer does).
    box_paint: Cell<crate::decor::BoxPaint>,
    /// The border a leaf's box draws ([`crate::decor::box_border`]), made
    /// only for a box that has one.
    box_sides: RefCell<Option<Box<crate::decor::BoxSides>>>,
    /// Whether it has its backing layer yet: a mounted plain view gets one
    /// only once it goes into the view hierarchy or needs one
    /// ([`NshView::ensure_backed`], #2066).
    backed: Cell<bool>,
    /// Something outside the tree keeps a weak reference to it: once
    /// deleted it is not reused for another node ([`NshView::recycle`]).
    weakly_held: Cell<bool>,
}

// Keeps `ViewObj` (`NSView` ~552 B + `Ivars`) within macOS libmalloc's
// `<= 1,008 B` tiny-zone size class instead of spilling to 1,536 / 2,048 B.
const _: () = assert!(std::mem::size_of::<Ivars>() <= 448);

impl Ivars {
    /// Those of a new view of node `id` (`lazy`: with no backing layer yet).
    fn new(id: NodeId, kind: ViewKind, lazy: bool) -> Self {
        Ivars {
            state: RefCell::new(ViewState::new(id, kind)),
            container: RefCell::new(None),
            glass_content: RefCell::new(None),
            root: RefCell::new(None),
            content: RefCell::new(None),
            canvas_layers: RefCell::new(None),
            stale: Cell::new(false),
            unplaced: Cell::new(false),
            // Not known until a first scan.
            foreign: Cell::new(true),
            dropped_draw: Cell::new(false),
            rastered: Cell::new(false),
            waiting: Cell::new(0),
            scrolls: Cell::new(u32::from(kind == ViewKind::Scroll)),
            sharpened: Cell::new(0.0),
            parent: RefCell::new(None),
            parent_id: Cell::new(None),
            ns_hidden: Cell::new(false),
            #[cfg(test)]
            test_top_shown: Cell::new(None),
            ns_frame: Cell::new(NSRect::ZERO),
            layer_shifted: Cell::new(false),
            leaf_of: Cell::new(0),
            leaf_kids: RefCell::new(None),
            listed_in: Cell::new(0),
            listed_by: RefCell::new(None),
            cell_box: RefCell::new(None),
            box_paint: Cell::new(Default::default()),
            box_sides: RefCell::new(None),
            backed: Cell::new(!lazy),
            weakly_held: Cell::new(false),
        }
    }

    /// Makes them those of `new`. Every field is named, so that one added
    /// later cannot be left out.
    fn reset(&self, new: Ivars) {
        let Ivars {
            state,
            container,
            glass_content,
            root,
            content,
            canvas_layers,
            stale,
            unplaced,
            foreign,
            dropped_draw,
            rastered,
            waiting,
            scrolls,
            sharpened,
            parent,
            parent_id,
            ns_hidden,
            ns_frame,
            layer_shifted,
            leaf_of,
            leaf_kids,
            listed_in,
            listed_by,
            cell_box,
            box_paint,
            box_sides,
            backed,
            weakly_held,
            #[cfg(test)]
            test_top_shown,
        } = new;
        self.state.replace(state.into_inner());
        self.container.replace(container.into_inner());
        self.glass_content.replace(glass_content.into_inner());
        self.root.replace(root.into_inner());
        self.content.replace(content.into_inner());
        self.canvas_layers.replace(canvas_layers.into_inner());
        self.stale.replace(stale.into_inner());
        self.unplaced.replace(unplaced.into_inner());
        self.foreign.replace(foreign.into_inner());
        self.dropped_draw.replace(dropped_draw.into_inner());
        self.rastered.replace(rastered.into_inner());
        self.waiting.replace(waiting.into_inner());
        self.scrolls.replace(scrolls.into_inner());
        self.sharpened.replace(sharpened.into_inner());
        self.parent.replace(parent.into_inner());
        self.parent_id.replace(parent_id.into_inner());
        self.ns_hidden.replace(ns_hidden.into_inner());
        self.ns_frame.replace(ns_frame.into_inner());
        self.layer_shifted.replace(layer_shifted.into_inner());
        self.leaf_of.replace(leaf_of.into_inner());
        self.leaf_kids.replace(leaf_kids.into_inner());
        self.listed_in.replace(listed_in.into_inner());
        self.listed_by.replace(listed_by.into_inner());
        self.cell_box.replace(cell_box.into_inner());
        self.box_paint.replace(box_paint.into_inner());
        self.box_sides.replace(box_sides.into_inner());
        self.backed.replace(backed.into_inner());
        self.weakly_held.replace(weakly_held.into_inner());
        #[cfg(test)]
        self.test_top_shown.set(test_top_shown.get());
    }

    fn has_surface(&self) -> bool {
        self.root
            .borrow()
            .as_deref()
            .is_some_and(|r| r.surface.strong_count() > 0)
    }

    fn upgrade_surface(&self) -> Option<std::rc::Rc<Surface>> {
        self.root
            .borrow()
            .as_deref()
            .and_then(|r| r.surface.upgrade())
    }

    pub(crate) fn has_window(&self) -> bool {
        self.root
            .borrow()
            .as_deref()
            .is_some_and(|r| r.window.strong_count() > 0)
    }

    fn upgrade_window(&self) -> Option<std::rc::Rc<Surface>> {
        self.root
            .borrow()
            .as_deref()
            .and_then(|r| r.window.upgrade())
    }

    fn has_overlay(&self) -> bool {
        self.canvas_layers
            .borrow()
            .as_deref()
            .is_some_and(|c| c.overlay.is_some())
    }
}

define_class!(
    /// Draws a text or canvas view's content into its content layer.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = objc2::rc::Weak<ViewObj>]
    #[name = "NshContentDrawer"]
    struct Drawer;

    unsafe impl NSObjectProtocol for Drawer {}

    unsafe impl CALayerDelegate for Drawer {
        #[unsafe(method(drawLayer:inContext:))]
        fn draw_layer(&self, layer: &CALayer, cx: &CGContext) {
            let Some(view) = self.ivars().load() else {
                return;
            };
            let Ok(state) = view.ivars().state.try_borrow() else {
                // Core Animation keeps the cleared backing store it handed
                // over: the layer shows nothing until it draws again, which
                // a text that does not change never would (#3944).
                if !view.ivars().dropped_draw.replace(true) {
                    redraw_dropped(&view, layer);
                }
                return;
            };
            // Core Animation's own backing store takes the layer's whole
            // picture (redraws of a part wait until it holds it).
            // A text shown from an atlas showed only its place in it.
            if view.ivars().rastered.replace(false)
                && layer.contentsRect() != crate::text::UNIT_RECT
            {
                layer.setContentsRect(crate::text::UNIT_RECT);
            }
            let c = Some(cx);
            CGContext::save_g_state(c);
            // The layer's space, in points, is the context's base space:
            // y down where its contents are flipped.
            let mut base = CGAffineTransform {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 1.0,
                tx: 0.0,
                ty: 0.0,
            };
            if !layer.contentsAreFlipped() {
                // Drawing is top down, as in a flipped view.
                CGContext::translate_ctm(c, 0.0, layer.bounds().size.height);
                CGContext::scale_ctm(c, 1.0, -1.0);
                base.d = -1.0;
            }
            let asynchronous = layer.drawsAsynchronously();
            let canvas_layers = view.ivars().canvas_layers.borrow();
            let part = match canvas_layers.as_deref().and_then(|c| c.overlay.as_ref()) {
                Some((top, _)) if std::ptr::eq(&**top, layer) => crate::canvas::LayerPart::Suffix,
                Some(_) => crate::canvas::LayerPart::Prefix,
                None => crate::canvas::LayerPart::Whole { asynchronous },
            };
            let frame = layer.frame();
            // `desired_content_bounds` keeps text layers at a zero origin, so
            // only cropped canvas layers shift into the view's space.
            if part == crate::canvas::LayerPart::Suffix {
                CGContext::translate_ctm(c, -frame.origin.x, -frame.origin.y);
            } else {
                crate::text::draw(cx, &state, layer.bounds().size);
                if state.text.is_none() && (frame.origin.x != 0.0 || frame.origin.y != 0.0) {
                    CGContext::translate_ctm(c, -frame.origin.x, -frame.origin.y);
                }
            }
            // What Core Animation redraws (all of it, or a canvas's part
            // that animated values changed), top down.
            let dirty = CGContext::clip_bounding_box(c);
            let scale = layer.contentsScale();
            if crate::fps::measuring() && state.canvas.is_some() {
                let start = std::time::Instant::now();
                crate::canvas::draw(cx, &state, dirty, frame, scale, base, part);
                crate::fps::drew_canvas(start.elapsed());
            } else {
                crate::canvas::draw(cx, &state, dirty, frame, scale, base, part);
            }
            CGContext::restore_g_state(c);
            // Where the next paint happens (`canvas.rs`): Core Animation's
            // threads for a canvas painting often, at once for the rest.
            if let Some(canvas) = &state.canvas {
                let desired = part != crate::canvas::LayerPart::Suffix && canvas.draws_asynchronously();
                if desired != asynchronous {
                    layer.setDrawsAsynchronously(desired);
                }
            }
        }

        // Nothing nsh changes animates implicitly.
        #[unsafe(method_id(actionForLayer:forKey:))]
        fn action_for_layer(
            &self,
            _layer: &CALayer,
            _key: &objc2_foundation::NSString,
        ) -> Option<Retained<AnyObject>> {
            // SAFETY: `+[NSNull null]` returns the shared instance.
            unsafe { msg_send![objc2::class!(NSNull), null] }
        }
    }
);

/// Draws `layer`, `view`'s content layer whose `drawLayer:inContext:` returned
/// while `view`'s state was borrowed, again on the main queue, once the
/// borrow is over: unless something drew the view since (a canvas's
/// animated values consume the flag, [`NshView::take_dropped_draw`]).
fn redraw_dropped(view: &ViewObj, layer: &CALayer) {
    let mtm = view.mtm();
    let weak = objc2::rc::Weak::from(view);
    let pending = dispatch2::MainThreadBound::new((weak, layer.retain()), mtm);
    dispatch2::DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("main queue");
        let (weak, layer) = pending.into_inner(mtm);
        let Some(view) = weak.load() else {
            return;
        };
        let view = NshView(view);
        if view.take_dropped_draw() {
            log::debug!(
                "view: a dropped draw of {:?}'s content is drawn again",
                view.id()
            );
            view.clear_canvas_painted();
            layer.setNeedsDisplay();
        }
    });
}

define_class!(
    /// The AppKit class of [`NshView`].
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    #[name = "NshView"]
    pub(crate) struct ViewObj;

    unsafe impl NSObjectProtocol for ViewObj {}

    // SAFETY: AppKit invokes these SDK-typed callbacks on the main thread.
    unsafe impl NSDraggingDestination for ViewObj {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.input_surface().map_or(NSDragOperation::None, |surface| {
                crate::file_drop::begin(&surface, sender)
            })
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.input_surface().map_or(NSDragOperation::None, |surface| {
                crate::file_drop::update(&surface, sender)
            })
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _sender: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            if let Some(surface) = self.input_surface() {
                crate::file_drop::clear(&surface);
            }
        }

        #[unsafe(method(prepareForDragOperation:))]
        fn prepare_drag(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.input_surface().is_some_and(|surface| {
                !crate::file_drop::update(&surface, sender).is_empty()
            })
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.input_surface().is_some_and(|surface| {
                crate::file_drop::perform(&surface, sender)
            })
        }

        #[unsafe(method(draggingEnded:))]
        fn dragging_ended(&self, _sender: &ProtocolObject<dyn NSDraggingInfo>) {
            if let Some(surface) = self.input_surface() {
                crate::file_drop::clear(&surface);
            }
        }
    }

    // SAFETY: AppKit invokes these SDK-typed callbacks on the main thread.
    // `inputContext` returns `None` unless the view listens with `onTextInput`,
    // so unsubscribed focusable views never open an input method context.
    unsafe impl NSTextInputClient for ViewObj {
        #[unsafe(method(insertText:replacementRange:))]
        unsafe fn insert_text(&self, text: &AnyObject, _range: NSRange) {
            if let Some(surface) = self.keyboard_surface() {
                let view = NshView(self.retain());
                if crate::text_input::custom_listening(&view)
                    && let Some(text) = Self::client_text(text)
                {
                    crate::text_input::custom_insert(&surface, &view, &text);
                }
            }
        }

        #[unsafe(method(doCommandBySelector:))]
        unsafe fn command(&self, selector: Sel) {
            if selector == sel!(cancelOperation:)
                && let Some(surface) = self.keyboard_surface()
            {
                let view = NshView(self.retain());
                crate::text_input::custom_cancel_view(&surface, &view);
            }
        }

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        unsafe fn set_marked(&self, text: &AnyObject, _selected: NSRange, _range: NSRange) {
            if let Some(surface) = self.keyboard_surface() {
                let view = NshView(self.retain());
                if crate::text_input::custom_listening(&view)
                    && let Some(text) = Self::client_text(text)
                {
                    crate::text_input::custom_set_marked(&surface, &view, &text);
                }
            }
        }

        #[unsafe(method(unmarkText))]
        fn unmark(&self) {
            if let Some(surface) = self.keyboard_surface() {
                let view = NshView(self.retain());
                crate::text_input::custom_finish(&surface, &view);
            }
        }

        #[unsafe(method(selectedRange))]
        fn selection(&self) -> NSRange {
            match self.custom_marked() {
                Some(text) => NSRange::new(text.encode_utf16().count(), 0),
                None => NSRange::new(0, 0),
            }
        }

        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            match self.custom_marked() {
                Some(text) => NSRange::new(0, text.encode_utf16().count()),
                None => NSRange::new(isize::MAX as usize, 0),
            }
        }

        #[unsafe(method(hasMarkedText))]
        fn has_marked(&self) -> bool {
            self.custom_marked().is_some()
        }

        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        unsafe fn substring(
            &self,
            _range: NSRange,
            _actual: *mut NSRange,
        ) -> Option<Retained<NSAttributedString>> {
            None
        }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn attributes(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            NSArray::new()
        }

        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        unsafe fn first_rect(&self, range: NSRange, actual: *mut NSRange) -> NSRect {
            if !actual.is_null() {
                // SAFETY: the caller gives a valid out pointer by contract.
                unsafe { *actual = range };
            }
            let Some(window) = self.window() else {
                return NSRect::ZERO;
            };
            // Top-left of this flipped view in window coordinates, then screen coordinates.
            let in_window = self.convertRect_toView(NSRect::new(NSPoint::ZERO, NSSize::ZERO), None);
            window.convertRectToScreen(in_window)
        }

        #[unsafe(method(characterIndexForPoint:))]
        fn character_index(&self, _point: NSPoint) -> usize {
            0
        }
    }

    impl ViewObj {
        #[unsafe(method_id(inputContext))]
        fn input_context(&self) -> Option<Retained<NSTextInputContext>> {
            let view = NshView(self.retain());
            if crate::text_input::custom_listening(&view) {
                // SAFETY: NSView's default NSTextInputContext lookup on the main thread.
                unsafe { msg_send![super(self), inputContext] }
            } else {
                None
            }
        }

        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            // Text and canvas content is drawn in a layer of its own
            // ([`NshView::redraw`]): drawn by `drawRect:`, AppKit would
            // display every such view under a scroll view on every
            // scroll step (it invalidates them when their visible rect
            // changes, clipped or not).
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {}

        // What comes into its subviews ([`first_foreign`]): every
        // `addSubview:` variant tells it, whoever sends it.
        #[unsafe(method(didAddSubview:))]
        fn did_add_subview(&self, subview: &NSView) {
            note_added(&self.ivars().foreign, subview);
            // SAFETY: NSView's own notification, on the main thread.
            unsafe { msg_send![super(self), didAddSubview: subview] }
        }

        // Whatever these bring may not stay ours, told or not.
        #[unsafe(method(setSubviews:))]
        fn set_subviews(&self, subviews: &NSArray<NSView>) {
            self.ivars().foreign.set(true);
            // SAFETY: NSView's own setter, on the main thread.
            unsafe { msg_send![super(self), setSubviews: subviews] }
            self.ivars().foreign.set(true);
        }

        #[unsafe(method(replaceSubview:with:))]
        fn replace_subview(&self, old: &NSView, new: &NSView) {
            self.ivars().foreign.set(true);
            // SAFETY: NSView's own replacement, on the main thread.
            unsafe { msg_send![super(self), replaceSubview: old, with: new] }
            self.ivars().foreign.set(true);
        }

        // AppKit marks a view for layout each time its frame changes
        // size, and the window then lays out its view tree before the
        // next commit: without a layout engine it first walks every view
        // of the window looking for one that needs it
        // (`_findAnySubviewNeedingAutoLayoutEngine`), thousands under a
        // scrolling table, every frame. A view whose subviews are all
        // nsh's has nothing for AppKit to lay out: nsh places them
        // ([`NshView::place`]), which sets the layer geometry `layout`
        // would set again. One holding a hosted AppKit view keeps it.
        #[unsafe(method(setNeedsLayout:))]
        fn set_needs_layout(&self, flag: bool) {
            if flag && first_foreign(self).is_none() {
                return;
            }
            // SAFETY: NSView's own setter, on the main thread.
            unsafe { msg_send![super(self), setNeedsLayout: flag] }
        }

        // AppKit sets a layer-backed view's layer geometry (anchor,
        // position, transform) from the view when it lays it out or
        // displays it: nsh's transforms would be gone after the first
        // display of a view whose transform does not animate.
        #[unsafe(method(layout))]
        fn layout(&self) {
            // SAFETY: NSView's own layout.
            unsafe { msg_send![super(self), layout] }
            NshView(self.retain()).set_layer_geometry();
        }

        #[unsafe(method(viewWillStartLiveResize))]
        fn view_will_start_live_resize(&self) {
            // SAFETY: NSView's own notification.
            unsafe { msg_send![super(self), viewWillStartLiveResize] }
            if let Some(surface) = self.surface().or_else(|| self.ivars().upgrade_window()) {
                surface.live_resize(true);
            }
        }

        #[unsafe(method(viewDidEndLiveResize))]
        fn view_did_end_live_resize(&self) {
            // SAFETY: NSView's own notification.
            unsafe { msg_send![super(self), viewDidEndLiveResize] }
            if let Some(surface) = self.surface().or_else(|| self.ivars().upgrade_window()) {
                surface.live_resize(false);
            }
        }

        #[unsafe(method(viewWillDraw))]
        fn view_will_draw(&self) {
            // SAFETY: NSView's own preparation (it displays the subviews).
            unsafe { msg_send![super(self), viewWillDraw] }
            NshView(self.retain()).set_layer_geometry();
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            // AppKit hit-tests the views for an accessibility client in this
            // process on the client's thread, holding its view hierarchy
            // lock, which the main thread's `setFrame:` waits for: the
            // request cannot wait for the main thread
            // ([`crate::access::on_main`]). Answer with AppKit's geometry,
            // without the views' state.
            if MainThreadMarker::new().is_none() && !cfg!(test) {
                // SAFETY: NSView's own hit testing.
                return unsafe { msg_send![super(self), hitTest: point] };
            }
            // A press hit tests (and its hosted view converts it) with
            // AppKit's geometry: scroll offsets still shown as layer
            // transforms move into the bounds first.
            if let Some(surface) = self.input_surface()
                && pressing(self.mtm())
            {
                crate::scroll::commit_pending(&surface);
            }
            // SAFETY: NSView's own hit testing.
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            // The root takes every event over the app's own views and
            // picks the view itself (`crate::input`); hosted AppKit views
            // get theirs when nsh's picking lands on them. Not when
            // AppKit's does: it skips subviews outside their superview's
            // frame (an absolutely positioned menu over a web view),
            // ignores layer transforms and hidden layers, and reaches
            // views animating out or under `pointerEvents: "none"`.
            let root = self.is_window_root();
            match hit {
                Some(_) if root => Some(self.root_hit(point)),
                other => other,
            }
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            // Under a hidden title bar AppKit would drag the window from a
            // view that is not opaque before it sees the press: nsh decides
            // (`windowDrag`, `crate::chrome`).
            false
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            // AppKit's own first-responder move on a click is refused
            // while a field edits: `input::down` decides where the press
            // leaves the focus (a selection keeps it in the field).
            //
            // Window roots (both the surface root and each app `<Window>` root)
            // accept first responder so AppKit's `_opaqueRectForWindowMoveWhenInTitlebar`
            // consults `mouseDownCanMoveWindow` (`false`) for the whole window
            // instead of leaving non-key-stop views in a hidden title bar's
            // strip exposed to WindowServer window dragging. Use
            // `unblocked_content_surface` (side-effect-free, `window::is_blocked`)
            // because AppKit calls this during display cycles (`_resetDragMargins`),
            // where `input::enter` or `window::blocked`'s beep must not run, while
            // views in a window under a modal dialog still refuse first responder.
            let view = NshView(self.retain());
            (self.is_window_root() || crate::input::is_key_stop(&view))
                && self
                    .root_surface(Self::unblocked_content_surface)
                    .is_some_and(|s| !(crate::text_input::editing(&s) && clicking(self.mtm())))
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            // SAFETY: NSView's standard responder transition.
            let accepted: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            if accepted && !crate::popup::refocusing() && let Some(surface) = self.keyboard_surface() {
                let view = NshView(self.retain());
                // A component whose own views had the focus loses it
                // (AppKit's key view loop moved it here).
                crate::native::focus_moved(Some(self));
                crate::input::set_state(&surface, &view, nsh_core::tailwind::state::FOCUSED, true);
                // The stops Tab reaches report it, as inputs do.
                if !self.is_window_root() {
                    surface.event(view.id(), nsh_core::EventKind::Focus, nsh_core::EventPayload::None);
                    crate::text_input::maybe_disarm(&surface);
                    // A stop the keyboard or the app focuses scrolls into
                    // view, as a field does; one a click or the pointer
                    // focuses is where the pointer is already, and stays.
                    if !pressing(self.mtm()) && !crate::input::focusing_in_place() {
                        crate::scroll::reveal(&surface, &view);
                    }
                }
            }
            accepted
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            // SAFETY: NSView's standard responder transition.
            let accepted: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            // A component's view handing the focus to its component's own
            // views keeps NSH's focus (`native::focus_moved` reports the
            // blur once the focus leaves them).
            if accepted
                && !crate::popup::refocusing()
                && !crate::native::handing_in(&NshView(self.retain()))
                && let Some(surface) = self.keyboard_surface()
            {
                let view = NshView(self.retain());
                // The composition does not outlive the focus.
                crate::text_input::custom_cancel_view(&surface, &view);
                // Not when leaving the tree: its focus went unannounced
                // (`input::removed`).
                let focused = view.state().states & nsh_core::tailwind::state::FOCUSED != 0;
                crate::input::set_state(&surface, &view, nsh_core::tailwind::state::FOCUSED, false);
                // The stops Tab reaches report it, as inputs do.
                if focused && !self.is_window_root() {
                    surface.event(view.id(), nsh_core::EventKind::Blur, nsh_core::EventPayload::None);
                }
            }
            accepted
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.pointer(event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if crate::pointer_lock::dispatch_delta(event) {
                return;
            }
            self.pointer(event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.pointer(event);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.pointer(event);
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, event: &NSEvent) {
            if crate::pointer_lock::dispatch_delta(event) {
                return;
            }
            self.pointer(event);
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, event: &NSEvent) {
            self.pointer(event);
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            self.pointer(event);
        }

        #[unsafe(method(otherMouseDragged:))]
        fn other_mouse_dragged(&self, event: &NSEvent) {
            if crate::pointer_lock::dispatch_delta(event) {
                return;
            }
            self.pointer(event);
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            self.pointer(event);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            if crate::pointer_lock::dispatch_delta(event) {
                return;
            }
            self.tracking_pointer(event);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.tracking_pointer(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, event: &NSEvent) {
            self.tracking_pointer(event);
        }

        /// Which end of the pen comes near the tablet (its eraser).
        #[unsafe(method(tabletProximity:))]
        fn tablet_proximity(&self, event: &NSEvent) {
            crate::input::pen_proximity(event);
            // SAFETY: NSResponder's own handling (passes it up).
            let _: () = unsafe { msg_send![super(self), tabletProximity: event] };
        }

        // The root sets NSH's cursor; other views pass it up to it.
        #[unsafe(method(cursorUpdate:))]
        fn cursor_update(&self, event: &NSEvent) {
            if self.ignores_mouse_events() {
                return;
            }
            let main = self.surface();
            let own = main.is_none();
            if let Some(surface) = main.or_else(|| self.ivars().upgrade_window()) {
                let root = NshView(self.retain());
                if !crate::window::blocked(&surface, own.then_some(&root)) {
                    crate::input::cursor_update(&surface, &root, Some(event));
                }
            } else {
                // SAFETY: NSView's own handling (passes it up).
                let (): () = unsafe { msg_send![super(self), cursorUpdate: event] };
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            match self.input_surface() {
                // Nothing of this surface scrolls there: its host's turn.
                // SAFETY: NSResponder's own handling (passes it up).
                Some(surface) if crate::input::forwards_scroll(&surface, event) => unsafe {
                    msg_send![super(self), scrollWheel: event]
                },
                // Scrolls move views: a frame for the performance monitor.
                Some(surface) => surface.measure(true, || crate::input::event(&surface, event)),
                // SAFETY: NSResponder's own handling (passes it up).
                None => unsafe { msg_send![super(self), scrollWheel: event] },
            }
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify(&self, event: &NSEvent) {
            self.pointer(event);
        }

        #[unsafe(method(rotateWithEvent:))]
        fn rotate(&self, event: &NSEvent) {
            self.pointer(event);
        }

        /// The Edit menu's Copy (Cmd+C): what the focused view binds to
        /// the key (a table's cells), else the selected text.
        #[unsafe(method(copy:))]
        fn copy(&self, _sender: Option<&AnyObject>) {
            if let Some(surface) = self.keyboard_surface()
                && !self.menu_binding(&surface, MenuRole::Copy, true)
            {
                crate::text::copy(&surface);
            }
        }

        /// The Edit menu's Select All (Cmd+A): what the focused view binds
        /// to the key, else a selectable text's or a selectable view's.
        #[unsafe(method(selectAll:))]
        fn select_all(&self, _sender: Option<&AnyObject>) {
            if let Some(surface) = self.keyboard_surface()
                && !self.menu_binding(&surface, MenuRole::SelectAll, true)
            {
                crate::text::select_all(&surface);
            }
        }

        /// The Edit menu's Cut (Cmd+X): what the focused view binds to the
        /// key (an editor's selection); nothing else cuts here.
        #[unsafe(method(cut:))]
        fn cut(&self, _sender: Option<&AnyObject>) {
            if let Some(surface) = self.keyboard_surface() {
                self.menu_binding(&surface, MenuRole::Cut, true);
            }
        }

        /// The Edit menu's Paste (Cmd+V): what the focused view binds to the
        /// key; nothing else pastes here.
        #[unsafe(method(paste:))]
        fn paste(&self, _sender: Option<&AnyObject>) {
            if let Some(surface) = self.keyboard_surface() {
                self.menu_binding(&surface, MenuRole::Paste, true);
            }
        }

        /// The Edit menu's Undo (Cmd+Z): what the focused view binds to the
        /// key (an editor's history, an app's own canvas), else the
        /// responders above (the window's undo manager, a text field's).
        #[unsafe(method(undo:))]
        fn undo(&self, sender: Option<&AnyObject>) {
            self.history_command(MenuRole::Undo, sel!(undo:), sender);
        }

        /// The Edit menu's Redo (Shift+Cmd+Z): as Undo.
        #[unsafe(method(redo:))]
        fn redo(&self, sender: Option<&AnyObject>) {
            self.history_command(MenuRole::Redo, sel!(redo:), sender);
        }

        /// Copy is enabled when it copies something: a binding of its key
        /// where the focus is, or selected text; Cut and Paste when their
        /// key has a binding there; Undo and Redo also when the responders
        /// above enable them.
        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item(&self, item: &objc2_app_kit::NSMenuItem) -> objc2::runtime::Bool {
            let action = item.action();
            let role = if action == Some(sel!(copy:)) {
                MenuRole::Copy
            } else if action == Some(sel!(cut:)) {
                MenuRole::Cut
            } else if action == Some(sel!(paste:)) {
                MenuRole::Paste
            } else if let Some(action) = action
                && let Some(role) = history_role(action)
            {
                // A binding where the focus is, else what the responders
                // above say (a text field's undo manager).
                let bound = self
                    .menu_surface()
                    .is_some_and(|surface| self.menu_binding(&surface, role, false));
                return objc2::runtime::Bool::new(bound || self.next_validates(item, action));
            } else {
                return objc2::runtime::Bool::YES;
            };
            let Some(surface) = self.menu_surface()
            else {
                return objc2::runtime::Bool::NO;
            };
            let acts = (role == MenuRole::Copy && crate::text::can_copy(&surface))
                || self.menu_binding(&surface, role, false);
            objc2::runtime::Bool::new(acts)
        }

        /// AppKit Services can take the selected text as plain text.
        #[unsafe(method(validRequestorForSendType:returnType:))]
        fn valid_requestor(
            &self,
            send: Option<&NSString>,
            ret: Option<&NSString>,
        ) -> *mut AnyObject {
            // SAFETY: an immutable AppKit constant.
            let text = unsafe { objc2_app_kit::NSPasteboardTypeString };
            // AppKit asks for each type by its legacy name too, for the
            // services that declare `NSStringPboardType`.
            let legacy = objc2_foundation::ns_string!("NSStringPboardType");
            if ret.is_none()
                && send.is_some_and(|t| t.isEqualToString(text) || t.isEqualToString(legacy))
                && self.menu_surface().is_some_and(|s| crate::text::can_copy(&s))
            {
                return self as *const Self as *mut AnyObject;
            }
            // SAFETY: NSResponder's own handling (asks the next responder).
            unsafe { msg_send![super(self), validRequestorForSendType: send, returnType: ret] }
        }

        /// Look Up in a selection's context menu: the system dictionary /
        /// knowledge panel for the selected text, at the mouse.
        #[unsafe(method(nshLookUp:))]
        fn look_up(&self, _sender: Option<&AnyObject>) {
            let Some(text) = self.menu_surface().and_then(|s| crate::text::selection_text(&s)) else {
                return;
            };
            let Some(window) = self.window() else {
                return;
            };
            let at = self.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
            let string = NSString::from_str(&text);
            // SAFETY: a new attributed string from a valid NSString; the
            // NSView method takes it and a point in view coordinates.
            unsafe {
                let attributed: *mut AnyObject = msg_send![objc2::class!(NSAttributedString), alloc];
                let attributed: *mut AnyObject = msg_send![attributed, initWithString: &*string];
                let _: () = msg_send![self, showDefinitionForAttributedString: attributed, atPoint: at];
                let _: () = msg_send![attributed, release];
            }
        }

        /// A service takes the selected text.
        #[unsafe(method(writeSelectionToPasteboard:types:))]
        fn write_selection_to_pasteboard(
            &self,
            board: &objc2_app_kit::NSPasteboard,
            _types: &NSArray<NSString>,
        ) -> bool {
            self.menu_surface()
                .is_some_and(|s| crate::text::write_selection(&s, board))
        }

        /// Speech > Start Speaking: reads the selected text aloud with the
        /// system voice, as `NSTextView`'s item does.
        #[unsafe(method(startSpeaking:))]
        fn start_speaking(&self, _sender: Option<&AnyObject>) {
            if let Some(text) = self.menu_surface().and_then(|s| crate::text::selection_text(&s)) {
                crate::text::start_speaking(&text);
            }
        }

        /// Speech > Stop Speaking.
        #[unsafe(method(stopSpeaking:))]
        fn stop_speaking(&self, _sender: Option<&AnyObject>) {
            crate::text::stop_speaking();
        }

        /// Share… in a selection's context menu: the system share picker
        /// for the selected text, at the mouse.
        #[unsafe(method(nshShare:))]
        fn share(&self, _sender: Option<&AnyObject>) {
            let Some(text) = self.menu_surface().and_then(|s| crate::text::selection_text(&s)) else {
                return;
            };
            let Some(window) = self.window() else {
                return;
            };
            let at = self.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
            crate::text::share(self, &text, at);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let surface = self.keyboard_surface();
            // A focused view that listens with `onTextInput` gets its
            // composing and typing keys interpreted by the input method, as
            // a text view does; other keys report as usual. A key that
            // bubbled here from a focused view inside is not this view's
            // text.
            if let Some(surface) = &surface {
                let view = NshView(self.retain());
                if self.is_first_responder() && crate::text_input::custom_listening(&view) {
                    let composing = crate::text_input::custom_composing(surface, &view);
                    let typing = crate::keyboard::types_text_input(event);
                    if composing || typing {
                        surface.measure(false, || {
                            self.interpret(event);
                            surface.revisit_if_moved();
                        });
                        return;
                    }
                }
            }
            let handled = surface.is_some_and(|surface| {
                surface.measure(false, || {
                    // The raw key first, with the capture rules of the
                    // focused view: a captured key runs no default. The
                    // monitor reports a key it already saw this way once
                    // ([`crate::keyboard`]).
                    let handled = crate::keyboard::key_down(&surface, event)
                        || crate::input::key(&surface, event, true);
                    // Keys scroll too.
                    surface.revisit_if_moved();
                    handled
                })
            });
            if !handled {
                // SAFETY: NSResponder's own handling (beeps at the end).
                unsafe { msg_send![super(self), keyDown: event] }
            }
        }

        // `AXPress`: what accessibility clients press a button with.
        #[unsafe(method(accessibilityPerformPress))]
        fn accessibility_perform_press(&self) -> bool {
            crate::access::on_main(|| {
                self.keyboard_surface().is_some_and(|surface| {
                    crate::input::accessibility_press(&surface, &NshView(self.retain()))
                })
            })
        }

        // `AXShowMenu`: what accessibility clients open a context menu
        // with (VoiceOver's VO-Shift-M).
        #[unsafe(method(accessibilityPerformShowMenu))]
        fn accessibility_perform_show_menu(&self) -> bool {
            crate::access::on_main(|| {
                self.keyboard_surface().is_some_and(|surface| {
                    crate::input::accessibility_show_menu(&surface, &NshView(self.retain()))
                })
            })
        }

        // `AXIncrement` / `AXDecrement`: the actions of an adjustable
        // element (`accessibilityActions`), when it declares them.
        #[unsafe(method(accessibilityPerformIncrement))]
        fn accessibility_perform_increment(&self) -> bool {
            crate::access::on_main(|| {
                crate::access::perform_named(&NshView(self.retain()), "increment")
            })
        }

        #[unsafe(method(accessibilityPerformDecrement))]
        fn accessibility_perform_decrement(&self) -> bool {
            crate::access::on_main(|| {
                crate::access::perform_named(&NshView(self.retain()), "decrement")
            })
        }

        // Actions AppKit dispatches by name, including the legacy
        // `AXIncrement` / `AXDecrement` / `AXPress` path.
        #[unsafe(method(accessibilityPerformAction:))]
        fn accessibility_perform_action(&self, action: &NSString) {
            crate::access::on_main(|| {
                let view = NshView(self.retain());
                // SAFETY: immutable AppKit action names.
                let (increment, decrement, press) = unsafe {
                    (
                        objc2_app_kit::NSAccessibilityIncrementAction,
                        objc2_app_kit::NSAccessibilityDecrementAction,
                        objc2_app_kit::NSAccessibilityPressAction,
                    )
                };
                let handled = if action.isEqualToString(increment) {
                    crate::access::perform_named(&view, "increment")
                } else if action.isEqualToString(decrement) {
                    crate::access::perform_named(&view, "decrement")
                } else if action.isEqualToString(press) {
                    crate::access::perform_named(&view, "activate")
                } else {
                    false
                };
                if !handled {
                    // SAFETY: NSView's own handling of other actions, and of
                    // `AXPress` on a view that only presses.
                    let _: () = unsafe { msg_send![super(self), accessibilityPerformAction: action] };
                }
            })
        }

        // AppKit offers `AXPress` and `AXShowMenu` on every view that
        // implements them: only on the views they act on.
        #[unsafe(method(isAccessibilitySelectorAllowed:))]
        fn is_accessibility_selector_allowed(&self, selector: Sel) -> bool {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                if selector == sel!(accessibilityPerformPress) {
                    self.ivars().state.try_borrow().is_ok()
                        && self.keyboard_surface().is_some_and(|surface| {
                            crate::input::takes_accessibility_press(&surface, &NshView(self.retain()))
                        })
                } else if selector == sel!(accessibilityPerformShowMenu) {
                    self.ivars().state.try_borrow().is_ok()
                        && self.keyboard_surface().is_some_and(|surface| {
                            crate::input::takes_accessibility_show_menu(
                                &surface,
                                &NshView(self.retain()),
                            )
                        })
                } else if selector == sel!(accessibilityPerformIncrement) {
                    crate::access::offers(&NshView(self.retain()), "increment")
                } else if selector == sel!(accessibilityPerformDecrement) {
                    crate::access::offers(&NshView(self.retain()), "decrement")
                } else if let Some(allowed) = crate::access::table::allows(&NshView(self.retain()), selector) {
                    allowed
                } else if let Some(allowed) = crate::access::text_spans::allows_selection(&NshView(self.retain()), selector) {
                    allowed
                } else {
                    // SAFETY: NSView's own answer.
                    unsafe { msg_send![super(self), isAccessibilitySelectorAllowed: selector] }
                }
            })
        }

        #[unsafe(method(keyUp:))]
        fn key_up(&self, event: &NSEvent) {
            let handled = self.keyboard_surface().is_some_and(|surface| {
                // A release reports its `KeyUp` once (the monitor's, or
                // here when the event did not come through it).
                crate::keyboard::key_up(&surface, event)
                    || crate::input::key(&surface, event, false)
            });
            if !handled {
                // SAFETY: NSResponder's own handling.
                unsafe { msg_send![super(self), keyUp: event] }
            }
        }

        // Modifier keys change flags instead of going down: AppKit sends
        // them to the first responder this way ([`crate::keyboard`]).
        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            if let Some(surface) = self.keyboard_surface() {
                crate::keyboard::flags_changed(&surface, event);
            }
            // SAFETY: NSResponder's own handling.
            unsafe { msg_send![super(self), flagsChanged: event] }
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: CGSize) {
            // SAFETY: NSView's own resize.
            unsafe { msg_send![super(self), setFrameSize: size] }
            // The root resized by its window or host (the rest also moves
            // in [`NshView::place`]). One never in a hierarchy shows nothing
            // by its own frame ([`NshView::clear_for_reuse`]).
            if self.ivars().backed.get() {
                crate::sight::moved();
            }
            if let Some(surface) = self.surface() {
                surface.resized(size.width as f32, size.height as f32);
            } else if let Some(surface) = self.ivars().upgrade_window() {
                crate::window::resized(&surface, &NshView(self.retain()));
            }
        }

        // A leaf (#2066) has no superview: its parent is the view it is in.
        #[unsafe(method_id(accessibilityParent))]
        fn accessibility_parent(&self) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                let leaf_parent = (self.ivars().leaf_of.get() != 0)
                    .then(|| self.ivars().parent.borrow().as_ref().and_then(|p| p.load()))
                    .flatten();
                match leaf_parent {
                    Some(parent) => Some(Retained::into_super(Retained::into_super(
                        Retained::into_super(Retained::into_super(parent)),
                    ))),
                    // SAFETY: NSView's own parent.
                    None => unsafe { msg_send![super(self), accessibilityParent] },
                }
            })
        }

        #[unsafe(method(accessibilityFrame))]
        fn accessibility_frame(&self) -> NSRect {
            crate::access::on_main(|| {
                crate::access::frame(self).unwrap_or_else(|| {
                    // SAFETY: NSView's own geometry for an unattached view.
                    unsafe { msg_send![super(self), accessibilityFrame] }
                })
            })
        }

        // NSView's own answer goes through `hitTest:`, where the root takes
        // its whole content, and leaves (#2066) are in no view hierarchy:
        // go down the children clients read instead.
        #[unsafe(method_id(accessibilityHitTest:))]
        fn accessibility_hit_test(&self, point: NSPoint) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                let child = self.accessibilityChildren().and_then(|children| {
                    crate::access::drawn_at(&NshView(self.retain()), &children, point)
                });
                match child {
                    // SAFETY: an accessibility child implements NSAccessibility.
                    Some(child) => unsafe { msg_send![&*child, accessibilityHitTest: point] },
                    // SAFETY: NSView's own hit test, which ends at an ancestor.
                    None => unsafe { msg_send![super(self), accessibilityHitTest: point] },
                }
            })
        }

        // What VoiceOver reaches of the children ([`crate::access::reached`]),
        // in the order they are on screen ([`crate::access::in_reading_order`]).
        #[unsafe(method_id(accessibilityChildren))]
        fn accessibility_children(&self) -> Option<Retained<NSArray>> {
            crate::access::on_main(|| {
                crate::access::settle_children(&NshView(self.retain()));
                let reached = self
                    .ivars()
                    .state
                    .try_borrow()
                    .map_or(crate::access::Reached::All, |s| crate::access::reached(&s));
                let all = || -> Option<Retained<NSArray>> {
                    // SAFETY: NSView's own children.
                    let all: Option<Retained<NSArray>> =
                        unsafe { msg_send![super(self), accessibilityChildren] };
                    let view = NshView(self.retain());
                    // Leaves (#2066) are in no view hierarchy for AppKit to list.
                    let all = crate::access::with_leaves(&view, all);
                    crate::access::in_reading_order(&view, crate::access::text_spans::children(&view, all))
                };
                match reached {
                    crate::access::Reached::All => {
                        crate::access::scroll_bar::with_bar(&NshView(self.retain()), all())
                    }
                    crate::access::Reached::Controls => Some(crate::access::controls(all())),
                    crate::access::Reached::None => Some(NSArray::new()),
                }
            })
        }

        #[unsafe(method(setAccessibilitySelectedTextRange:))]
        fn set_accessibility_text_range(&self, range: NSRange) {
            crate::access::on_main(|| {
                let view = NshView(self.retain());
                let length = view.try_state().and_then(|s| s.text.as_ref().map(|t| t.text.len_utf16()));
                if let Some(length) = length { crate::access::text_spans::select(&view, 0..length, range); }
            })
        }

        #[unsafe(method(accessibilitySelectedTextRange))]
        fn accessibility_text_range(&self) -> NSRange {
            crate::access::on_main(|| {
                let view = NshView(self.retain());
                let length = view.try_state().and_then(|s| s.text.as_ref().map(|t| t.text.len_utf16()));
                length.and_then(|length| crate::access::text_spans::selection(&view, 0..length))
                    .map_or(NSRange::new(objc2_foundation::NSNotFound as usize, 0), |(range, _)| range)
            })
        }

        #[unsafe(method_id(accessibilitySelectedText))]
        fn accessibility_selected_text(&self) -> Option<Retained<NSString>> {
            crate::access::on_main(|| {
                let view = NshView(self.retain());
                let length = view.try_state().and_then(|s| s.text.as_ref().map(|t| t.text.len_utf16()));
                length.and_then(|length| crate::access::text_spans::selection(&view, 0..length))
                    .map(|(_, text)| NSString::from_str(&text))
            })
        }

        // The attributes [`crate::access::settle`] writes when first asked
        // for: AppKit's own answer, once they are.
        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own answer, as its setter set it.
                unsafe { msg_send![super(self), isAccessibilityElement] }
            })
        }

        #[unsafe(method(isAccessibilityHidden))]
        fn is_accessibility_hidden(&self) -> bool {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own answer, as its setter set it.
                unsafe { msg_send![super(self), isAccessibilityHidden] }
            })
        }

        #[unsafe(method_id(accessibilityRole))]
        fn accessibility_role(&self) -> Option<Retained<NSString>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own answer, as its setter set it.
                unsafe { msg_send![super(self), accessibilityRole] }
            })
        }

        #[unsafe(method_id(accessibilitySubrole))]
        fn accessibility_subrole(&self) -> Option<Retained<NSString>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own answer, as its setter set it.
                unsafe { msg_send![super(self), accessibilitySubrole] }
            })
        }

        #[unsafe(method_id(accessibilityHelp))]
        fn accessibility_help(&self) -> Option<Retained<NSString>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own answer, as its setter set it.
                unsafe { msg_send![super(self), accessibilityHelp] }
            })
        }

        #[unsafe(method_id(accessibilityMinValue))]
        fn accessibility_min_value(&self) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own answer, as its setter set it.
                unsafe { msg_send![super(self), accessibilityMinValue] }
            })
        }

        #[unsafe(method_id(accessibilityMaxValue))]
        fn accessibility_max_value(&self) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own answer, as its setter set it.
                unsafe { msg_send![super(self), accessibilityMaxValue] }
            })
        }

        #[unsafe(method_id(accessibilityValueDescription))]
        fn accessibility_value_description(&self) -> Option<Retained<NSString>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own answer, as its setter set it.
                unsafe { msg_send![super(self), accessibilityValueDescription] }
            })
        }

        #[unsafe(method(isAccessibilityEnabled))]
        fn is_accessibility_enabled(&self) -> bool {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own answer, as its setter set it.
                unsafe { msg_send![super(self), isAccessibilityEnabled] }
            })
        }

        #[unsafe(method(isAccessibilitySelected))]
        fn is_accessibility_selected(&self) -> bool {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own answer, as its setter set it.
                unsafe { msg_send![super(self), isAccessibilitySelected] }
            })
        }

        #[unsafe(method(isAccessibilityExpanded))]
        fn is_accessibility_expanded(&self) -> bool {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own answer, as its setter set it.
                unsafe { msg_send![super(self), isAccessibilityExpanded] }
            })
        }

        #[unsafe(method(accessibilityDisclosureLevel))]
        fn accessibility_disclosure_level(&self) -> isize {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own answer, as its setter set it.
                unsafe { msg_send![super(self), accessibilityDisclosureLevel] }
            })
        }

        // `AXInvalid` beside AppKit's attributes while the content is
        // invalid ([`crate::access::invalid`]): NSAccessibility has no
        // property for it, so it is answered here, as WebKit does.
        #[unsafe(method_id(accessibilityAttributeNames))]
        fn accessibility_attribute_names(&self) -> Retained<NSArray> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own attributes, from its NSAccessibility
                // properties.
                let names: Retained<NSArray> =
                    unsafe { msg_send![super(self), accessibilityAttributeNames] };
                if self.ivars().state.try_borrow().is_ok_and(|s| crate::access::invalid(&s)) {
                    let name = NSString::from_str(crate::access::INVALID_ATTRIBUTE);
                    // SAFETY: an array of attribute names, which are strings.
                    unsafe { msg_send![&*names, arrayByAddingObject: &*name] }
                } else {
                    names
                }
            })
        }

        #[unsafe(method_id(accessibilityAttributeValue:))]
        fn accessibility_attribute_value(&self, attribute: &NSString) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                if attribute.to_string() == crate::access::INVALID_ATTRIBUTE {
                    let invalid =
                        self.ivars().state.try_borrow().is_ok_and(|s| crate::access::invalid(&s));
                    let value = NSString::from_str(if invalid { "true" } else { "false" });
                    Some(Retained::into_super(Retained::into_super(value)))
                } else {
                    // SAFETY: NSView's own answer, from its NSAccessibility
                    // properties.
                    unsafe { msg_send![super(self), accessibilityAttributeValue: attribute] }
                }
            })
        }

        // Its label, else for a view that folds its content the texts in
        // it ([`crate::access::content_label`]).
        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own label, as `setAccessibilityLabel:` set it.
                let own: Option<Retained<NSString>> =
                    unsafe { msg_send![super(self), accessibilityLabel] };
                own.or_else(|| {
                    crate::access::content_label(&NshView(self.retain()))
                        .map(|name| NSString::from_str(&name))
                })
            })
        }

        // Its value, else for static text that folds its content (an
        // option, a tree item) the texts in it
        // ([`crate::access::content_value`]).
        #[unsafe(method_id(accessibilityValue))]
        fn accessibility_value(&self) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own value, as `setAccessibilityValue:` set it.
                let own: Option<Retained<AnyObject>> =
                    unsafe { msg_send![super(self), accessibilityValue] };
                own.or_else(|| {
                    crate::access::content_value(&NshView(self.retain()))
                        .map(|name| Retained::into_super(Retained::into_super(NSString::from_str(&name))))
                })
            })
        }

        // The app's custom actions ([`crate::access::custom_actions`]),
        // VoiceOver's actions rotor.
        #[unsafe(method_id(accessibilityCustomActions))]
        fn accessibility_custom_actions(
            &self,
        ) -> Option<Retained<NSArray<objc2_app_kit::NSAccessibilityCustomAction>>> {
            crate::access::on_main(|| {
                crate::access::custom_actions(&NshView(self.retain()))
            })
        }

        // AppKit's action names, with the standard actions the view
        // declares ([`crate::access::action_names`]).
        #[unsafe(method_id(accessibilityActionNames))]
        fn accessibility_action_names(&self) -> Retained<NSArray<NSString>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                // SAFETY: NSView's own action names, from its role and
                // accessibility properties.
                let names: Retained<NSArray<NSString>> =
                    unsafe { msg_send![super(self), accessibilityActionNames] };
                crate::access::action_names(&NshView(self.retain()), names)
            })
        }

        // A scroll area's bar on its axis ([`crate::access::scroll_bar`]).
        #[unsafe(method_id(accessibilityVerticalScrollBar))]
        fn accessibility_vertical_scroll_bar(&self) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                crate::access::scroll_bar::bar(&NshView(self.retain()), true)
                    .map(|bar| bar.into_super().into_super().into_super())
            })
        }

        #[unsafe(method_id(accessibilityHorizontalScrollBar))]
        fn accessibility_horizontal_scroll_bar(&self) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                crate::access::scroll_bar::bar(&NshView(self.retain()), false)
                    .map(|bar| bar.into_super().into_super().into_super())
            })
        }

        #[unsafe(method_id(accessibilityRows))]
        fn accessibility_rows(&self) -> Option<Retained<NSArray>> {
            crate::access::on_main(|| {
                crate::access::table::rows(&NshView(self.retain()))
                    .map(|rows| crate::access::table::array(&rows))
            })
        }

        #[unsafe(method_id(accessibilityVisibleRows))]
        fn accessibility_visible_rows(&self) -> Option<Retained<NSArray>> {
            crate::access::on_main(|| {
                crate::access::table::rows(&NshView(self.retain())).map(|rows| {
                    crate::access::table::array(&rows.into_iter().filter(NshView::shown).collect::<Vec<_>>())
                })
            })
        }

        #[unsafe(method_id(accessibilityColumns))]
        fn accessibility_columns(&self) -> Option<Retained<NSArray>> {
            crate::access::on_main(|| {
                crate::access::table::columns(&NshView(self.retain()), false)
            })
        }

        #[unsafe(method_id(accessibilityVisibleColumns))]
        fn accessibility_visible_columns(&self) -> Option<Retained<NSArray>> {
            crate::access::on_main(|| {
                crate::access::table::columns(&NshView(self.retain()), true)
            })
        }

        #[unsafe(method_id(accessibilityVisibleCells))]
        fn accessibility_visible_cells(&self) -> Option<Retained<NSArray>> {
            crate::access::on_main(|| {
                crate::access::table::visible_cells(&NshView(self.retain()))
            })
        }

        // The active descendant the view names, else AppKit's
        // ([`crate::access::active_descendant`]).
        #[unsafe(method_id(accessibilitySelectedChildren))]
        fn accessibility_selected_children(&self) -> Option<Retained<NSArray>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                match crate::access::active_descendant(&NshView(self.retain())) {
                    Some(active) => Some(NSArray::from_retained_slice(&[active])),
                    // SAFETY: NSView's own answer.
                    None => unsafe { msg_send![super(self), accessibilitySelectedChildren] },
                }
            })
        }

        // The views it controls ([`crate::access::controlled`]).
        #[unsafe(method_id(accessibilityLinkedUIElements))]
        fn accessibility_linked_ui_elements(&self) -> Option<Retained<NSArray>> {
            crate::access::on_main(|| {
                crate::access::settle(&NshView(self.retain()));
                match crate::access::controlled(&NshView(self.retain())) {
                    Some(linked) => Some(linked),
                    // SAFETY: NSView's own answer.
                    None => unsafe { msg_send![super(self), accessibilityLinkedUIElements] },
                }
            })
        }

        #[unsafe(method_id(accessibilitySelectedRows))]
        fn accessibility_selected_rows(&self) -> Option<Retained<NSArray>> {
            crate::access::on_main(|| {
                crate::access::table::rows(&NshView(self.retain())).map(|rows| {
                    crate::access::table::array(&rows.into_iter().filter(|r| r.ns().isAccessibilitySelected()).collect::<Vec<_>>())
                })
            })
        }

        #[unsafe(method(accessibilityRowCount))]
        fn accessibility_row_count(&self) -> isize {
            crate::access::on_main(|| {
                crate::access::table::rows(&NshView(self.retain())).map_or(0, |r| r.len() as isize)
            })
        }

        #[unsafe(method(accessibilityColumnCount))]
        fn accessibility_column_count(&self) -> isize {
            crate::access::on_main(|| {
                crate::access::table::column_count(&NshView(self.retain())) as isize
            })
        }

        #[unsafe(method(accessibilityIndex))]
        fn accessibility_index(&self) -> isize {
            crate::access::on_main(|| {
                crate::access::table::row_index(&NshView(self.retain())).map_or(0, |i| i as isize)
            })
        }

        #[unsafe(method(accessibilityRowIndexRange))]
        fn accessibility_row_index_range(&self) -> NSRange {
            crate::access::on_main(|| {
                crate::access::table::range(&NshView(self.retain()), false)
            })
        }

        #[unsafe(method(accessibilityColumnIndexRange))]
        fn accessibility_column_index_range(&self) -> NSRange {
            crate::access::on_main(|| {
                crate::access::table::range(&NshView(self.retain()), true)
            })
        }

        #[unsafe(method_id(accessibilityCellForColumn:row:))]
        fn accessibility_cell(&self, column: isize, row: isize) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                crate::access::table::cell(&NshView(self.retain()), column, row)
                    .map(|v| v.ns().retain().into_super().into_super().into_super())
            })
        }

        #[unsafe(method_id(accessibilityHeader))]
        fn accessibility_header(&self) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                crate::access::table::header(&NshView(self.retain()))
                    .map(|v| v.ns().retain().into_super().into_super().into_super())
            })
        }

        #[unsafe(method_id(accessibilityColumnHeaderUIElements))]
        fn accessibility_column_headers(&self) -> Option<Retained<NSArray>> {
            crate::access::on_main(|| {
                crate::access::table::headers(&NshView(self.retain()))
                    .map(|headers| crate::access::table::array(&headers))
            })
        }

        #[unsafe(method(viewDidMoveToSuperview))]
        fn view_did_move_to_superview(&self) {
            crate::sight::moved();
            // AppKit resets the layer's geometry when it attaches the
            // view: views placed before they were inserted lose their
            // transforms.
            NshView(self.retain()).set_layer_geometry();
            // Its place in a transformed ancestor may have changed even
            // when its own transform did not.
            NshView(self.retain()).sharpen();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn view_did_move_to_window(&self) {
            crate::sight::moved();
            // Out of its window: AppKit tells every view under a removed
            // one, a whole page's thousands when it is replaced. Nothing
            // below matters off screen (geometry and density are set again
            // when it is attached, which tells it again), and each view's
            // walk of its ancestors cost milliseconds per page removed. A
            // surface's root still hears it.
            if self.window().is_none() && !self.ivars().has_surface() {
                return;
            }
            NshView(self.retain()).set_layer_geometry();
            NshView(self.retain()).rescale();
            // Leaves (#2066) are in no window for AppKit to tell.
            NshView(self.retain()).rescale_children();
            if self.ivars().has_window() {
                self.install_tracking();
            }
            if let Some(surface) = self.surface() {
                self.install_tracking();
                crate::system::window_changed(&surface);
                // What was mounted before the view was in a window was put
                // off: a host app may insert the view after its app's first
                // batches, and an idle surface has no frame to revisit at.
                if self.window().is_some() {
                    surface.revisit();
                    crate::shader::window_shown(&surface);
                }
            }
        }

        // Hidden or shown, itself or with an ancestor (AppKit tells every
        // view under it): what was out of sight under it may show.
        #[unsafe(method(viewDidHide))]
        fn view_did_hide(&self) {
            self.ivars().ns_hidden.set(self.isHidden());
            crate::sight::moved();
            // SAFETY: NSView's own handling.
            unsafe { msg_send![super(self), viewDidHide] }
        }

        #[unsafe(method(viewDidUnhide))]
        fn view_did_unhide(&self) {
            self.ivars().ns_hidden.set(self.isHidden());
            crate::sight::moved();
            // SAFETY: NSView's own handling.
            unsafe { msg_send![super(self), viewDidUnhide] }
            // What changed while it was hidden (a host app hides a view
            // scrolled out of sight) was put off; an idle surface has no
            // frame to revisit at.
            if let Some(surface) = self.surface() {
                surface.revisit();
            }
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn view_did_change_effective_appearance(&self) {
            crate::decor::apply_drop_shadow(&NshView(self.retain()));
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn view_did_change_backing_properties(&self) {
            let view = NshView(self.retain());
            view.rescale();
            view.rescale_children();
            // Decoded for the density of the screen it was on.
            crate::image::resume(&view);
            if let Some(surface) = self.surface() {
                crate::system::window_changed(&surface);
            } else if let Some(surface) = self.ivars().upgrade_window() {
                // The app's primary window may be this one.
                surface.window_environment();
            }
        }
    }
);

impl ViewObj {
    // Only the root stores a surface. A focused child (a Tab stop) uses its
    // ancestors for keyboard handling; drawing and pointer hooks stay root-only.
    fn keyboard_surface(&self) -> Option<std::rc::Rc<Surface>> {
        self.root_surface(Self::input_surface)
    }

    /// The marked text this view composes as a text input client, if any.
    fn custom_marked(&self) -> Option<String> {
        let surface = self.keyboard_surface()?;
        let view = NshView(self.retain());
        crate::text_input::custom_marked(&surface, &view)
    }

    /// Extracts plain text from an AppKit `NSTextInputClient` string argument,
    /// which may be either an `NSString` or an `NSAttributedString`.
    fn client_text(object: &AnyObject) -> Option<String> {
        if let Some(string) = object.downcast_ref::<NSString>() {
            Some(string.to_string())
        } else {
            object
                .downcast_ref::<NSAttributedString>()
                .map(|attributed| attributed.string().to_string())
        }
    }

    /// Whether this view is its window's first responder, and not only an
    /// ancestor a key bubbles to.
    fn is_first_responder(&self) -> bool {
        self.window()
            .and_then(|window| window.firstResponder())
            .is_some_and(|responder| std::ptr::addr_eq(&*responder, self))
    }

    /// Hands `event` to the input method, which calls this responder's
    /// `NSTextInputClient` methods.
    fn interpret(&self, event: &NSEvent) {
        let events = NSArray::from_slice(&[event]);
        // SAFETY: NSResponder's own method on the main thread.
        let _: () = unsafe { msg_send![self, interpretKeyEvents: &*events] };
    }

    /// Discards AppKit's active marked-text session on this view, even after
    /// `onTextInput` was removed from its event mask.
    fn discard_marked_text(&self) {
        // SAFETY: NSView's superclass `inputContext` on the main thread.
        let context: Option<Retained<NSTextInputContext>> =
            unsafe { msg_send![super(self), inputContext] };
        if let Some(context) = context {
            context.discardMarkedText();
        }
    }

    /// `of` for this view, else for its nearest root: an ancestor, or the
    /// logical parent of an overlay shown in a panel of its own
    /// ([`crate::popup`]).
    fn root_surface(
        &self,
        of: impl Fn(&Self) -> Option<std::rc::Rc<Surface>>,
    ) -> Option<std::rc::Rc<Surface>> {
        if let Some(surface) = of(self) {
            return Some(surface);
        }
        let mut parent = superview(self);
        while let Some(view) = parent {
            if let Some(root) = view.downcast_ref::<ViewObj>()
                && let Some(surface) = of(root)
            {
                return Some(surface);
            }
            parent = superview(&view);
        }
        // A view of an overlay shown in a panel of its own
        // ([`crate::popup`]): its root view is its logical ancestor.
        if crate::popup::any_open() {
            let mut parent = NshView::from_ns(self).and_then(|v| v.parent_view());
            while let Some(view) = parent {
                if let Some(surface) = of(&view.0) {
                    return Some(surface);
                }
                parent = view.parent_view();
            }
        }
        None
    }

    /// Whether this view is a window root (the surface's root or an app `<Window>`'s root).
    fn is_window_root(&self) -> bool {
        self.ivars().has_surface() || self.ivars().has_window()
    }

    fn surface(&self) -> Option<std::rc::Rc<Surface>> {
        self.ivars().upgrade_surface()
    }

    /// The surface whose content this root view shows: its own, or that of
    /// the app whose window it is ([`NshView::set_window_of`]). `None` for
    /// a view that is no root.
    fn content_surface(&self) -> Option<std::rc::Rc<Surface>> {
        self.surface().or_else(|| self.ivars().upgrade_window())
    }

    /// [`Self::content_surface`] of this view's root: the selection's menu
    /// items and Services read the selection from it, also when the first
    /// responder is a focused child (a Tab stop).
    fn menu_surface(&self) -> Option<std::rc::Rc<Surface>> {
        self.root_surface(Self::content_surface)
    }

    /// [`Self::content_surface`], unless this root's window is under a modal
    /// dialog ([`crate::window::is_blocked`]): side-effect-free (no
    /// `input::enter`, no beep), for AppKit queries like
    /// `acceptsFirstResponder`.
    fn unblocked_content_surface(&self) -> Option<std::rc::Rc<Surface>> {
        if let Some(surface) = self.surface() {
            return (!crate::window::is_blocked(&surface, None)).then_some(surface);
        }
        let surface = self.ivars().upgrade_window()?;
        let root = NshView(self.retain());
        (!crate::window::is_blocked(&surface, Some(&root))).then_some(surface)
    }

    /// The surface an event reaching this view goes to, when it is a root:
    /// the surface's own, or a window of the app's own's
    /// ([`NshView::set_window_of`]). The surface's input then picks in this
    /// view's window ([`crate::input::enter`]).
    ///
    /// A window under a modal dialog of the app's own takes no input
    /// ([`crate::window::blocked`]).
    fn input_surface(&self) -> Option<std::rc::Rc<Surface>> {
        if let Some(surface) = self.surface() {
            if crate::window::blocked(&surface, None) {
                return None;
            }
            crate::input::enter(&surface, None);
            return Some(surface);
        }
        let surface = self.ivars().upgrade_window()?;
        let root = NshView(self.retain());
        if crate::window::blocked(&surface, Some(&root)) {
            return None;
        }
        crate::input::enter(&surface, Some(root));
        Some(surface)
    }

    /// Undo or Redo chosen from the menu: the binding of its key where the
    /// focus is, else the next responder that answers `action` (the
    /// window's undo manager, which a focused text field's edits use).
    fn history_command(&self, role: MenuRole, action: Sel, sender: Option<&AnyObject>) {
        if let Some(surface) = self.keyboard_surface()
            && self.menu_binding(&surface, role, true)
        {
            return;
        }
        // SAFETY: AppKit's responder chain, read and sent a standard
        // action on the main thread.
        unsafe {
            if let Some(next) = self.nextResponder() {
                next.tryToPerform_with(action, sender);
            }
        }
    }

    /// Whether the first responder above this view that answers `action`
    /// enables `item`, as AppKit would have asked without this view.
    fn next_validates(&self, item: &objc2_app_kit::NSMenuItem, action: Sel) -> bool {
        // SAFETY: AppKit's responder chain, read on the main thread.
        let mut next = unsafe { self.nextResponder() };
        while let Some(responder) = next {
            if responder.respondsToSelector(action) {
                if !responder.respondsToSelector(sel!(validateMenuItem:)) {
                    return true;
                }
                // SAFETY: an NSMenuItemValidation method returning BOOL.
                let enabled: objc2::runtime::Bool =
                    unsafe { msg_send![&*responder, validateMenuItem: item] };
                return enabled.as_bool();
            }
            // SAFETY: as above.
            next = unsafe { responder.nextResponder() };
        }
        false
    }

    /// An Edit menu command chosen in the menu rather than by its key
    /// (Copy's Cmd+C): whether a binding of its key takes it where the
    /// focus is, reported when `fire`. A pressed key already ran the
    /// bindings in the keyboard monitor before the menu's key equivalent
    /// reached here, so a key-down in flight takes nothing.
    fn menu_binding(&self, surface: &std::rc::Rc<Surface>, role: MenuRole, fire: bool) -> bool {
        let pressed = NSApplication::sharedApplication(self.mtm())
            .currentEvent()
            .is_some_and(|e| e.r#type() == NSEventType::KeyDown);
        if fire && pressed {
            return false;
        }
        let (Some(window), Some(stroke)) = (self.window(), crate::keymap::menu_keystroke(role))
        else {
            return false;
        };
        crate::keymap::command(surface, &window, stroke, fire)
    }

    /// What the root's `hitTest:` returns inside it: a hosted AppKit view
    /// nsh's picking lands on (past overlays that let the pointer
    /// through), else the root itself. `point` is in the root's
    /// superview's coordinates.
    fn root_hit(&self, point: NSPoint) -> Retained<NSView> {
        let me = || Retained::from(&**self);
        // A query AppKit makes at any time: it picks in this root and leaves
        // the input's window (`input::enter`) to the events. A window under
        // a modal dialog of the app's own hands nothing to its hosted views.
        let own = self.surface().is_none();
        let Some(surface) = self.surface().or_else(|| self.ivars().upgrade_window()) else {
            return me();
        };
        let root = NshView(self.retain());
        if crate::window::is_blocked(&surface, own.then_some(&root)) {
            return me();
        }
        let outer = superview(self);
        let p = self.convertPoint_fromView(point, outer.as_deref());
        let native = match crate::input::hit_target(&root, p.x as f32, p.y as f32) {
            Some(crate::input::HitTarget::Native(native)) => native,
            Some(crate::input::HitTarget::InteractiveGlass(content)) => {
                // Interactive Liquid Glass reacts only when AppKit's hit view is
                // a descendant of `NSGlassEffectView`. Returning its `contentView`
                // on primary presses (and direct hitTest:/sendEvent:) keeps NSH's
                // picking authoritative over children and padding alike.
                if interactive_glass_event(self.mtm())
                    && content.window().as_deref() == self.window().as_deref()
                {
                    return content;
                }
                return me();
            }
            None => return me(),
        };
        // A web view that does not scroll leaves wheels to the app's
        // scroll views (an embedded page in a scrolling screen).
        if scrolling(self.mtm()) && crate::native::passes_wheel(&surface, &native) {
            return me();
        }
        // An input keeps only the wheels its own text scrolls by; the rest
        // scroll the app around it, as over a web textarea.
        if let Some(event) = scroll_event(self.mtm())
            && crate::text_input::passes_wheel(&surface, &native, &event)
        {
            return me();
        }
        let Some(holder) = superview(&native) else {
            return me();
        };
        let q = holder.convertPoint_fromView(point, outer.as_deref());
        native.hitTest(q).unwrap_or_else(me)
    }

    /// An AppKit tracking area can still get events when its window lets
    /// the pointer through.
    fn ignores_mouse_events(&self) -> bool {
        self.window()
            .is_some_and(|window| window.ignoresMouseEvents())
    }

    fn tracking_pointer(&self, event: &NSEvent) {
        if !self.ignores_mouse_events() {
            self.pointer(event);
        }
    }

    fn pointer(&self, event: &NSEvent) {
        #[cfg(feature = "dev")]
        {
            let surface = self.surface().or_else(|| self.ivars().upgrade_window());
            if surface.is_some_and(|s| not_the_tests(&s, event)) {
                return;
            }
        }
        if let Some(surface) = self.input_surface() {
            if crate::input::saw_hosted(&surface, event) {
                return;
            }
            // Drags may scroll or pan (a frame for the performance
            // monitor); the rest changes the screen through the engine.
            let drag = matches!(
                event.r#type(),
                NSEventType::LeftMouseDragged
                    | NSEventType::RightMouseDragged
                    | NSEventType::OtherMouseDragged
            );
            surface.measure(drag, || crate::input::event(&surface, event));
        }
    }

    /// Mouse moves, enters and exits over the root (hover, cursors).
    fn install_tracking(&self) {
        let mut root = self.ivars().root.borrow_mut();
        let r = root.get_or_insert_with(Box::default);
        if std::mem::replace(&mut r.tracking, true) {
            return;
        }
        drop(root);
        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::CursorUpdate
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: the owner (this view) outlives the tracking area, which
        // it holds itself.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(self),
                None,
            )
        };
        self.addTrackingArea(&area);
    }
}

/// Ivars of [`Container`].
pub(crate) struct ContainerIvars {
    /// As [`Ivars`]'s `foreign`: a subview that may not stay ours can have
    /// come in since a scan last found none ([`first_foreign`]).
    foreign: Cell<bool>,
    /// True when this container is an `NSGlassEffectView.contentView`: when
    /// interactive glass is active, `root_hit` / `PopupHost::hit` returns it
    /// to AppKit and it forwards pointer events to its enclosing root or popup
    /// host so NSH handles each press once.
    glass_content: bool,
    /// `(surface_key, root_id)` remembered while any mouse button press is in
    /// flight on a `glass_content` container, so matching drags and releases
    /// still reach the root if interactive `glassEffect` turns off or the glass view
    /// (or its popover) detaches mid-press.
    press_root: Cell<Option<(u64, NodeId)>>,
    /// Bitmask of mouse buttons currently held (`1 << 0` left, `1 << 1` right,
    /// `1 << 2` other) so releasing a secondary button never clears
    /// `press_root` while the primary button is still held.
    press_buttons: Cell<usize>,
}

define_class!(
    /// Holds a view's children ([`NshView::container`]): flipped, the
    /// view's size, scrolled by its bounds origin.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ContainerIvars]
    #[name = "NshContainer"]
    pub(crate) struct Container;

    unsafe impl NSObjectProtocol for Container {}

    impl Container {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {}

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, event: Option<&NSEvent>) -> bool {
            if self.ivars().glass_content {
                true
            } else {
                // SAFETY: NSView's default acceptsFirstMouse:.
                unsafe { msg_send![super(self), acceptsFirstMouse: event] }
            }
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            if self.ivars().glass_content {
                false
            } else {
                // SAFETY: NSView's default mouseDownCanMoveWindow.
                unsafe { msg_send![super(self), mouseDownCanMoveWindow] }
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            // SAFETY: the fallback calls NSView's inherited mouse handler.
            self.route_pointer(event, || unsafe { msg_send![super(self), mouseDown: event] });
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            // SAFETY: the fallback calls NSView's inherited mouse handler.
            self.route_pointer(event, || unsafe { msg_send![super(self), mouseDragged: event] });
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            // SAFETY: the fallback calls NSView's inherited mouse handler.
            self.route_pointer(event, || unsafe { msg_send![super(self), mouseUp: event] });
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            // SAFETY: the fallback calls NSView's inherited mouse handler.
            self.route_pointer(event, || unsafe { msg_send![super(self), rightMouseDown: event] });
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, event: &NSEvent) {
            // SAFETY: the fallback calls NSView's inherited mouse handler.
            self.route_pointer(event, || unsafe { msg_send![super(self), rightMouseDragged: event] });
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, event: &NSEvent) {
            // SAFETY: the fallback calls NSView's inherited mouse handler.
            self.route_pointer(event, || unsafe { msg_send![super(self), rightMouseUp: event] });
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            // SAFETY: the fallback calls NSView's inherited mouse handler.
            self.route_pointer(event, || unsafe { msg_send![super(self), otherMouseDown: event] });
        }

        #[unsafe(method(otherMouseDragged:))]
        fn other_mouse_dragged(&self, event: &NSEvent) {
            // SAFETY: the fallback calls NSView's inherited mouse handler.
            self.route_pointer(event, || unsafe { msg_send![super(self), otherMouseDragged: event] });
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            // SAFETY: the fallback calls NSView's inherited mouse handler.
            self.route_pointer(event, || unsafe { msg_send![super(self), otherMouseUp: event] });
        }

        // As [`ViewObj`]'s: what comes into its subviews.
        #[unsafe(method(didAddSubview:))]
        fn did_add_subview(&self, subview: &NSView) {
            note_added(&self.ivars().foreign, subview);
            // SAFETY: NSView's own notification, on the main thread.
            unsafe { msg_send![super(self), didAddSubview: subview] }
        }

        #[unsafe(method(setSubviews:))]
        fn set_subviews(&self, subviews: &NSArray<NSView>) {
            self.ivars().foreign.set(true);
            // SAFETY: NSView's own setter, on the main thread.
            unsafe { msg_send![super(self), setSubviews: subviews] }
            self.ivars().foreign.set(true);
        }

        #[unsafe(method(replaceSubview:with:))]
        fn replace_subview(&self, old: &NSView, new: &NSView) {
            self.ivars().foreign.set(true);
            // SAFETY: NSView's own replacement, on the main thread.
            unsafe { msg_send![super(self), replaceSubview: old, with: new] }
            self.ivars().foreign.set(true);
        }

        // As [`ViewObj`]'s: children inside `<Scroll>`/`<List>` or clip-shadow
        // containers are placed by [`NshView::place`]. Without this override,
        // every child resize calls `[superview setNeedsLayout:YES]` on the
        // container, making AppKit walk the whole window tree
        // (`_findAnySubviewNeedingAutoLayoutEngine` and
        // `_buildLayerTreeWithOwnLayerRequirement:`) on the next commit.
        // Containers holding a hosted AppKit view or an `NSGlassEffectView`
        // `contentView` (`glass_content`) keep AppKit layout.
        #[unsafe(method(setNeedsLayout:))]
        fn set_needs_layout(&self, flag: bool) {
            if flag && !self.ivars().glass_content && first_foreign(self).is_none() {
                return;
            }
            // SAFETY: NSView's own setter, on the main thread.
            unsafe { msg_send![super(self), setNeedsLayout: flag] }
        }
    }
);

impl Container {
    /// A new, empty container at `frame` (also a navigation screen's
    /// backdrop, `crate::navigation`). Its subviews are not known to be all
    /// ours until a first scan ([`first_foreign`]).
    pub(crate) fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Container> {
        Self::create(mtm, frame, false)
    }

    /// A new, empty container mounted as an `NSGlassEffectView.contentView`.
    pub(crate) fn new_glass_content(mtm: MainThreadMarker, frame: NSRect) -> Retained<Container> {
        Self::create(mtm, frame, true)
    }

    fn create(mtm: MainThreadMarker, frame: NSRect, glass_content: bool) -> Retained<Container> {
        let this = mtm.alloc::<Container>().set_ivars(ContainerIvars {
            foreign: Cell::new(true),
            glass_content,
            press_root: Cell::new(None),
            press_buttons: Cell::new(0),
        });
        // SAFETY: NSView's designated initializer.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    /// The owning root `NshView` (for a main window, `<Window>`, embedded
    /// `AppView`, or `PopupHost` overlay panel) that handles pointer events
    /// for this glass content container.
    fn glass_root(&self) -> Option<(NshView, (u64, NodeId))> {
        if let Some((surface_key, root_id)) = self.ivars().press_root.get() {
            let surface = Surface::with_key(surface_key)?;
            return Some((
                crate::window::root_view(&surface, root_id)?,
                (surface_key, root_id),
            ));
        }
        let mut parent = superview(self);
        while let Some(view) = parent {
            if let Some(obj) = view.downcast_ref::<ViewObj>()
                && let Some(surface) = obj.content_surface()
            {
                let root = NshView(obj.retain());
                let key = (surface.key(), root.id());
                return Some((root, key));
            }
            if let Some(popup) = view.downcast_ref::<crate::popup::PopupHost>() {
                let root = popup.root()?;
                return Some((root, popup.root_key()));
            }
            parent = superview(&view);
        }
        None
    }

    /// Forwards a mouse event directly to the owning root's `pointer` handler
    /// (reusing the exact same path as root `ViewObj` and `PopupHost`) while
    /// pinning the owning root across all held mouse buttons in case
    /// interactive `glassEffect` turns off or the glass view (or its popover)
    /// detaches mid-press.
    fn route_pointer(&self, event: &NSEvent, inherited: impl FnOnce()) {
        if !self.ivars().glass_content {
            return inherited();
        }
        // A constructed NSEvent can report buttonNumber 0 even for rightMouseUp:.
        // Use its type for left and right and its number for additional buttons.
        let other = || {
            1usize
                .checked_shl(event.buttonNumber().max(2) as u32)
                .unwrap_or(0)
        };
        let (down_bit, up_bit) = match event.r#type() {
            NSEventType::LeftMouseDown => (1, 0),
            NSEventType::RightMouseDown => (2, 0),
            NSEventType::OtherMouseDown => (other(), 0),
            NSEventType::LeftMouseUp => (0, 1),
            NSEventType::RightMouseUp => (0, 2),
            NSEventType::OtherMouseUp => (0, other()),
            _ => (0, 0),
        };
        let target = self.glass_root();
        let ivars = self.ivars();
        if down_bit != 0 {
            ivars
                .press_buttons
                .set(ivars.press_buttons.get() | down_bit);
            if let Some((_, key)) = target {
                ivars.press_root.set(Some(key));
            }
        } else if up_bit != 0 {
            let remaining = ivars.press_buttons.get() & !up_bit;
            ivars.press_buttons.set(remaining);
            if remaining == 0 {
                ivars.press_root.set(None);
            }
        }
        if let Some((root, _)) = target {
            root.0.pointer(event);
        }
    }
}

/// Whether `view` is an app's view (or a container of one), as opposed to
/// a hosted AppKit view.
pub(crate) fn is_ours(view: &NSView) -> bool {
    view.downcast_ref::<ViewObj>().is_some()
        || view.downcast_ref::<Container>().is_some()
        || crate::visual::is_backdrop(view)
}

/// `rect` (a view's coordinates) in its container's, which the view's scroll
/// offset and zoom scale.
fn container_frame(view: &NshView, rect: Bounds<Points>) -> NSRect {
    let (origin, zoom) = crate::input::container_offset(view);
    let (ox, oy) = (origin.0, origin.1);
    ns_rect(
        rect.origin.x.0 / zoom + ox,
        rect.origin.y.0 / zoom + oy,
        rect.size.width.0 / zoom,
        rect.size.height.0 / zoom,
    )
}

/// Only our view and container classes remain ours regardless of changes
/// to their identifier. Backdrops are identified by a mutable identifier,
/// so their holders conservatively keep scanning.
fn stays_ours(view: &NSView) -> bool {
    view.downcast_ref::<ViewObj>().is_some() || view.downcast_ref::<Container>().is_some()
}

/// AppKit added `subview` to a view of ours holding subviews whose
/// tracking mark is `foreign` ([`first_foreign`]). Called for every add, so
/// it only reads `subview`'s class: nothing reentrant.
fn note_added(foreign: &Cell<bool>, subview: &NSView) {
    if !stays_ours(subview) {
        foreign.set(true);
    }
}

/// The tracking mark of `holder` ([`first_foreign`]), when it is a view of
/// ours that holds subviews. [`NshView::container`] only returns those.
fn foreign_mark(holder: &NSView) -> Option<&Cell<bool>> {
    if let Some(c) = holder.downcast_ref::<Container>() {
        return Some(&c.ivars().foreign);
    }
    holder.downcast_ref::<ViewObj>().map(|v| &v.ivars().foreign)
}

/// Whether `view`, already a subview of `container`, holds its window's
/// keyboard focus: re-adding it to `container` would take the focus out
/// of it (AppKit removes a view before adding it again).
fn holds_focus(container: &NSView, view: &NSView) -> bool {
    superview(view).as_deref() == Some(container) && focus_within(view)
}

/// Whether the first responder of `view`'s window is `view` or in it.
fn focus_within(view: &NSView) -> bool {
    let Some(responder) = view
        .window()
        .and_then(|w| crate::popup::focus_window(&w).firstResponder())
    else {
        return false;
    };
    responder
        .downcast_ref::<NSView>()
        .is_some_and(|focused| focused.isDescendantOf(view))
}

/// Moves `view`, a subview of `container`, below `above` (to the top
/// without one) by moving its siblings around it, so `view` never leaves
/// `container` and keeps the keyboard focus (a press that raises the
/// panel it focused, #3244). Siblings already in place stay.
fn restack_around(container: &NSView, view: &NSView, above: Option<&NSView>) {
    let siblings: Vec<Retained<NSView>> = container
        .subviews()
        .iter()
        .filter(|v| !std::ptr::eq(&**v, view))
        .collect();
    let at = above
        .and_then(|a| siblings.iter().position(|v| std::ptr::eq(&**v, a)))
        .unwrap_or(siblings.len());
    // Whether `lower` is directly below `upper` in `container`.
    let adjacent = |lower: &NSView, upper: &NSView| {
        let subviews = container.subviews();
        let mut previous: Option<Retained<NSView>> = None;
        for sub in subviews.iter() {
            if std::ptr::eq(&*sub, upper) {
                return previous.is_some_and(|p| std::ptr::eq(&*p, lower));
            }
            previous = Some(sub);
        }
        false
    };
    let mut upper: Retained<NSView> = Retained::from(view);
    for sibling in siblings[..at].iter().rev() {
        if !adjacent(sibling, &upper) {
            container.addSubview_positioned_relativeTo(
                sibling,
                NSWindowOrderingMode::Below,
                Some(&upper),
            );
        }
        upper = sibling.clone();
    }
    let mut lower: Retained<NSView> = Retained::from(view);
    for sibling in &siblings[at..] {
        if !adjacent(&lower, sibling) {
            container.addSubview_positioned_relativeTo(
                sibling,
                NSWindowOrderingMode::Above,
                Some(&lower),
            );
        }
        lower = sibling.clone();
    }
}

/// The lowest subview of `holder` that is not ours ([`is_ours`]), the one
/// an appended child goes below: what a scan of its subviews finds.
///
/// The scan is skipped while `holder`'s mark says nothing that may not stay
/// ours ([`stays_ours`]) can have come in since a scan last found only
/// views that stay ours: everything in it then still is ours, so the scan
/// would find nothing. The mark is cleared before a scan, so that what
/// AppKit adds while it runs (a host view's `identifier` may do anything)
/// marks it again, and set again after a scan that found a view that is
/// not ours or one that may not stay so (a host's view tagged as a
/// backdrop). Removals leave it: the next append scans once.
fn first_foreign(holder: &NSView) -> Option<Retained<NSView>> {
    let mark = foreign_mark(holder);
    if let Some(mark) = mark {
        if !mark.get() {
            return None;
        }
        mark.set(false);
    }
    let mut settled = true;
    let mut found = None;
    for v in holder.subviews().iter() {
        if !is_ours(&v) {
            found = Some(v);
            break;
        }
        settled = settled && stays_ours(&v);
    }
    if (found.is_some() || !settled)
        && let Some(mark) = mark
    {
        mark.set(true);
    }
    found
}

/// Whether the event AppKit handles is a mouse press.
fn clicking(mtm: MainThreadMarker) -> bool {
    use objc2_app_kit::{NSApplication, NSEventType};
    NSApplication::sharedApplication(mtm)
        .currentEvent()
        .is_some_and(|e| {
            matches!(
                e.r#type(),
                NSEventType::LeftMouseDown
                    | NSEventType::RightMouseDown
                    | NSEventType::OtherMouseDown
            )
        })
}

/// Whether the event AppKit handles (or the test agent hands the window)
/// is a mouse press.
pub(crate) fn pressing(mtm: MainThreadMarker) -> bool {
    scripted_type().map_or_else(
        || clicking(mtm),
        |t| {
            matches!(
                t,
                NSEventType::LeftMouseDown
                    | NSEventType::RightMouseDown
                    | NSEventType::OtherMouseDown
            )
        },
    )
}

/// Whether the event AppKit handles (or the test agent hands the window)
/// is a left mouse press.
pub(crate) fn left_pressing(mtm: MainThreadMarker) -> bool {
    use objc2_app_kit::NSApplication;
    scripted_type()
        .or_else(|| {
            NSApplication::sharedApplication(mtm)
                .currentEvent()
                .map(|e| e.r#type())
        })
        .is_some_and(|t| t == NSEventType::LeftMouseDown)
}

/// Whether the event AppKit handles is a mouse wheel or trackpad scroll.
fn scrolling(mtm: MainThreadMarker) -> bool {
    scroll_event(mtm).is_some()
}

/// Whether the current AppKit event (or a direct `hitTest:` / `sendEvent:` with
/// no `currentEvent`) should return an interactive glass `contentView` so
/// AppKit drives its press feedback, leaving scrolls, secondary clicks and
/// gestures on the root directly.
pub(crate) fn interactive_glass_event(mtm: MainThreadMarker) -> bool {
    let ty = SCRIPTED
        .with_borrow(|e| e.as_ref().map(|e| e.r#type()))
        .or_else(|| {
            objc2_app_kit::NSApplication::sharedApplication(mtm)
                .currentEvent()
                .map(|e| e.r#type())
        });
    matches!(
        ty,
        None | Some(
            NSEventType::LeftMouseDown | NSEventType::LeftMouseDragged | NSEventType::LeftMouseUp
        )
    )
}

/// The event AppKit handles, when it is a mouse wheel or trackpad scroll.
fn scroll_event(mtm: MainThreadMarker) -> Option<Retained<NSEvent>> {
    SCRIPTED
        .with_borrow(|e| e.clone())
        .or_else(|| objc2_app_kit::NSApplication::sharedApplication(mtm).currentEvent())
        .filter(|e| e.r#type() == NSEventType::ScrollWheel)
}

thread_local! {
    /// The event the test agent hands its window (`crate::synth`) while
    /// the window handles it: `sendEvent:` does not make it
    /// `NSApp.currentEvent`, which the root's `hitTest:` looks at.
    static SCRIPTED: RefCell<Option<Retained<NSEvent>>> = const { RefCell::new(None) };
}

thread_local! {
    /// The views leaves left since the last batch ended
    /// ([`NshView::compact_leaves`]).
    static GONE_LEAVES: RefCell<Vec<NshView>> = const { RefCell::new(Vec::new()) };
}

thread_local! {
    /// The leaves that went in bare in the batch being applied
    /// ([`NshView::insert_leaf`]); `None` outside one, when each gets its
    /// layer as it goes in.
    static BARE_LEAVES: RefCell<Option<Vec<NshView>>> = const { RefCell::new(None) };
}

/// A batch starts: its new texts may go in with no layer until
/// [`dress_shown_leaves`].
pub(crate) fn begin_bare_leaves() {
    BARE_LEAVES.with_borrow_mut(|bare| {
        bare.get_or_insert_default();
    });
}

/// The batch is applied and what it changed in sight is drawn: the leaves
/// that wait out of sight to be drawn stay bare; any other gets its layer.
pub(crate) fn dress_shown_leaves() {
    let bare = BARE_LEAVES.take().unwrap_or_default();
    for leaf in bare {
        if !leaf.is_stale() {
            leaf.dress();
        }
    }
}

/// Compacts the leaf lists of the views leaves left (at the end of a batch):
/// the leaves deleted are let go of then, not when the list is next read.
pub(crate) fn compact_gone_leaves() {
    let parents = GONE_LEAVES.take();
    for parent in parents {
        parent.compact_leaves();
    }
}

/// Whether mouse `event` is the user's while a test drives `surface`'s app.
/// Under `nsh test --target macos` the agent's mouse is the only one: the
/// user's (and the enters and exits AppKit derives from where it really is)
/// would change what a test hovers with where it happens to rest, and a
/// locked screen sends none.
#[cfg(feature = "dev")]
pub(crate) fn not_the_tests(surface: &Surface, event: &NSEvent) -> bool {
    surface.testing() && scripted_type().is_none() && !crate::synth::from_agent(event)
}

/// No test drives an app without the development support.
#[cfg(not(feature = "dev"))]
pub(crate) fn not_the_tests(_: &Surface, _: &NSEvent) -> bool {
    false
}

/// The type of the event the test agent hands its window now.
pub(crate) fn scripted_type() -> Option<NSEventType> {
    SCRIPTED.with_borrow(|e| e.as_ref().map(|e| e.r#type()))
}

/// Runs `f` (which hands `event` to a window) with `event` as the one
/// AppKit handles, for the root's `hitTest:`.
#[cfg(any(feature = "dev", feature = "terminal", test))]
pub(crate) fn scripted<R>(event: &NSEvent, f: impl FnOnce() -> R) -> R {
    let old = SCRIPTED.replace(Some(event.retain()));
    let r = f();
    SCRIPTED.set(old);
    r
}

/// `view`'s superview.
/// Whether `view` is `ancestor` or in its subtree, as `isDescendantOf:`,
/// with the views of an overlay shown in a panel of its own
/// ([`crate::popup`]) counted in its root's: AppKit sees them in the panel,
/// while the keyboard focus, the keys and the modals treat them as part of
/// the window they belong to. A native view inside one of ours (an input's
/// editor) is in what that view is in.
pub(crate) fn is_descendant(view: &NSView, ancestor: &NSView) -> bool {
    if view.isDescendantOf(ancestor) {
        return true;
    }
    if !crate::popup::any_open() {
        return false;
    }
    let mut at = Some(view.retain());
    while let Some(v) = at {
        if let Some(ours) = NshView::from_ns(&v) {
            return ours.is_within(ancestor);
        }
        // An input's pad raised above the overlay (`set_raised`).
        if let Some(overlay) = crate::popup::overlay_in(&v) {
            return overlay.is_within(ancestor);
        }
        at = superview(&v);
    }
    false
}

pub(crate) fn superview(view: &NSView) -> Option<Retained<NSView>> {
    // SAFETY: a plain getter, on the main thread (views are main-thread
    // only); AppKit keeps the superview alive while `view` is in it.
    unsafe { view.superview() }
}

thread_local! {
    /// The views the batch being applied gives the `Cell` role: their props
    /// arrive after their `Insert`, as the mount is bottom-up (#2066).
    pub(crate) static CELL_IDS: RefCell<std::collections::HashSet<NodeId>> = RefCell::default();
    /// The views the batch being applied gives a listener, tracked states,
    /// or props or a style a leaf's layer cannot show: those come after
    /// their `Insert` too, and one made a leaf meanwhile would become a view
    /// again, its siblings with it (#2066).
    pub(crate) static VIEW_IDS: RefCell<std::collections::HashSet<NodeId>> = RefCell::default();
}

/// Makes `view` layer-backed with the policies every view of ours uses.
fn setup(view: &NSView) {
    view.setWantsLayer(true);
    view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::OnSetNeedsDisplay);
    if let Some(layer) = view.layer() {
        layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
    }
}

/// The view of one node: a cheap handle (cloning retains).
#[derive(Clone)]
pub(crate) struct NshView(Retained<ViewObj>);

impl std::fmt::Debug for NshView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.state();
        write!(f, "NshView({} {:?})", s.id, s.kind)
    }
}

impl PartialEq for NshView {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(&*self.0, &*other.0)
    }
}

impl Eq for NshView {}

impl std::ops::Deref for NshView {
    type Target = ViewObj;

    fn deref(&self) -> &ViewObj {
        &self.0
    }
}

/// The marker used to allocate a content layer's delegate. In production it
/// comes from the main-thread view; unit tests run on libtest workers, where
/// the delegate (a plain `NSObject` subclass) and its detached `CALayer` are
/// still thread-confined and safe to allocate.
fn content_delegate_mtm(_view: &ViewObj) -> MainThreadMarker {
    #[cfg(test)]
    {
        if let Some(mtm) = MainThreadMarker::new() {
            return mtm;
        }
        // SAFETY: the marker is used only to allocate `Drawer`, an NSObject
        // subclass, and never to touch `view` or a shared AppKit object.
        unsafe { MainThreadMarker::new_unchecked() }
    }
    #[cfg(not(test))]
    MainThreadMarker::from(_view)
}

/// Where a text view's dedicated selection `CAShapeLayer` attaches so that it
/// always composites strictly behind the text's glyphs.
pub(crate) struct SelectionPlacement {
    pub(crate) host: Retained<CALayer>,
    pub(crate) below: Option<Retained<CALayer>>,
    pub(crate) position: CGPoint,
    pub(crate) size: CGSize,
    pub(crate) z: CGFloat,
    pub(crate) transform: CATransform3D,
    pub(crate) opacity: f32,
    pub(crate) hidden: bool,
}

impl NshView {
    /// A new, detached view of node `id`.
    pub(crate) fn new(mtm: MainThreadMarker, id: NodeId, kind: ViewKind) -> Self {
        Self::new_with(mtm, id, kind, false)
    }

    /// A new, detached view of node `id` for the mounter. Plain views and
    /// texts are made with no backing layer: most in a dense page are leaves
    /// whose layer is a sublayer of their parent's (cell boxes or text content
    /// layers), and making the backing layer is more than half of what a view
    /// costs to create (#2066). It gets one when it goes into the view
    /// hierarchy, or when anything but a frame, a bare style, events, props or
    /// accessibility comes for it ([`NshView::ensure_backed`]).
    pub(crate) fn mounted(mtm: MainThreadMarker, id: NodeId, kind: ViewKind) -> Self {
        Self::new_with(
            mtm,
            id,
            kind,
            matches!(kind, ViewKind::View | ViewKind::Text),
        )
    }

    /// A weak reference to it for what outlives its node (a selection).
    pub(crate) fn weak(&self) -> objc2::rc::Weak<ViewObj> {
        self.ivars().weakly_held.set(true);
        objc2::rc::Weak::from_retained(&self.0)
    }

    /// Whether this handle is all that keeps the view alive.
    pub(crate) fn sole_owner(&self) -> bool {
        self.0.retainCount() == 1
    }

    /// Lets go of this deleted view, and of the leaves it alone still
    /// holds, and puts the texts among them that can be another node's in
    /// `spare`, up to `limit`.
    ///
    /// Freeing an `NSView` is most of what releasing a page of texts costs:
    /// AppKit takes each out of a key view loop it never was in.
    pub(crate) fn recycle(self, spare: &mut Vec<NshView>, limit: usize) {
        // Held elsewhere (its parent, a client): it keeps what it is.
        if !self.sole_owner() {
            return;
        }
        let leaves = self.ivars().leaf_kids.take();
        if let Some(leaves) = leaves {
            let LeafChildren {
                leaves, kids_order, ..
            } = *leaves;
            drop(kids_order);
            for leaf in leaves {
                NshView(leaf).recycle(spare, limit);
            }
        }
        if spare.len() < limit && self.clear_for_reuse() {
            spare.push(self);
        }
    }

    /// Makes a text that never was more than a leaf what [`Self::mounted`]
    /// returns, if nothing can tell it from a new one: AppKit has nothing of
    /// it but its frame, and nothing refers to it.
    fn clear_for_reuse(&self) -> bool {
        let ivars = self.ivars();
        if self.kind() != ViewKind::Text
            || ivars.backed.get()
            || ivars.weakly_held.get()
            || ivars.ns_hidden.get()
            // Written on its `NSView` with nobody asking.
            || self.state().access().is_some_and(|a| a.test_id.is_some())
            || self.ns().subviews().count() != 0
            // A client was given its attributes, or itself.
            || crate::access::asked()
        {
            return false;
        }
        ivars.reset(Ivars::new(self.id(), ViewKind::Text, true));
        self.ns().setFrame(NSRect::ZERO);
        true
    }

    /// A view [`Self::recycle`] kept, as node `id`'s.
    pub(crate) fn reused(self, id: NodeId) -> Self {
        self.ivars().state.borrow_mut().id = id;
        self
    }

    /// Gives it its backing layer if it was made without one, with what
    /// its layer shows written again: its leaves' box, decoration,
    /// opacity, transform and visibility.
    pub(crate) fn ensure_backed(&self) {
        if self.ivars().backed.replace(true) {
            return;
        }
        setup(self.ns());
        if self.is_leaf_layer() {
            // Its box shows it in its parent's layer.
        } else {
            let host = self.with_body(NSView::layer);
            self.clear_box_sides();
            if let Some(b) = self.ivars().cell_box.borrow_mut().take() {
                // Its leaves went in its box while it had no layer: they go in
                // its layer, where a view's leaves are (a container it gets
                // later takes them from there).
                crate::surface::quiet(|| {
                    // SAFETY: a main-thread read of the box's sublayers. Copied
                    // first: moving one out of the box mutates the array.
                    if let (Some(host), Some(leaves)) = (&host, unsafe { b.sublayers() }) {
                        for leaf in leaves.to_vec() {
                            host.addSublayer(&leaf);
                        }
                    }
                    b.removeFromSuperlayer();
                });
            }
            if let Some(host) = &host
                && let Some((layer, _)) = self.ivars().content.borrow().as_deref()
                && layer.superlayer().is_none()
            {
                crate::surface::quiet(|| host.addSublayer(layer));
            }
        }
        self.restyle();
        self.set_layer_geometry();
    }

    fn new_with(mtm: MainThreadMarker, id: NodeId, kind: ViewKind, lazy: bool) -> Self {
        let obj = mtm.alloc::<ViewObj>().set_ivars(Ivars::new(id, kind, lazy));
        // SAFETY: NSView's designated initializer.
        let obj: Retained<ViewObj> = unsafe { msg_send![super(obj), initWithFrame: NSRect::ZERO] };
        if !lazy {
            setup(&obj);
        }
        let view = NshView(obj);
        if kind == ViewKind::Scroll {
            view.ensure_container();
        }
        view
    }

    /// Makes this the root view of `surface`: it takes the surface's mouse
    /// and keyboard events and reports its size.
    pub(crate) fn set_surface(&self, surface: Weak<Surface>) {
        self.ivars()
            .root
            .borrow_mut()
            .get_or_insert_with(Box::default)
            .surface = surface;
    }

    /// Makes this the root view of a window of `surface`'s app
    /// (`Window.open`; `Weak::new()` when it leaves it): it takes the
    /// window's mouse and keyboard events for the surface, and its resizes
    /// are reported as the window's ([`crate::window`]).
    pub(crate) fn set_window_of(&self, surface: Weak<Surface>) {
        let active = surface.strong_count() > 0;
        {
            let mut root = self.ivars().root.borrow_mut();
            if active {
                root.get_or_insert_with(Box::default).window = surface;
            } else if let Some(r) = root.as_deref_mut() {
                r.window = surface;
            }
        }
        // The root may already be attached: viewDidMoveToWindow ran
        // before it belonged to this surface's window.
        if active {
            self.0.install_tracking();
        }
    }

    /// From an AppKit view of ours, if it is one.
    pub(crate) fn from_ns(view: &NSView) -> Option<NshView> {
        view.downcast_ref::<ViewObj>().map(|v| NshView(v.retain()))
    }

    /// The AppKit view.
    pub(crate) fn ns(&self) -> &NSView {
        &self.0
    }

    pub(crate) fn discard_marked_text(&self) {
        self.0.discard_marked_text();
    }

    /// Its state.
    pub(crate) fn state(&self) -> Ref<'_, ViewState> {
        self.ivars().state.borrow()
    }

    /// Its state, to change. Call [`NshView::changed`] or
    /// [`NshView::moved`] afterwards.
    pub(crate) fn state_mut(&self) -> RefMut<'_, ViewState> {
        crate::access::table::invalidate();
        self.ivars().state.borrow_mut()
    }

    /// Its state, unless it is borrowed to change.
    pub(crate) fn try_state(&self) -> Option<Ref<'_, ViewState>> {
        self.ivars().state.try_borrow().ok()
    }

    /// Its state, to change, unless it is borrowed.
    pub(crate) fn try_state_mut(&self) -> Option<RefMut<'_, ViewState>> {
        self.ivars().state.try_borrow_mut().ok()
    }

    /// Node id.
    pub(crate) fn id(&self) -> NodeId {
        self.state().id
    }

    /// The surface the view is in (its root's), while it is in one.
    pub(crate) fn surface(&self) -> Option<std::rc::Rc<Surface>> {
        self.0.keyboard_surface()
    }

    /// Kind.
    pub(crate) fn kind(&self) -> ViewKind {
        self.state().kind
    }

    /// The view containing this element's paint and subviews. Scroll and
    /// clipping containers, when present, live in this coordinate space.
    pub(crate) fn with_body<R>(&self, f: impl FnOnce(&NSView) -> R) -> R {
        // An AppKit callback may change the hierarchy. Retain the optional
        // glass container across it; the ordinary view is already held by self.
        let glass = self.ivars().glass_content.borrow().clone();
        f(glass.as_deref().unwrap_or(self.ns()))
    }

    pub(crate) fn has_glass_content(&self) -> bool {
        self.ivars().glass_content.borrow().is_some()
    }

    /// The `NSGlassEffectView.contentView` container when this view hosts
    /// active interactive Liquid Glass (macOS 27+).
    pub(crate) fn interactive_glass_content(&self) -> Option<Retained<NSView>> {
        self.state()
            .decor()
            .and_then(|d| d.interactive_glass_content())
            .map(Retained::from)
    }

    /// The layer for paint that belongs between the glass and its children.
    pub(crate) fn glass_layer(&self) -> Option<Retained<CALayer>> {
        self.ivars()
            .glass_content
            .borrow()
            .as_ref()
            .and_then(|v| v.layer())
    }

    /// Move the existing children without changing their NSH parent or order.
    /// AppKit subviews carry their own layers. The remaining paint between
    /// background and front border includes layer-only text and cell children.
    pub(crate) fn set_glass_content(&self, content: Option<Retained<NSView>>) {
        let from = self.with_body(|v| v.retain());
        *self.ivars().glass_content.borrow_mut() = content;
        let to = self.with_body(|v| v.retain());
        // Snapshot the mixed drawing order before moving a view moves its backing layer.
        let src = from.layer();
        let dst = to.layer();
        // SAFETY: a main-thread read, copied before any mutations.
        let layers = src
            .as_ref()
            .and_then(|l| unsafe { l.sublayers() })
            .map(|ls| ls.to_vec());
        for child in from.subviews().to_vec() {
            if !crate::visual::is_backdrop(&child) {
                to.addSubview(&child);
            }
        }
        if let (Some(src), Some(dst), Some(layers)) = (src, dst, layers) {
            let mut above = None;
            for layer in layers.into_iter().rev() {
                let parent = layer.superlayer();
                if parent.as_deref() == Some(&src)
                    && (crate::decor::BEHIND..=crate::decor::IN_FRONT).contains(&layer.zPosition())
                {
                    if let Some(sibling) = above.as_deref() {
                        dst.insertSublayer_below(&layer, Some(sibling));
                    } else {
                        dst.addSublayer(&layer);
                    }
                } else if parent.as_deref() != Some(&dst) {
                    continue;
                }
                above = Some(layer);
            }
        }
    }

    /// The view that holds its children: its container, or itself.
    pub(crate) fn container(&self) -> Retained<NSView> {
        match &*self.ivars().container.borrow() {
            Some(c) => Retained::from(&**c),
            None => self.with_body(|v| v.retain()),
        }
    }

    /// Its container, if it has one.
    pub(crate) fn container_view(&self) -> Option<Retained<NSView>> {
        self.ivars()
            .container
            .borrow()
            .as_ref()
            .map(|c| Retained::from(&**c))
    }

    /// Gives it a container (moving its children into it), if it has none.
    pub(crate) fn ensure_container(&self) -> Retained<NSView> {
        if let Some(c) = self.container_view() {
            return c;
        }
        let mtm = content_delegate_mtm(&self.0);
        let c = Container::new(mtm, self.ns().bounds());
        setup(&c);
        let children = self.child_views();
        let body = self.with_body(|v| v.retain());
        let first_native = first_foreign(&body);
        match first_native {
            Some(native) => body.addSubview_positioned_relativeTo(
                &c,
                NSWindowOrderingMode::Below,
                Some(&native),
            ),
            None => body.addSubview(&c),
        }
        self.compact_leaves();
        if self
            .ivars()
            .leaf_kids
            .borrow()
            .as_deref()
            .is_none_or(|lc| lc.leaves.is_empty())
        {
            for child in &children {
                c.addSubview(child.ns());
            }
        }
        // Leaves (#2066) move into the container's layer, and stay leaves.
        if self.has_leaves()
            && let Some(to) = c.layer()
        {
            for leaf in &children {
                if let Some(layer) = leaf.made_layer() {
                    to.addSublayer(&layer);
                }
            }
        }
        *self.ivars().container.borrow_mut() = Some(c.clone());
        self.size_container();
        Retained::from(&*c as &NSView)
    }

    /// Sizes the container to the view's bounds.
    fn size_container(&self) {
        if let Some(c) = &*self.ivars().container.borrow() {
            let f = self.state().frame;
            let origin = crate::scroll::bounds_origin(self);
            let zoom = CGFloat::from(crate::scroll::zoom(self));
            let frame = ns_rect(0.0, 0.0, f.size.width.0, f.size.height.0);
            c.setFrame(frame);
            c.setBounds(NSRect::new(
                NSPoint::new(origin.0 as CGFloat, origin.1 as CGFloat),
                CGSize::new(frame.size.width / zoom, frame.size.height / zoom),
            ));
            if let Some(layer) = c.layer() {
                layer.setSublayerTransform(IDENTITY);
            }
        }
        // A fading-edge mask covers the bounds.
        crate::scroll::update_fade(self);
    }

    /// The origin of the container's bounds as AppKit has it: the last
    /// committed scroll offset, possibly stale while the offset shows as
    /// a layer transform.
    pub(crate) fn container_bounds_origin(&self) -> (f32, f32) {
        self.container_view().map_or((0.0, 0.0), |c| {
            let o = c.bounds().origin;
            (o.x as f32, o.y as f32)
        })
    }

    /// Shows the scroll offset by translating the container layer's
    /// sublayers `(dx, dy)` points: the pixels move without view geometry
    /// changing, so AppKit walks no descendant geometry (`setBoundsOrigin`
    /// invalidates every descendant's window geometry — focus, tracking
    /// areas, cursor rects — each scroll step, which is the scroll jank).
    /// [`NshView::commit_bounds`] syncs the views once it settles.
    pub(crate) fn set_layer_scroll(&self, dx: f32, dy: f32) {
        let Some(layer) = self.container_view().and_then(|c| c.layer()) else {
            return;
        };
        let scale = self.backing_scale().max(1.0);
        let mut t = IDENTITY;
        t.m41 = snap_to_scale(dx, scale);
        t.m42 = snap_to_scale(dy, scale);
        layer.setSublayerTransform(t);
    }

    /// Commits the scroll offset to the container's bounds origin (and the
    /// zoom to its size) and drops the layer transform: a no-op visually
    /// (the transform carried exactly the committed-to-live difference),
    /// one subtree walk for AppKit to learn where things are; none when
    /// they are there. The origin is snapped to the backing pixels, as the
    /// live transform is ([`NshView::set_layer_scroll`]): a content point
    /// is `zoom` points on screen.
    pub(crate) fn commit_bounds(&self, x: f32, y: f32) {
        let c = self.ensure_container();
        // In AppKit's floats: unzoomed, the bounds' size is the frame's.
        let zoom = CGFloat::from(crate::scroll::zoom(self));
        let grid = self.backing_scale().max(1.0) * zoom;
        let size = c.frame().size;
        let bounds = NSRect::new(
            NSPoint::new(snap_to_scale(x, grid), snap_to_scale(y, grid)),
            CGSize::new(size.width / zoom, size.height / zoom),
        );
        if c.bounds() != bounds {
            c.setBounds(bounds);
        }
        if let Some(layer) = c.layer() {
            layer.setSublayerTransform(IDENTITY);
        }
        crate::scroll::place_shifted(self);
        // A fading-edge mask stays over the viewport the bounds moved to.
        crate::scroll::update_fade(self);
    }

    /// Invalidates the terminal capture for native visual work outside engine batches.
    #[cfg(feature = "terminal")]
    pub(crate) fn invalidate_capture(&self) {
        if let Some(surface) = self.0.keyboard_surface()
            && surface.terminal.get()
        {
            surface
                .capture_revision
                .set(surface.capture_revision.get().wrapping_add(1));
            let wake = surface.terminal_wake.borrow().clone();
            if let Some(wake) = wake {
                wake();
            }
        }
    }

    /// Something it draws changed: content (text, canvas) is drawn again
    /// and the decoration applied again.
    pub(crate) fn changed(&self) {
        // What it drew where it was (a shadow that shrinks, an opacity
        // that goes) is a backdrop's too.
        crate::shader::ui_changing(self);
        self.restyle();
        self.redraw();
        crate::shader::ui_changed(self);
    }

    /// Its style changed: the decoration is applied again (the content is
    /// drawn again separately, [`NshView::redraw`]).
    pub(crate) fn restyle(&self) {
        // Opacity is the layer's (an animated one changes without a move).
        if let Some(layer) = self.made_layer() {
            layer.setOpacity(self.state().opacity().clamp(0.0, 1.0));
        }
        crate::decor::apply(self);
    }

    /// Marks its content as changed out of sight (or not); whether that
    /// changed the mark.
    pub(crate) fn set_stale(&self, stale: bool) -> bool {
        if self.ivars().stale.replace(stale) == stale {
            return false;
        }
        self.adjust_waiting(1, stale);
        true
    }

    /// Whether its content changed out of sight and waits to show
    /// ([`crate::mount::Mounter::draw_when_shown`]).
    pub(crate) fn is_stale(&self) -> bool {
        self.ivars().stale.get()
    }

    /// Marks whether its frame waits to be placed; true if that changed.
    pub(crate) fn set_unplaced(&self, unplaced: bool) -> bool {
        if self.ivars().unplaced.replace(unplaced) == unplaced {
            return false;
        }
        self.adjust_waiting(1, unplaced);
        true
    }

    /// Whether this view or any descendant has deferred drawing or placement.
    pub(crate) fn has_waiting(&self) -> bool {
        self.ivars().waiting.get() != 0
    }

    /// Carries changed marks (or a moved subtree's marks) up the tree.
    /// Transform frames only read the count; they never walk descendants.
    fn adjust_waiting(&self, count: u32, added: bool) {
        if count == 0 {
            return;
        }
        let mut at = Some(self.clone());
        while let Some(view) = at {
            let waiting = &view.ivars().waiting;
            waiting.set(if added {
                waiting.get() + count
            } else {
                waiting.get() - count
            });
            at = view.parent_view();
        }
    }

    /// Desired frame of its `content` layer in the view's space, or `None`
    /// when nothing visible is painted (avoiding empty backing stores).
    fn desired_content_bounds(&self) -> Option<CGRect> {
        let size = self.ns().frame().size;
        if size.width <= 0.0 || size.height <= 0.0 {
            return None;
        }
        let state = self.state();
        if !state.draws() {
            return None;
        }
        if let Some(drawn) = &state.text {
            let width = crate::text::drawn_width(drawn, size.width, state.clips());
            // Underlines can reach under the box.
            let below = if state.clips() {
                0.0
            } else {
                crate::text::underline_overflow(&drawn.layout)
            };
            return Some(CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(width, size.height + below),
            ));
        }
        state.canvas.as_ref()?.content_bounds(size)
    }

    /// Removes any retained content and overlay layers so Core Animation
    /// releases their backing stores immediately.
    fn clear_content_layers(&self) {
        if self.is_leaf_layer() {
            // A leaf's content layer is what shows it in its parent: kept
            // (in its place among its siblings), only emptied, with no size
            // as a layer that holds no picture ([`Self::resize_content_layers`]).
            if let Some((layer, _)) = self.ivars().content.borrow().as_deref() {
                // SAFETY: clearing the layer's contents.
                unsafe { layer.setContents(None) };
                layer.setBounds(CGRect::ZERO);
                // It shows no atlas place any more: what Core Animation draws
                // into it later is all of its picture.
                if layer.contentsRect() != crate::text::UNIT_RECT {
                    layer.setContentsRect(crate::text::UNIT_RECT);
                }
            }
        } else if let Some(entry) = self.ivars().content.borrow_mut().take() {
            entry.0.removeFromSuperlayer();
        }
        if let Some(extra) = self.ivars().canvas_layers.borrow_mut().take() {
            if let Some((layer, _)) = extra.overlay {
                layer.removeFromSuperlayer();
            }
            if let Some(clip) = extra.pan_clip {
                clip.removeFromSuperlayer();
            }
        }
        self.ivars().rastered.set(false);
        self.clear_canvas_painted();
        crate::text::clear_selection_layer(self);
    }

    /// Placement for a text view's dedicated selection `CAShapeLayer`, always
    /// strictly behind the text's glyphs (below `content_layer` in the parent's
    /// layer for a leaf text, or at `decor::BEHIND * 0.75` behind
    /// `content_layer` in the view's own layer for a non-leaf text).
    pub(crate) fn selection_placement(&self) -> Option<SelectionPlacement> {
        if self.is_leaf_layer() {
            let content = self
                .ivars()
                .content
                .borrow()
                .as_deref()
                .map(|(l, _)| l.clone())?;
            let host = content.superlayer()?;
            return Some(SelectionPlacement {
                host,
                position: content.position(),
                size: content.bounds().size,
                z: content.zPosition(),
                transform: content.transform(),
                opacity: content.opacity(),
                hidden: content.isHidden(),
                below: Some(content),
            });
        }
        let host = self.with_body(NSView::layer)?;
        let below = self
            .ivars()
            .content
            .borrow()
            .as_deref()
            .map(|(l, _)| l.clone());
        Some(SelectionPlacement {
            size: host.bounds().size,
            host,
            below,
            position: CGPoint::ZERO,
            z: crate::decor::BEHIND * 0.75,
            transform: IDENTITY,
            opacity: 1.0,
            hidden: false,
        })
    }

    /// Draws its content (text, canvas) again, if it draws any.
    pub(crate) fn redraw(&self) {
        // A canvas shown as tiles has no content layer.
        if crate::canvas::tiles::update(self, true) {
            self.clear_content_layers();
            return;
        }
        let Some((layer, _)) = self.content_layer() else {
            return;
        };
        let has_selection = self
            .try_state()
            .is_some_and(|s| s.text.as_ref().is_some_and(|t| t.shows_selection()));
        if self.show_raster(&layer) {
            if has_selection {
                crate::surface::quiet(|| crate::text::sync_selection(self));
            }
            return;
        }
        self.update_canvas_overlay();
        self.clear_canvas_painted();
        layer.setNeedsDisplay();
        if has_selection {
            crate::surface::quiet(|| crate::text::sync_selection(self));
        }
    }

    /// Shows the picture of its text the engine thread painted, if it has
    /// one that fits `layer` ([`crate::text::show_raster`]); whether it did.
    fn show_raster(&self, layer: &CALayer) -> bool {
        let shown = crate::text::show_raster(self, layer);
        if shown {
            self.ivars().rastered.set(true);
        }
        shown
    }

    /// Shows `moved`, its text painted again into a new atlas, if its
    /// content layer shows the text's place in the atlas at `from`
    /// ([`crate::text::show_moved`]); whether it did.
    pub(crate) fn show_moved(&self, moved: crate::text::Raster, from: usize) -> bool {
        if !self.ivars().rastered.get() {
            return false;
        }
        let Some(layer) = self
            .ivars()
            .content
            .borrow()
            .as_deref()
            .map(|(l, _)| l.clone())
        else {
            return false;
        };
        // SAFETY: reading the layer's contents.
        let contents = unsafe { layer.contents() };
        if contents.is_none_or(|c| Retained::as_ptr(&c) as usize != from) {
            return false;
        }
        crate::text::show_moved(self, &layer, moved)
    }

    /// Forgets what its canvas's content layer painted when the whole layer
    /// is invalidated.
    fn clear_canvas_painted(&self) {
        if let Ok(state) = self.0.ivars().state.try_borrow()
            && let Some(canvas) = &state.canvas
        {
            canvas.clear_painted();
        }
    }

    /// Whether `drawLayer:inContext:` returned while `state` was borrowed,
    /// clearing the flag.
    pub(crate) fn take_dropped_draw(&self) -> bool {
        self.ivars().dropped_draw.replace(false)
    }

    /// What its content layer must hold for a partial canvas redraw
    /// (`setNeedsDisplayInRect`) to keep the rest of the picture.
    pub(crate) fn canvas_painted(&self) -> Option<crate::canvas::Painted> {
        let content = self.ivars().content.borrow();
        let (layer, _) = content.as_deref()?;
        let frame = layer.frame();
        if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
            return None;
        }
        Some(crate::canvas::Painted {
            frame,
            scale: layer.contentsScale(),
            prefix_only: self.ivars().has_overlay(),
        })
    }

    /// Updates the small animated surface and reports a partition change.
    fn update_canvas_overlay(&self) -> bool {
        let bounds = self
            .state()
            .canvas
            .as_ref()
            .and_then(|canvas| canvas.layer_bounds(self.ns().frame().size));
        let mut extra = self.ivars().canvas_layers.borrow_mut();
        let Some(bounds) = bounds else {
            if let Some(c) = extra.as_deref_mut()
                && let Some((layer, _)) = c.overlay.take()
            {
                layer.removeFromSuperlayer();
                if c.pan_clip.is_none() {
                    *extra = None;
                }
                return true;
            }
            return false;
        };
        let c = extra.get_or_insert_with(Box::default);
        let changed = c.overlay.is_none();
        if changed {
            let Some(host) = self.with_body(NSView::layer) else {
                return false;
            };
            let mtm = content_delegate_mtm(&self.0);
            let drawer = mtm
                .alloc::<Drawer>()
                .set_ivars(objc2::rc::Weak::from_retained(&self.0));
            // SAFETY: NSObject's initializer.
            let drawer: Retained<Drawer> = unsafe { msg_send![super(drawer), init] };
            let layer = CALayer::new();
            layer.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*drawer)));
            layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
            layer.setContentsScale(self.content_scale(bounds.size));
            layer.setZPosition(crate::decor::BEHIND / 4.0);
            host.addSublayer(&layer);
            c.overlay = Some((layer, drawer));
        }
        if let Some((layer, _)) = &c.overlay {
            if layer.frame() != bounds {
                layer.setFrame(bounds);
                // A canvas that grew may no longer fit the 4096 pixel
                // bound its density was picked under.
                layer.setContentsScale(self.content_scale(bounds.size));
            }
            layer.setNeedsDisplay();
        }
        changed
    }

    /// The layer its content is drawn in (made on first use, sized to what it
    /// draws, or cleared when nothing visible is painted) and whether its
    /// frame changed or was just created.
    fn content_layer(&self) -> Option<(Retained<CALayer>, bool)> {
        let Some(bounds) = self.desired_content_bounds() else {
            self.clear_content_layers();
            return None;
        };
        self.dress();
        let existing = self
            .ivars()
            .content
            .borrow()
            .as_deref()
            .map(|(l, _)| l.clone());
        if let Some(layer) = existing {
            let frame_changed = self.content_frame(&layer) != bounds;
            if frame_changed {
                let resized = layer.bounds().size != bounds.size;
                self.set_content_frame(&layer, bounds);
                if resized {
                    layer.setContentsScale(self.content_scale(bounds.size));
                }
            }
            self.clip_content(&layer);
            return Some((layer, frame_changed));
        }
        let host = self.with_body(NSView::layer)?;
        let layer = self.new_content_layer(bounds);
        host.addSublayer(&layer);
        self.clip_content(&layer);
        Some((layer, true))
    }

    /// A new content layer at `bounds` (in no layer), kept as its content.
    fn new_content_layer(&self, bounds: CGRect) -> Retained<CALayer> {
        let mtm = content_delegate_mtm(&self.0);
        let drawer = mtm
            .alloc::<Drawer>()
            .set_ivars(objc2::rc::Weak::from_retained(&self.0));
        // SAFETY: NSObject's initializer.
        let drawer: Retained<Drawer> = unsafe { msg_send![super(drawer), init] };
        let layer = CALayer::new();
        layer.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*drawer)));
        layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
        // Drawn at once: text is cheap to draw, which measured faster than
        // asynchronously, and a canvas moves to Core Animation's threads
        // once it paints often (`canvas.rs`; paths and gradients are
        // costly: on the Stocks demo main-thread time per frame went from
        // 3.5 to 1.8 ms).
        layer.setDrawsAsynchronously(false);
        // A text keeps its picture through another size that still covers
        // it: never stretched, pinned to the visual top left (under the
        // flipped host layer Core Animation's vertical gravities are
        // inverted, so `kCAGravityBottomLeft` is the top left). The rest
        // draw again at their new size. Told by its kind: a leaf's layer is
        // made when it is inserted, before its text comes.
        if self.kind() == ViewKind::Text || self.state().text.is_some() {
            layer.setContentsGravity(unsafe { kCAGravityBottomLeft });
        }
        // The same density a sharpening walk would give it, capped by its
        // size: views that mount while an ancestor is scaled (cards while
        // a canvas zooms) may have missed the walk.
        layer.setContentsScale(self.content_scale(bounds.size));
        // Above the decoration behind it (fills, gradients, inset
        // shadows), below the children and the borders in front.
        layer.setZPosition(crate::decor::BEHIND / 2.0);
        layer.setFrame(bounds);
        *self.ivars().content.borrow_mut() = Some(Box::new((layer.clone(), drawer)));
        layer
    }

    /// Where its content layer is in its own space: a leaf's content layer
    /// is placed in its parent's, at its own origin
    /// ([`NshView::set_layer_geometry`]).
    fn content_frame(&self, layer: &CALayer) -> CGRect {
        if self.is_leaf_layer() {
            layer.bounds()
        } else {
            layer.frame()
        }
    }

    /// Puts its content layer at `bounds` ([`NshView::content_frame`]).
    fn set_content_frame(&self, layer: &CALayer, bounds: CGRect) {
        if self.is_leaf_layer() {
            layer.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), bounds.size));
        } else {
            layer.setFrame(bounds);
        }
    }

    /// Whether it is a text leaf with no layer yet: it went in out of sight
    /// ([`NshView::insert_leaf`]) and nothing has shown it or read its layer
    /// since. All the leaves of its parent are then bare, in the order of
    /// the parent's list.
    fn is_bare_leaf(&self) -> bool {
        self.is_leaf_layer()
            && self.kind() == ViewKind::Text
            && self.ivars().content.borrow().is_none()
    }

    /// Whether it has the layer that shows it, without making it.
    #[cfg(test)]
    pub(crate) fn has_layer(&self) -> bool {
        self.made_layer().is_some()
    }

    /// Whether it holds bare leaves ([`NshView::is_bare_leaf`]), which are
    /// all of its leaves.
    fn has_bare_leaves(&self) -> bool {
        let this = Retained::as_ptr(&self.0) as usize;
        self.ivars()
            .leaf_kids
            .borrow()
            .as_deref()
            .is_some_and(|lc| {
                lc.leaves
                    .iter()
                    .rev()
                    .find(|l| l.ivars().leaf_of.get() == this)
                    .is_some_and(|l| NshView(l.clone()).is_bare_leaf())
            })
    }

    /// Gives its bare leaves their layers, in their order, each where the
    /// leaf's state puts it: one of them shows, or its layer is asked for.
    fn dress_leaves(&self) {
        if !self.has_bare_leaves() {
            return;
        }
        let Some(host) = self.leaf_host_layer() else {
            return;
        };
        for leaf in self.leaf_children() {
            if !leaf.is_bare_leaf() {
                continue;
            }
            let size = leaf.ns().frame().size;
            let layer = leaf.new_content_layer(CGRect::new(CGPoint::new(0.0, 0.0), size));
            layer.setZPosition(0.0);
            // One out of sight is drawn once it shows.
            if !leaf.is_stale() {
                layer.setNeedsDisplay();
            }
            host.addSublayer(&layer);
            leaf.clip_content(&layer);
            // Made at the density its scale needs now, which may have
            // changed since the last walk marked it.
            leaf.ivars().sharpened.set(0.0);
            leaf.set_layer_geometry();
            if leaf
                .try_state()
                .is_some_and(|s| s.text.as_ref().is_some_and(|t| t.shows_selection()))
            {
                crate::text::sync_selection(&leaf);
            }
        }
    }

    /// Gives it its layer if it is a bare leaf, and its siblings theirs.
    fn dress(&self) {
        if self.is_bare_leaf()
            && let Some(parent) = self.parent_view()
        {
            crate::surface::quiet(|| parent.dress_leaves());
        }
    }

    /// The layer its position, transform, opacity and visibility go on:
    /// a leaf's content layer (made now for a bare leaf), or its view's
    /// layer.
    pub(crate) fn shown_layer(&self) -> Option<Retained<CALayer>> {
        self.dress();
        self.made_layer()
    }

    /// [`NshView::shown_layer`], or `None` for a bare leaf: for what a layer
    /// made later takes from the view's state anyway.
    fn made_layer(&self) -> Option<Retained<CALayer>> {
        if self.is_leaf_layer() {
            if let Some(b) = &*self.ivars().cell_box.borrow() {
                return Some(b.clone());
            }
            return self
                .ivars()
                .content
                .borrow()
                .as_deref()
                .map(|(l, _)| l.clone());
        }
        self.ns().layer()
    }

    /// Drops an out-of-sight stale text layer's outdated picture (`contents`),
    /// or cancels a pending first draw on a non-text content layer
    /// ([`crate::mount::Mounter::revisit`]).
    ///
    /// Text content layers use `kCAGravityBottomLeft` (unscaled, pinned to the
    /// visual top left) and leave `masksToBounds` off unless the view clips
    /// (#5335, #5341). Keeping an outdated bitmap on a deferred text lets a previously
    /// taller or wider picture protrude past a resized box into the viewport,
    /// and keeps pinning its shared atlas or pooled `IOSurface`.
    pub(crate) fn drop_stale_content(&self) {
        let is_text = self.kind() == ViewKind::Text || self.state().text.is_some();
        if let Some((layer, _)) = self.ivars().content.borrow().as_deref() {
            if is_text {
                // SAFETY: reading `contents` and clearing it drops any outdated
                // bitmap / `IOSurface` and also takes back any pending
                // `setNeedsDisplay` so Core Animation does not draw while
                // waiting out of sight.
                if layer.needsDisplay() || unsafe { layer.contents() }.is_some() {
                    unsafe { layer.setContents(None) };
                }
                // It shows no atlas place any more: what Core Animation draws
                // into it later is all of its picture (#5097).
                if layer.contentsRect() != crate::text::UNIT_RECT {
                    layer.setContentsRect(crate::text::UNIT_RECT);
                }
            } else if layer.needsDisplay()
                // SAFETY: only whether it has contents is read.
                && unsafe { layer.contents() }.is_none()
            {
                // Setting `contents` takes back `setNeedsDisplay`.
                // SAFETY: no contents is a valid `contents`.
                unsafe { layer.setContents(None) };
            }
        }
        if is_text {
            self.ivars().rastered.set(false);
        }
    }

    /// Its content layer, made (empty, at its size) if it has none: what
    /// shows it as a leaf.
    fn leaf_content_layer(&self) -> Retained<CALayer> {
        if self.kind() == ViewKind::View {
            return self.cell_box_layer();
        }
        if let Some((layer, _)) = self.ivars().content.borrow().as_deref() {
            return layer.clone();
        }
        let size = self.ns().frame().size;
        let layer = self.new_content_layer(CGRect::new(CGPoint::new(0.0, 0.0), size));
        // One out of sight is drawn once it shows.
        if !self.is_stale() {
            layer.setNeedsDisplay();
        }
        layer
    }

    /// Puts its content layer back in its view's layer, as a view's, once it
    /// is no longer a leaf.
    fn unleaf_content_layer(&self) {
        // One with no layer yet keeps its box until it gets one
        // ([`NshView::ensure_backed`]).
        if self.ivars().cell_box.borrow().is_some() {
            // Its view's layer draws the border there.
            self.clear_box_sides();
            if let Some(host) = self.with_body(NSView::layer) {
                if let Some(b) = self.ivars().cell_box.borrow_mut().take() {
                    crate::surface::quiet(|| {
                        // SAFETY: a main-thread read of the box's sublayers. Copied
                        // first: moving one out of the box mutates the array.
                        if let Some(leaves) = unsafe { b.sublayers() } {
                            for leaf in leaves.to_vec() {
                                host.addSublayer(&leaf);
                            }
                        }
                        b.removeFromSuperlayer();
                    });
                    self.ivars().box_paint.take();
                }
                return;
            }
            if let Some(b) = self.ivars().cell_box.borrow().clone() {
                b.removeFromSuperlayer();
                b.setTransform(IDENTITY);
                b.setOpacity(1.0);
                b.setHidden(false);
                b.setZPosition(0.0);
                b.setPosition(CGPoint::new(0.0, 0.0));
                // Its view's layer draws the decoration there.
                let old = self.ivars().box_paint.take();
                crate::decor::BoxPaint::default().write(old, &b);
            }
            return;
        }
        let Some(layer) = self
            .ivars()
            .content
            .borrow()
            .as_deref()
            .map(|(l, _)| l.clone())
        else {
            return;
        };
        layer.removeFromSuperlayer();
        layer.setTransform(IDENTITY);
        layer.setOpacity(1.0);
        layer.setHidden(false);
        layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
        layer.setZPosition(crate::decor::BEHIND / 2.0);
        let size = layer.bounds().size;
        layer.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), size));
        if let Some(host) = self.with_body(NSView::layer) {
            host.addSublayer(&layer);
        }
        if self
            .try_state()
            .is_some_and(|s| s.text.as_ref().is_some_and(|t| t.shows_selection()))
        {
            crate::surface::quiet(|| crate::text::sync_selection(self));
        }
    }

    /// Puts a panned canvas's content layer, which draws
    /// [`crate::canvas::PAN_MARGIN`] past each side of the view, in a layer
    /// clipping it to the view's bounds (a rectangle: no offscreen pass),
    /// and any other back in the view's layer.
    fn clip_content(&self, layer: &CALayer) {
        let panned = self.state().canvas.as_ref().is_some_and(|c| c.is_panned());
        let Some(host) = self.with_body(NSView::layer) else {
            return;
        };
        let mut extra = self.ivars().canvas_layers.borrow_mut();
        if !panned {
            if let Some(c) = extra.as_deref_mut()
                && let Some(clip) = c.pan_clip.take()
            {
                crate::surface::quiet(|| {
                    host.addSublayer(layer);
                    clip.removeFromSuperlayer();
                });
                if c.overlay.is_none() {
                    *extra = None;
                }
            }
            return;
        }
        let size = self.ns().frame().size;
        let bounds = CGRect::new(CGPoint::new(0.0, 0.0), size);
        let clip = &mut extra.get_or_insert_with(Box::default).pan_clip;
        crate::surface::quiet(|| {
            let c = clip.get_or_insert_with(|| {
                let c = CALayer::new();
                c.setAnchorPoint(CGPoint::new(0.0, 0.0));
                c.setMasksToBounds(true);
                // Where the content layer would be.
                c.setZPosition(crate::decor::BEHIND / 2.0);
                host.addSublayer(&c);
                c
            });
            if c.frame() != bounds {
                c.setFrame(bounds);
            }
            if !layer.superlayer().is_some_and(|s| std::ptr::eq(&*s, &**c)) {
                c.addSublayer(layer);
            }
        });
    }

    /// Moves a panned canvas's content layer with its pan
    /// ([`crate::canvas::CanvasState::pan_shift`]) without drawing it
    /// again: Core Animation composites the picture it holds where the pan
    /// puts it.
    pub(crate) fn shift_canvas(&self) {
        let panned = self.state().canvas.as_ref().is_some_and(|c| c.is_panned());
        if !panned {
            return;
        }
        let Some(bounds) = self.desired_content_bounds() else {
            return;
        };
        if let Some((layer, _)) = self.ivars().content.borrow().as_deref() {
            let frame = layer.frame();
            if frame != bounds
                && frame.size.width == bounds.size.width
                && frame.size.height == bounds.size.height
            {
                layer.setFrame(bounds);
            }
            // Where its next drawing around the pan happens: a drag keeps it
            // on Core Animation's threads from that drawing on, not only
            // from the one after (`drawLayer:inContext:` sets it after a
            // paint).
            let asynchronous = self
                .state()
                .canvas
                .as_ref()
                .is_some_and(|c| c.draws_asynchronously());
            if !self.ivars().has_overlay() && layer.drawsAsynchronously() != asynchronous {
                layer.setDrawsAsynchronously(asynchronous);
            }
        }
    }

    /// Its content layer got a new size: drawn again when it can be seen.
    /// A window's resize gives a new size to every text of a long page, and
    /// Core Animation draws each layer marked (`needsDisplayOnBoundsChange`
    /// did) wherever it is, seen or not.
    fn content_resized(&self) {
        if self.is_stale() {
            return;
        }
        let mut top = self.clone();
        while let Some(parent) = top.parent_view() {
            top = parent;
        }
        match top.ivars().upgrade_surface() {
            Some(surface) => {
                self.drop_stale_content();
                self.set_stale(true);
                surface.draw_when_shown(self.clone());
            }
            // Out of the tree: Core Animation draws a marked layer once it
            // is in one.
            None => self.redraw(),
        }
    }

    /// Device pixels per root point, including the host's bounds scale.
    /// NSH's own scroll zooms are counted by `inherited_scale` instead.
    pub(crate) fn backing_scale(&self) -> CGFloat {
        if let Some(surface) = self.0.keyboard_surface()
            && surface.terminal.get()
        {
            return surface.terminal_scale.get() as CGFloat;
        }
        let mut root = self.clone();
        while let Some(parent) = root.parent_view() {
            root = parent;
        }
        backing_scale_of(root.ns())
    }

    /// The scale its own transform's 2D axes apply, or 1 without one.
    fn layer_scale(&self) -> f64 {
        let transform = self.state().transform();
        transform
            .as_ref()
            .map_or(1.0, |m| transform_scale(&ca_transform(m)))
    }

    /// The scale the transforms and scroll zooms above it apply.
    fn inherited_scale(&self) -> f64 {
        let mut scale = 1.0;
        let mut parent = self.parent_view();
        while let Some(view) = parent {
            scale *= view.layer_scale() * f64::from(crate::scroll::zoom(&view));
            parent = view.parent_view();
        }
        scale
    }

    /// The device pixels per point a canvas's tiles are rasterized at
    /// (`canvas/tiles.rs`): its content layer's density, without the bound
    /// on a layer's size (a tile has its own).
    pub(crate) fn tile_pixel_ratio(&self) -> CGFloat {
        self.backing_scale() * raster_zoom(self.inherited_scale() * self.layer_scale())
    }

    /// The density its own content layer of `size` draws at for its place
    /// in the tree.
    fn content_scale(&self, size: CGSize) -> CGFloat {
        content_density(
            self.backing_scale(),
            raster_zoom(self.inherited_scale() * self.layer_scale()),
            size,
        )
    }

    /// Draws its content layers and its descendants' again at the density
    /// the scale of their transforms and scroll zooms needs. The scale is
    /// compared unquantized: a descendant can cross a density step while
    /// this view's own density holds, so a changed scale always walks.
    /// Translations never get here ([`scale_changed`]).
    pub(crate) fn sharpen(&self) {
        let inherited = self.inherited_scale();
        let own = inherited * self.layer_scale();
        let scale = own * f64::from(crate::scroll::zoom(self));
        if self.ivars().sharpened.get() == scale {
            return;
        }
        self.ivars().sharpened.set(scale);
        self.sharpen_subtree(inherited);
    }

    /// `parent` is the scale above it; its own transform and scroll zoom
    /// apply below it.
    fn sharpen_subtree(&self, parent: f64) {
        let own = parent * self.layer_scale();
        let below = own * f64::from(crate::scroll::zoom(self));
        // The mark covers the subtree: a later sharpening that only moves
        // this view, or a re-attachment, must not walk it again.
        self.ivars().sharpened.set(below);
        self.draw_zoomed(self.backing_scale(), raster_zoom(own));
        for child in self.child_views() {
            child.sharpen_subtree(below);
        }
    }

    /// Rescales this leaf and any nested leaves inside it (e.g. a plain view
    /// box holding inner boxes and text leaves) when their host window or its
    /// backing scale changes.
    fn rescale_leaves(&self) {
        self.rescale();
        self.rescale_children();
    }

    /// [`NshView::rescale_leaves`] for each of its leaves.
    fn rescale_children(&self) {
        let leaves = self.leaf_children();
        if leaves.is_empty() {
            return;
        }
        // Found once and carried down: a page attached to its window rescales
        // each of its texts, and each would walk to the root for them.
        let backing = self.backing_scale();
        let below =
            self.inherited_scale() * self.layer_scale() * f64::from(crate::scroll::zoom(self));
        for leaf in leaves {
            leaf.rescale_under(backing, below);
        }
    }

    /// Rescales it and its leaves in a window of `backing` scale, `parent`
    /// being the scale above it.
    fn rescale_under(&self, backing: CGFloat, parent: f64) {
        let own = parent * self.layer_scale();
        self.draw_zoomed(backing, raster_zoom(own));
        let leaves = self.leaf_children();
        if leaves.is_empty() {
            return;
        }
        let below = own * f64::from(crate::scroll::zoom(self));
        for leaf in leaves {
            leaf.rescale_under(backing, below);
        }
    }

    /// Its window, screen or content size changed: the content layers
    /// draw at the new density.
    fn rescale(&self) {
        if crate::canvas::tiles::update(self, true) {
            return;
        }
        // Most views draw no content of their own: their ancestors' scale
        // (a walk to the root, for each view a page attaches) is not needed.
        if self.ivars().content.borrow().is_none() && !self.ivars().has_overlay() {
            return;
        }
        let zoom = raster_zoom(self.inherited_scale() * self.layer_scale());
        self.draw_zoomed(self.backing_scale(), zoom);
    }

    /// Draws its content at `zoom` times the window's backing `scale`: the
    /// scale of the transforms above it, or a zoomable scroll view's zoom.
    /// Never below the backing scale and at most 4096 pixels a side.
    pub(crate) fn draw_zoomed(&self, scale: CGFloat, zoom: CGFloat) {
        if crate::canvas::tiles::update(self, true) {
            return;
        }
        let stale = self.is_stale();
        let update = |layer: &CALayer, clear_painted: bool| {
            let factor = content_density(scale, zoom, layer.bounds().size);
            if layer.contentsScale() != factor {
                if clear_painted {
                    self.clear_canvas_painted();
                }
                layer.setContentsScale(factor);
                if !stale {
                    layer.setNeedsDisplay();
                }
            }
        };
        if let Some((layer, _)) = self.ivars().content.borrow().as_deref() {
            update(layer, true);
        }
        if let Some(extra) = self.ivars().canvas_layers.borrow().as_deref()
            && let Some((layer, _)) = &extra.overlay
        {
            update(layer, false);
        }
    }

    /// Whether `rect` (in the view's space) lies inside an existing unpartitioned
    /// content layer that holds Core Animation's own backing store.
    fn rect_fits_content(
        &self,
        rect: nsh_core::Bounds<nsh_core::Points>,
    ) -> Option<Retained<CALayer>> {
        if self.ivars().has_overlay()
            || self.ivars().rastered.get()
            || self
                .state()
                .canvas
                .as_ref()
                .is_some_and(|c| c.has_layer_split())
        {
            return None;
        }
        let content = self.ivars().content.borrow();
        let (layer, _) = content.as_deref()?;
        let frame = self.content_frame(layer);
        let (rx0, ry0) = (rect.origin.x.0 as CGFloat, rect.origin.y.0 as CGFloat);
        let (rx1, ry1) = (
            rx0 + rect.size.width.0 as CGFloat,
            ry0 + rect.size.height.0 as CGFloat,
        );
        (frame.size.width > 0.0
            && frame.size.height > 0.0
            && rx0 >= frame.origin.x
            && ry0 >= frame.origin.y
            && rx1 <= frame.origin.x + frame.size.width
            && ry1 <= frame.origin.y + frame.size.height)
            .then(|| layer.clone())
    }

    /// Part of what it draws changed (`rect`, in its own coordinates, y
    /// down): only that is drawn again (a canvas's animated values, a
    /// text's recolored lines).
    pub(crate) fn redraw_rect(&self, rect: nsh_core::Bounds<nsh_core::Points>) {
        crate::shader::ui_changed(self);
        // When `before ∪ after` from `set_args` stays within the current tile
        // frame, skip rescanning all ops in `content_bounds` and keep the
        // existing backing store.
        let layer = if let Some(layer) = self.rect_fits_content(rect) {
            layer
        } else {
            let Some((layer, frame_changed)) = self.content_layer() else {
                return;
            };
            if self.show_raster(&layer) {
                return;
            }
            let changed = self.update_canvas_overlay();
            // A picture painted off the main thread is not Core Animation's
            // backing store: a part redrawn would start from an empty one.
            if frame_changed || changed || self.ivars().rastered.get() {
                self.clear_canvas_painted();
                layer.setNeedsDisplay();
            }
            if frame_changed || self.ivars().has_overlay() || changed || self.ivars().rastered.get()
            {
                return;
            }
            layer
        };
        let origin = self.content_frame(&layer).origin;
        let local_x = rect.origin.x.0 as CGFloat - origin.x;
        let local_y = rect.origin.y.0 as CGFloat - origin.y;
        // Layer space is y up unless its contents are flipped
        // (`drawLayer:inContext:` flips the drawing the same way).
        let y = if layer.contentsAreFlipped() {
            local_y
        } else {
            layer.bounds().size.height - (local_y + rect.size.height.0 as CGFloat)
        };
        layer.setNeedsDisplayInRect(CGRect::new(
            CGPoint::new(local_x, y),
            CGSize::new(rect.size.width.0 as CGFloat, rect.size.height.0 as CGFloat),
        ));
    }

    /// Whether any of it can be seen: in a window, not hidden, and not
    /// entirely clipped away by its ancestors (a list row out of sight).
    /// Only ancestors that clip their children (`overflow: hidden`, scroll
    /// views, stacks, ...) and the root (the window shows only it) cut it
    /// off: what overflows any other ancestor shows, as in CSS (a label
    /// centered on a zero-width anchor).
    pub(crate) fn shown(&self) -> bool {
        thread_local! {
            /// Kept for its allocations: animated canvases in sight ask on
            /// every frame.
            static SIGHTS: RefCell<crate::sight::Sights<NshView>> = RefCell::default();
        }
        SIGHTS.with(|sights| match sights.try_borrow_mut() {
            Ok(mut sights) => {
                sights.clear();
                let shown = sights.shows(&Views, self);
                sights.clear();
                shown
            }
            Err(_) => crate::sight::Sights::default().shows(&Views, self),
        })
    }

    /// Its frame, transform or shift changed: places it again.
    pub(crate) fn moved(&self) {
        // Where it was shows anew to a backdrop over it.
        crate::shader::ui_changing(self);
        self.place();
        crate::decor::apply(self);
        self.scale_content();
        crate::shader::ui_changed(self);
    }

    /// Shows its children scaled while a shared element's move scales
    /// them ([`ViewState::content_scale`]), by the sublayer transform of
    /// their container ([`crate::decor`] gives it one meanwhile), which
    /// leaves its own decoration as it is; puts it back once the move
    /// settles. Core Animation applies a sublayer transform about the
    /// layer's anchor point.
    fn scale_content(&self) {
        let (scale, scroll) = {
            let s = self.state();
            (s.content_scale(), s.scroll.is_some())
        };
        // A scroll view's container shows its offset with it.
        if scroll {
            return;
        }
        let Some(layer) = self.container_view().and_then(|c| c.layer()) else {
            return;
        };
        let t = match scale {
            Some((k, at)) => {
                let k = CGFloat::from(k);
                let (anchor, bounds) = (layer.anchorPoint(), layer.bounds());
                let ax = bounds.origin.x + anchor.x * bounds.size.width;
                let ay = bounds.origin.y + anchor.y * bounds.size.height;
                // `p ↦ k·p + at` about the top left is `a + k·(p - a) + e`
                // about the anchor `a`.
                let mut t = IDENTITY;
                (t.m11, t.m22) = (k, k);
                t.m41 = CGFloat::from(at.x.0) - (1.0 - k) * ax;
                t.m42 = CGFloat::from(at.y.0) - (1.0 - k) * ay;
                t
            }
            None => IDENTITY,
        };
        if layer.sublayerTransform() != t {
            layer.setSublayerTransform(t);
        }
    }

    /// Where its frame puts it, with its parent's mirroring and its shift.
    fn placed_rect(&self) -> NSRect {
        let mirror = self.parent_view().and_then(|p| {
            let s = p.state();
            s.scroll
                .as_ref()
                .is_some_and(|sc| sc.mirrored)
                .then_some(s.frame.size.width.0)
        });
        let s = self.state();
        let f = s.frame;
        let mut x = f.origin.x.0 + s.shift.0;
        if let Some(w) = mirror {
            x = w - x - f.size.width.0;
        }
        let y = f.origin.y.0 + s.shift.1;
        ns_rect(x, y, f.size.width.0, f.size.height.0)
    }

    /// Places the view at its frame (with its parent's mirroring and its
    /// shift) and sets its layer's transform, opacity and visibility.
    pub(crate) fn place(&self) {
        let rect = self.placed_rect();
        self.ivars().layer_shifted.set(false);
        let root = {
            let s = self.state();
            s.id == ROOT_ID && self.ivars().has_surface()
        };
        let window_root = self.ivars().has_window();
        let current = if root || window_root {
            self.ns().frame()
        } else {
            self.ivars().ns_frame.get()
        };
        let old_size = current.size;
        if !root && current != rect {
            self.ns().setFrame(rect);
            self.ivars().ns_frame.set(rect);
            crate::sight::moved();
            self.size_container();
            crate::native::resized(self);
            self.place_natives();
            if self.kind() == ViewKind::Input {
                crate::text_input::resized(self);
            }
            if old_size != rect.size {
                self.resize_content_layers();
                // A scroll view's indicator is sized and placed from its
                // frame: follow every frame a layout animation writes,
                // not only scroll ticks and content changes (#3188).
                if self.state().scroll.is_some() {
                    crate::scroll::update_overlays(self);
                }
                // Nested bars sit on the visible part of a taller view: a
                // clipping ancestor that changed size moves that part.
                if self.state().clips() {
                    crate::scroll::update_nested_bars(self);
                }
            }
        }
        self.set_layer_geometry();
    }

    /// Shows its shift (a sticky cell's) by its layer's position alone,
    /// leaving its `NSView` frame as it was: [`NshView::place`] writes that
    /// later, when its scroll view commits its offset to its bounds
    /// ([`crate::scroll::place_shifted`]). A frame change makes AppKit walk
    /// the window's views at the next commit; a layer's position does not.
    pub(crate) fn shift_layer(&self) {
        self.ivars().layer_shifted.set(true);
        crate::sight::moved();
        let Some(layer) = self.made_layer() else {
            return;
        };
        let origin = self.placed_rect().origin;
        if layer.position() != origin {
            layer.setPosition(origin);
        }
    }

    /// Where its layer is: its frame's origin, or with
    /// [`NshView::shift_layer`] the origin its shift puts it at.
    pub(crate) fn layer_origin(&self) -> NSPoint {
        if self.ivars().layer_shifted.get() {
            self.placed_rect().origin
        } else {
            self.ns().frame().origin
        }
    }

    /// Updates its content layers when the view's box changed size.
    fn resize_content_layers(&self) {
        let Some(bounds) = self.desired_content_bounds() else {
            self.clear_content_layers();
            return;
        };
        let content = self
            .ivars()
            .content
            .borrow()
            .as_deref()
            .map(|(l, _)| l.clone());
        // A view asked to draw while its box was empty made no content layer
        // and drew nothing.
        // A leaf's is kept with no size while it holds no picture.
        let had_layer = content
            .as_ref()
            .is_some_and(|l| l.bounds().size.width > 0.0 && l.bounds().size.height > 0.0);
        let resized = match content {
            Some(layer) => {
                let changed = self.content_frame(&layer) != bounds;
                if changed {
                    self.set_content_frame(&layer, bounds);
                }
                self.clip_content(&layer);
                changed
            }
            // A canvas whose drawing was omitted while the view had zero size
            // needs to draw once it gets a non-zero box.
            None => true,
        };
        if !resized {
            return;
        }
        // A text's box changes with its own `MountItem::Text`, which says
        // whether it draws again, unless its picture was cut, or it has no
        // picture at all: a text that got its content while its box was still
        // empty (a new view whose frame a live resize holds back, `unplaced`)
        // drew nothing then, and its `MountItem::Text` will not come again.
        let keeps = had_layer && self.state().text.as_ref().is_some_and(|t| !t.cut.get());
        if !keeps {
            self.content_resized();
        }
        if self
            .try_state()
            .is_some_and(|s| s.text.as_ref().is_some_and(|t| t.shows_selection()))
        {
            crate::surface::quiet(|| crate::text::sync_selection(self));
        }
        // The 4096 pixel bound is per side: a layer that grew may need a lower
        // density (and one that shrank, a higher).
        self.rescale();
    }

    /// Sets the layer's anchor, position, transform, opacity and
    /// visibility from the view's frame and state. AppKit sets a
    /// layer-backed view's anchor, position and transform when it moves the
    /// view or attaches it: this runs again after each.
    fn set_layer_geometry(&self) {
        if let Some(b) = &*self.ivars().cell_box.borrow() {
            let size = self.ns().frame().size;
            if b.bounds().size != size {
                b.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), size));
            }
            if let Ok(s) = self.0.ivars().state.try_borrow() {
                let clips = s.clips();
                if b.masksToBounds() != clips {
                    b.setMasksToBounds(clips);
                }
                // A leaf's box stands for its view's layer: it draws the
                // background and corners itself ([`crate::decor::boxable`]).
                let paint = if self.is_leaf_layer() {
                    crate::decor::box_paint(&s, size.width as f32, size.height as f32)
                } else {
                    Default::default()
                };
                let old = self.ivars().box_paint.replace(paint);
                if paint != old {
                    paint.write(old, b);
                }
                let border = self
                    .is_leaf_layer()
                    .then(|| crate::decor::box_border(&s))
                    .flatten();
                let mut sides = self.ivars().box_sides.borrow_mut();
                if border.is_some() || sides.is_some() {
                    sides.get_or_insert_with(Box::default).show(
                        border,
                        b,
                        size.width as f32,
                        size.height as f32,
                    );
                }
            }
        }
        let Some(layer) = self.made_layer() else {
            // A bare leaf has no layer to tell a new transform by, and an
            // animated one may bring it into sight with no other sign.
            if self.ivars().waiting.get() != 0 {
                crate::sight::moved();
            }
            return;
        };
        let (transform, opacity, hidden) = {
            // AppKit may attach the view while its state is being changed
            // (mounting): that change places it again.
            let Ok(s) = self.0.ivars().state.try_borrow() else {
                return;
            };
            (
                s.transform(),
                s.opacity(),
                // A hidden NSView (a screen under the top one) keeps its
                // layer hidden too.
                s.style().hidden || crate::decor::backface_away(&s) || self.ns().isHidden(),
            )
        };
        // Each place writes them again, mostly to the same values: only
        // changes are written, as each write is a property Core Animation
        // records and commits.
        let anchor = CGPoint::new(0.0, 0.0);
        if layer.anchorPoint() != anchor {
            layer.setAnchorPoint(anchor);
        }
        let origin = self.layer_origin();
        if layer.position() != origin {
            layer.setPosition(origin);
        }
        let before = layer.transform();
        let t = transform.as_ref().map_or(IDENTITY, ca_transform);
        // Unrelated spinners must not rescan a long list's deferred rows.
        if self.ivars().waiting.get() != 0 && before != t {
            crate::sight::moved();
        }
        let rescaled = scale_changed(&before, &t);
        if before != t {
            layer.setTransform(t);
        }
        let opacity = opacity.clamp(0.0, 1.0);
        if layer.opacity() != opacity {
            layer.setOpacity(opacity);
        }
        if layer.isHidden() != hidden {
            layer.setHidden(hidden);
        }
        if self.is_leaf_layer()
            && self
                .try_state()
                .is_some_and(|s| s.text.as_ref().is_some_and(|t| t.has_selection_layer()))
        {
            crate::surface::quiet(|| crate::text::sync_selection_geometry(self));
        }
        if rescaled {
            self.sharpen();
        }
    }

    /// Hosted native views at their rectangles.
    fn place_natives(&self) {
        let natives = self.state().natives().to_vec();
        for n in natives {
            let frame = match n.above {
                // A pad raised into the container is laid out in its space,
                // which the node's scroll offset and zoom scale.
                Some(_) => container_frame(self, n.rect),
                None => ns_rect(
                    n.rect.origin.x.0,
                    n.rect.origin.y.0,
                    n.rect.size.width.0,
                    n.rect.size.height.0,
                ),
            };
            n.view.setFrame(frame);
        }
    }

    /// The view's parent view, if it is attached to one.
    pub(crate) fn parent_view(&self) -> Option<NshView> {
        self.ivars()
            .parent
            .borrow()
            .as_ref()
            .and_then(|p| p.load())
            .map(NshView)
    }

    /// The part of this view (its coordinates, an axis-aligned box) that
    /// the views clipping around it leave in sight: where a scroll view
    /// taller or wider than the scroll view it is in draws its indicator,
    /// so its bar stays in view. Its own bounds when nothing clips it.
    pub(crate) fn visible_bounds(&self) -> Bounds<Points> {
        let frame_size = self.state().frame.size;
        let full = Bounds::new(Point::default(), frame_size);
        let (mut left, mut top) = (0.0f32, 0.0f32);
        let (mut right, mut bottom) = (frame_size.width.0, frame_size.height.0);
        // Maps `self`'s coordinates to `view`'s.
        let mut m = Matrix::IDENTITY;
        let mut view = self.clone();
        while let Some(parent) = view.parent_view() {
            m = m.mul(&child_to_parent(&parent, &view));
            let clip = {
                let p = parent.state();
                p.clips().then_some(p.frame.size)
            };
            if let Some(clip) = clip {
                let mut min = (f32::MAX, f32::MAX);
                let mut max = (f32::MIN, f32::MIN);
                for (cx, cy) in [
                    (0.0, 0.0),
                    (clip.width.0, 0.0),
                    (0.0, clip.height.0),
                    (clip.width.0, clip.height.0),
                ] {
                    let Some((x, y)) = crate::input::unproject(&m, (cx, cy)) else {
                        return full;
                    };
                    min = (min.0.min(x), min.1.min(y));
                    max = (max.0.max(x), max.1.max(y));
                }
                left = left.max(min.0);
                top = top.max(min.1);
                right = right.min(max.0);
                bottom = bottom.min(max.1);
            }
            view = parent;
        }
        Bounds::new(
            point(Points(left), Points(top)),
            nsh_core::geometry::size(
                Points((right - left).max(0.0)),
                Points((bottom - top).max(0.0)),
            ),
        )
    }

    /// The view's parent [`NodeId`], if it is attached to one.
    pub(crate) fn parent_id(&self) -> Option<NodeId> {
        self.ivars().parent_id.get()
    }

    /// Whether it is in a parent view.
    pub(crate) fn has_parent(&self) -> bool {
        self.ivars().parent_id.get().is_some() || superview(self.ns()).is_some()
    }

    /// Its child views, bottom to top: its leaves, when it has them.
    pub(crate) fn child_views(&self) -> Vec<NshView> {
        if let Some(all) = self.mixed_children() {
            return all;
        }
        let leaves = self.leaf_children();
        if !leaves.is_empty() {
            return leaves;
        }
        self.container()
            .subviews()
            .iter()
            .filter_map(|v| NshView::from_ns(&v))
            .collect()
    }

    /// Its children that are leaves ([`NshView::leaf_eligible`]), bottom
    /// to top.
    pub(crate) fn leaf_children(&self) -> Vec<NshView> {
        self.compact_leaves();
        self.order_leaves();
        self.ivars()
            .leaf_kids
            .borrow()
            .as_deref()
            .map_or_else(Vec::new, |lc| {
                lc.leaves.iter().cloned().map(NshView).collect()
            })
    }

    /// Inserts it into `parent` below `before` (on top of the other
    /// children without one; hosted native views stay above:
    /// [`first_foreign`]).
    pub(crate) fn insert_before(&self, parent: &NshView, before: Option<&NshView>) {
        crate::access::table::invalidate();
        self.box_child_views(parent);
        if parent.kind() == ViewKind::View {
            self.note_order(parent, before);
        }
        // A view in a cell leaf goes in its box as a leaf too: its text, or
        // a plain view holding what the app draws in it. Anything else
        // makes that cell a view, and only it (#2066).
        let in_cell = parent.is_cell_leaf();
        if in_cell
            && match self.kind() {
                ViewKind::Text => self.leaf_eligible(),
                ViewKind::View => self.box_ok(false),
                _ => false,
            }
        {
            return self.insert_leaf(parent, before);
        }
        if in_cell {
            parent.materialize_cell();
        } else if parent.is_leaf_layer()
            && let Some(grand) = parent.parent_view()
        {
            // An inline attachment needs the text and its enclosing box in
            // the view hierarchy, not a child view of a layer-only box.
            if grand.is_cell_leaf() {
                grand.materialize_cell();
            }
            grand.materialize_leaves();
        }
        let is_view = self.kind() == ViewKind::View;
        if (parent.takes_leaves()
            && match self.kind() {
                ViewKind::Text => self.leaf_eligible(),
                ViewKind::View => self.box_ok(false),
                _ => false,
            })
            || (is_view && self.cell_leaf_eligible() && parent.takes_cell_leaves())
        {
            return self.insert_leaf(parent, before);
        }
        // Children are all leaves or all views: the others become views.
        // Cell leaves stay among views, which they do not overlap.
        if !parent.only_cell_leaves() {
            parent.materialize_leaves();
        }
        self.insert_view(parent, before);
    }

    /// The view a child inserted into `parent` below `before` goes below
    /// (none: on top).
    fn stacked_under(
        parent: &NshView,
        container: &NSView,
        before: Option<&NshView>,
    ) -> Option<Retained<NSView>> {
        // A built-in bar lifted out of a scroll view's container, above it
        // (its fading edges, `crate::scroll::update_fade`), is above every
        // child: what goes below it goes on top of them.
        let lifted = |b: &NshView| {
            parent.with_body(|body| {
                !std::ptr::eq(body, container)
                    && superview(b.ns()).is_some_and(|p| std::ptr::eq(&*p, body))
            })
        };
        match before {
            Some(b) if !lifted(b) => Some(Retained::from(b.ns())),
            // A lifted input's pad is not what children stack under: it
            // rides directly above its own anchor, out of their way.
            _ => first_foreign(container).filter(|v| !parent.is_raised(v)),
        }
    }

    /// Moves it, already a view in `parent`, below `before` without taking
    /// it out of `parent` when it holds the keyboard focus: AppKit drops
    /// the focus of a view removed from its superview, so a press that
    /// raises (zIndex) the panel it focused would lose it (#3244). Whether
    /// it did: otherwise the caller takes it out and inserts it again.
    pub(crate) fn restack_focused(&self, parent: &NshView, before: Option<&NshView>) -> bool {
        if self.is_leaf_layer() || parent.is_leaf_layer() {
            return false;
        }
        let container = parent.container();
        if !holds_focus(&container, self.ns()) {
            return false;
        }
        let above = Self::stacked_under(parent, &container, before);
        restack_around(&container, self.ns(), above.as_deref());
        parent.raise_natives();
        self.place();
        true
    }

    fn insert_view(&self, parent: &NshView, before: Option<&NshView>) {
        self.ensure_backed();
        // Native components can size their subviews by autoresizing masks.
        // Once a window uses Auto Layout (e.g. for glass), AppKit needs the
        // holder's frame as constraints or it can resolve those sizes to zero.
        // Ordinary views need no constraints. Set this only on insertion so
        // layer-only leaves still avoid allocating `_NSViewLayoutAux`.
        self.ns()
            .setTranslatesAutoresizingMaskIntoConstraints(matches!(
                self.kind(),
                ViewKind::Native | ViewKind::WebView | ViewKind::Video
            ));
        *self.ivars().parent.borrow_mut() = Some(objc2::rc::Weak::from_retained(&parent.0));
        self.ivars().parent_id.set(Some(parent.id()));
        let container = parent.container();
        match Self::stacked_under(parent, &container, before) {
            Some(above) => container.addSubview_positioned_relativeTo(
                self.ns(),
                NSWindowOrderingMode::Below,
                Some(&above),
            ),
            None => container.addSubview(self.ns()),
        }
        parent.raise_natives();
        let inputs = self.state().input_count;
        parent.track_inputs(inputs, true);
        parent.track_scrolls(self.ivars().scrolls.get(), true);
        parent.adjust_waiting(self.ivars().waiting.get(), true);
        self.place();
        if inputs != 0 {
            crate::scroll::commit_ancestors(self);
        }
        crate::scroll::inserted(parent, self);
    }

    /// Puts its `layer` in its parent's, below the one of `before`.
    fn put_leaf_layer(
        &self,
        layer: &CALayer,
        parent: &NshView,
        parent_layer: &CALayer,
        before: Option<&NshView>,
    ) {
        // Among its siblings' views and layers, not behind the parent's
        // decoration as in its own view's layer.
        layer.setZPosition(0.0);
        // The layer order is the child order: the list is put in it when
        // read ([`NshView::order_leaves`]), not searched for `before` here,
        // which made reordering n leaves O(n²).
        let below = before
            .and_then(|b| b.shown_layer())
            .filter(|b| b.superlayer().as_deref() == Some(parent_layer));
        match &below {
            Some(b) => {
                parent_layer.insertSublayer_below(layer, Some(b));
                parent
                    .ivars()
                    .leaf_kids
                    .borrow_mut()
                    .get_or_insert_with(Box::default)
                    .unordered = true;
            }
            None => parent_layer.addSublayer(layer),
        }
    }

    /// Puts its content layer in `parent`'s container layer, below
    /// `before`'s, with no view in the hierarchy (#2066): AppKit's
    /// per-subview cost (geometry, display and accessibility bookkeeping)
    /// is skipped, and the text is one layer, not its view's layer, its
    /// content layer and a host layer for the parent's leaves. AppKit takes
    /// a view's layer out of a view-backed layer that has no such subview,
    /// but leaves a layer of no view alone.
    fn insert_leaf(&self, parent: &NshView, before: Option<&NshView>) {
        let Some(parent_layer) = parent.leaf_host_layer() else {
            return self.insert_view(parent, before);
        };
        // A new text goes in with no layer while the batch is applied, and
        // gets one when it is drawn: most rows of a long page are out of
        // sight, and an empty layer costs Core Animation's commit nearly
        // what one with a picture does. One batch's rows go in whole, so the
        // leaves of a parent are bare together, and their list is their
        // order.
        let this = Retained::as_ptr(&parent.0) as usize;
        let bare = before.is_none()
            && self.kind() == ViewKind::Text
            && self.ivars().content.borrow().is_none()
            && self.ivars().listed_in.get() != this
            && (parent.has_bare_leaves() || !parent.has_leaves())
            && BARE_LEAVES.with_borrow_mut(|bare| match bare {
                Some(bare) => {
                    bare.push(self.clone());
                    true
                }
                None => false,
            });
        if !bare {
            if parent.has_bare_leaves() {
                crate::surface::quiet(|| parent.dress_leaves());
            }
            let layer = self.leaf_content_layer();
            self.put_leaf_layer(&layer, parent, &parent_layer, before);
        }
        let listed = self.ivars().listed_in.get();
        if listed == this {
            // Back in the list it left and still is in: no second entry,
            // and its entry is where it was.
            let mut kids = parent.ivars().leaf_kids.borrow_mut();
            let lc = kids.get_or_insert_with(Box::default);
            lc.unordered = true;
            lc.gone = lc.gone.saturating_sub(1);
        } else {
            if listed != 0 {
                // Still listed by the parent it left: taken out of that
                // list first, or coming back to it would list it twice.
                // The borrow ends with this statement: `compact_leaves`
                // takes the `listed_by` of each leaf it drops, this one's
                // too, so it must not be held across the call.
                let old = self
                    .ivars()
                    .listed_by
                    .borrow()
                    .as_ref()
                    .and_then(|p| p.load());
                if let Some(old) = old {
                    NshView(old).compact_leaves();
                }
            }
            parent
                .ivars()
                .leaf_kids
                .borrow_mut()
                .get_or_insert_with(Box::default)
                .leaves
                .push(self.0.clone());
            self.ivars().listed_in.set(this);
            *self.ivars().listed_by.borrow_mut() = Some(objc2::rc::Weak::from_retained(&parent.0));
        }
        *self.ivars().parent.borrow_mut() = Some(objc2::rc::Weak::from_retained(&parent.0));
        self.ivars().parent_id.set(Some(parent.id()));
        self.ivars()
            .leaf_of
            .set(Retained::as_ptr(&parent.0) as usize);
        parent.adjust_waiting(self.ivars().waiting.get(), true);
        // What AppKit's `viewDidMoveToSuperview` / `viewDidMoveToWindow`
        // do for a view.
        crate::sight::moved();
        self.place();
        if self
            .try_state()
            .is_some_and(|s| s.text.as_ref().is_some_and(|t| t.shows_selection()))
        {
            crate::surface::quiet(|| crate::text::sync_selection(self));
        }
        self.sharpen();
        if parent.in_window() {
            self.rescale_leaves();
        }
    }

    /// Makes this box leaf a child view of its parent, in its place among its
    /// siblings (#2066); for a view nested inside a box leaf, materializes the
    /// enclosing box first. When the parent holds non-Cell box leaves, all of
    /// its leaves materialize together so z-order with the new view stays exact.
    pub(crate) fn materialize_cell(&self) {
        // The box itself, when this is a view in one: a view in its box
        // cannot be a child view of a view in no hierarchy.
        if let Some(p) = self
            .parent_view()
            .filter(|p| self.is_leaf_layer() && p.is_leaf_layer())
        {
            p.materialize_cell();
            p.materialize_leaves();
            return;
        }
        let Some(parent) = self.parent_view() else {
            return;
        };
        if !parent.only_cell_leaves() {
            parent.materialize_leaves();
            return;
        }
        let at = parent.ivars().leaf_kids.borrow().as_deref().and_then(|lc| {
            lc.kids_order
                .iter()
                .position(|k| std::ptr::eq::<ViewObj>(&**k, &*self.0))
        });
        self.unparent();
        self.insert_view(&parent, None);
        if let Some(at) = at {
            let mut kids = parent.ivars().leaf_kids.borrow_mut();
            let order = &mut kids.get_or_insert_with(Box::default).kids_order;
            let at = at.min(order.len());
            order.insert(at, self.0.clone());
        }
    }

    /// Whether a cell leaf can go in it among child views (a row, #2066):
    /// a plain view with no hosted native views, whose leaves are cells.
    fn takes_cell_leaves(&self) -> bool {
        !self.is_leaf_layer()
            && self.kind() == ViewKind::View
            && self.state().natives().is_empty()
            && self.only_cell_leaves()
    }

    /// Whether its leaves (if any) are all `Cell`-role boxes (#2066), which
    /// do not overlap sibling views in a table row.
    fn only_cell_leaves(&self) -> bool {
        self.ivars().leaf_kids.borrow().as_deref().is_none_or(|lc| {
            lc.leaves.iter().all(|l| {
                l.ivars().leaf_of.get() == 0
                    || (l.ivars().cell_box.borrow().is_some() && NshView(l.clone()).is_table_cell())
            })
        })
    }

    /// Whether this view has the `Cell` accessibility role (now or pending in
    /// the current batch via [`CELL_IDS`]).
    fn is_table_cell(&self) -> bool {
        let role = self.state().props().accessibility.role;
        role == nsh_core::AccessibilityRole::Cell
            || (role == nsh_core::AccessibilityRole::default()
                && CELL_IDS.with_borrow(|ids| ids.contains(&self.id())))
    }

    /// Whether this view (or its nearest non-leaf ancestor) is attached to a
    /// window.
    pub(crate) fn in_window(&self) -> bool {
        let mut at = self.clone();
        while at.is_leaf_layer() {
            let Some(parent) = at.parent_view() else {
                return false;
            };
            at = parent;
        }
        at.ns().window().is_some()
    }

    /// Whether it is a leaf with a box ([`Ivars::cell_box`]).
    fn is_cell_leaf(&self) -> bool {
        self.is_leaf_layer() && self.ivars().cell_box.borrow().is_some()
    }

    /// Keeps its place in `parent`'s [`LeafChildren::kids_order`] (inserted below
    /// `before`): from the first cell leaf that goes into `parent`, with
    /// the children it had then in their order (all views, or all leaves).
    fn note_order(&self, parent: &NshView, before: Option<&NshView>) {
        let empty = parent
            .ivars()
            .leaf_kids
            .borrow()
            .as_deref()
            .is_none_or(|lc| lc.kids_order.is_empty());
        if empty {
            if !(self.kind() == ViewKind::View && self.leaf_eligible()) {
                return;
            }
            let kids: Vec<Retained<ViewObj>> =
                parent.child_views().into_iter().map(|k| k.0).collect();
            parent
                .ivars()
                .leaf_kids
                .borrow_mut()
                .get_or_insert_with(Box::default)
                .kids_order = kids;
        }
        let mut kids = parent.ivars().leaf_kids.borrow_mut();
        let order = &mut kids.get_or_insert_with(Box::default).kids_order;
        order.retain(|k| !std::ptr::eq::<ViewObj>(&**k, &*self.0));
        let at = before
            .and_then(|b| {
                order
                    .iter()
                    .position(|k| std::ptr::eq::<ViewObj>(&**k, &*b.0))
            })
            .unwrap_or(order.len());
        order.insert(at, self.0.clone());
    }

    /// Takes `child` out of its [`LeafChildren::kids_order`].
    fn forget_order(&self, child: &NshView) {
        let mut kids = self.ivars().leaf_kids.borrow_mut();
        if let Some(lc) = kids.as_deref_mut()
            && !lc.kids_order.is_empty()
        {
            lc.kids_order
                .retain(|k| !std::ptr::eq::<ViewObj>(&**k, &*child.0));
        }
    }

    /// Its children in their order ([`LeafChildren::kids_order`]), when it has
    /// both leaves and child views (cell leaves in a row, #2066).
    pub(crate) fn mixed_children(&self) -> Option<Vec<NshView>> {
        let has_mixed = self
            .ivars()
            .leaf_kids
            .borrow()
            .as_deref()
            .is_some_and(|lc| !lc.kids_order.is_empty() && lc.leaves.len() > lc.gone);
        if !has_mixed || self.container().subviews().count() == 0 {
            return None;
        }
        let this = Retained::as_ptr(&self.0);
        let kids = self.ivars().leaf_kids.borrow();
        let out: Vec<NshView> = kids
            .as_deref()?
            .kids_order
            .iter()
            .map(|k| NshView(k.clone()))
            .filter(|k| {
                k.ivars()
                    .parent
                    .borrow()
                    .as_ref()
                    .and_then(|p| p.load())
                    .is_some_and(|p| std::ptr::eq(Retained::as_ptr(&p), this))
            })
            .collect();
        Some(out)
    }

    /// Whether its children can be leaves: a plain view with no child views,
    /// no hosted native views (which stack above children) and no backdrop
    /// (glass, a material or a blur).
    fn takes_leaves(&self) -> bool {
        // Plain views only: scroll views, stacks and the like order or
        // measure their children's views (sticky cells, screens).
        let leaves_only = self
            .ivars()
            .leaf_kids
            .borrow()
            .as_deref()
            .is_some_and(|lc| lc.leaves.len() > lc.gone && lc.kids_order.is_empty());
        (!self.is_leaf_layer() || self.ivars().cell_box.borrow().is_some())
            && self.kind() == ViewKind::View
            && self.state().natives().is_empty()
            // A backdrop is a subview: AppKit draws a view's subviews over
            // its own layer's sublayers in process (the scripts'
            // screenshots), where glass hid a lone text leaf and a blur
            // veiled it; a text view stacks above the backdrop.
            && !self.has_backdrop()
            // Cell leaves may be among child views ([`LeafChildren::kids_order`]).
            && (leaves_only
                || !self
                    .container()
                    .subviews()
                    .iter()
                    .any(|v| NshView::from_ns(&v).is_some()))
    }

    /// Whether a backdrop view (glass, a material or a blur) is among its
    /// subviews.
    pub(crate) fn has_backdrop(&self) -> bool {
        self.ns()
            .subviews()
            .iter()
            .any(|v| crate::visual::is_backdrop(&v))
    }

    /// Its box ([`Ivars::cell_box`]), made at its size if it has none,
    /// with the leaves it holds moved into it from its view's layer.
    fn cell_box_layer(&self) -> Retained<CALayer> {
        if let Some(b) = &*self.ivars().cell_box.borrow() {
            return b.clone();
        }
        let b = CALayer::new();
        b.setAnchorPoint(CGPoint::new(0.0, 0.0));
        b.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), self.ns().frame().size));
        b.setMasksToBounds(self.state().clips());
        self.ivars().box_paint.set(Default::default());
        self.clear_box_sides();
        for leaf in self.leaf_children() {
            if let Some(l) = leaf.made_layer() {
                b.addSublayer(&l);
            }
            if leaf
                .try_state()
                .is_some_and(|s| s.text.as_ref().is_some_and(|t| t.shows_selection()))
            {
                crate::surface::quiet(|| crate::text::sync_selection(&leaf));
            }
        }
        *self.ivars().cell_box.borrow_mut() = Some(b.clone());
        b
    }

    /// Takes the border its box draws out of it.
    fn clear_box_sides(&self) {
        if let Some(mut sides) = self.ivars().box_sides.borrow_mut().take() {
            crate::surface::quiet(|| sides.clear());
        }
    }

    /// The layer its leaves' layers are in: its cell box, or its
    /// container's layer.
    fn leaf_host_layer(&self) -> Option<Retained<CALayer>> {
        if let Some(b) = &*self.ivars().cell_box.borrow() {
            return Some(b.clone());
        }
        // One with no layer yet holds them in its box, which goes in its
        // layer once it has one ([`NshView::ensure_backed`]).
        if !self.ivars().backed.get() {
            return Some(self.cell_box_layer());
        }
        self.container().layer()
    }

    /// A table cell (`role(Cell)`, also when the batch gives it the role
    /// later) whose only decoration is what its box draws (a clip, a
    /// solid background, one corner radius: [`crate::decor::boxable`]),
    /// with no listener, props but accessibility and `testID`, or hosted views
    /// (#2066): nothing needs its `NSView` in the hierarchy. Its own view
    /// still answers accessibility for it; its leaves are in its box. A
    /// plain view in a cell leaf (what the app's render puts in it) is one
    /// the same way.
    fn cell_leaf_eligible(&self) -> bool {
        let in_box = self.parent_view().is_some_and(|p| p.is_cell_leaf());
        self.box_ok(!(in_box && self.is_leaf_layer()))
    }

    /// Makes its child views boxes in its own box when each can be one (no
    /// child views of its own, nothing but what a box draws: [`Self::box_ok`])
    /// and it could be one but for them, before it goes into `parent` (#2066).
    /// A batch inserts children before their parents: what the app renders
    /// in a cell (a pill in the table's cell wrapper) went into its parent
    /// as a view before that parent went into the cell's box.
    fn box_child_views(&self, parent: &NshView) {
        if self.kind() != ViewKind::View
            || self.ivars().backed.get()
            || self.is_leaf_layer()
            || self.has_leaves()
        {
            return;
        }
        let in_cell = parent.is_cell_leaf();
        let plain_parent = in_cell || parent.takes_leaves();
        if !plain_parent && !parent.takes_cell_leaves() {
            return;
        }
        if !self.box_style_ok(!plain_parent) {
            return;
        }
        let subviews = self.container().subviews();
        let kids: Vec<NshView> = subviews
            .iter()
            .filter_map(|v| NshView::from_ns(&v))
            .collect();
        if kids.is_empty()
            || kids.len() != subviews.count()
            || !kids.iter().all(|k| k.box_ok(false))
        {
            return;
        }
        // Bottom to top, each on top of the ones before.
        for kid in kids {
            kid.unparent();
            kid.insert_leaf(self, None);
        }
    }

    /// [`Self::cell_leaf_eligible`], with or without the `Cell` role.
    fn box_ok(&self, need_cell: bool) -> bool {
        self.container().subviews().count() == 0 && self.box_style_ok(need_cell)
    }

    /// [`Self::box_ok`] but for its child views.
    fn box_style_ok(&self, need_cell: bool) -> bool {
        if self.kind() != ViewKind::View || VIEW_IDS.with_borrow(|ids| ids.contains(&self.id())) {
            return false;
        }
        let s = self.state();
        if need_cell && !self.is_table_cell() {
            return false;
        }
        // Table cells (`role(Cell)`) only carry accessibility and `testID`;
        // non-Cell plain decorative/layout views require default props so
        // semantic roles, `accessibilityControls`, and `testID` targets stay
        // in the `NSView` hierarchy.
        let props_ok = if self.is_table_cell() {
            s.props.is_none() || *s.props() == *ViewState::default_props() || {
                let mut props = s.props().clone();
                props.accessibility = Default::default();
                props.test_id = None;
                props == *ViewState::default_props()
            }
        } else {
            s.props.is_none() || *s.props() == *ViewState::default_props()
        };
        props_ok
            && crate::decor::boxable(&s)
            && s.events == Default::default()
            && s.tracked == 0
            && s.natives().is_empty()
            && s.input_count == 0
            && s.scroll.is_none()
            && s.opacity() >= 1.0
    }

    /// A text with no listener (but [`leaf_events`]), props, tracked states,
    /// hosted views or children: nothing needs it to be an `NSView` in the
    /// hierarchy, so only its layer is (#2066). Its own view still answers
    /// for it: picking, accessibility and selection reach it through its
    /// parent's leaves.
    fn leaf_eligible(&self) -> bool {
        if self.kind() == ViewKind::View {
            return self.cell_leaf_eligible();
        }
        if self.kind() != ViewKind::Text
            || VIEW_IDS.with_borrow(|ids| ids.contains(&self.id()))
            || self.has_leaves()
            || self.container().subviews().count() != 0
        {
            return false;
        }
        let s = self.state();
        let props_ok = s.props.is_none() || *s.props() == *ViewState::default_props() || {
            let mut props = s.props().clone();
            props.selection_margins = Default::default();
            props == *ViewState::default_props()
        };
        // Shown by its content layer alone, it has no layer to decorate.
        crate::decor::bare(&s)
            && leaf_events(s.events)
            && props_ok
            && s.tracked == 0
            && s.natives().is_empty()
            && s.input_count == 0
    }

    /// The window whose first responder it is when it has the keyboard
    /// focus: its own, or for a view of an overlay shown in a panel of its
    /// own ([`crate::popup`]) the window the panel belongs to, which keeps
    /// the keyboard.
    pub(crate) fn key_window(&self) -> Option<Retained<objc2_app_kit::NSWindow>> {
        let mut at = self.clone();
        while at.is_leaf_layer() {
            at = at.parent_view()?;
        }
        at.ns().window().map(crate::popup::key_window)
    }

    /// Whether it is `ancestor` or in its subtree: `isDescendantOf:`, which
    /// for a leaf (in no view hierarchy) asks of its parent.
    pub(crate) fn is_within(&self, ancestor: &NSView) -> bool {
        match self.parent_view().filter(|_| self.is_leaf_layer()) {
            Some(parent) => {
                std::ptr::eq::<NSView>(self.ns(), ancestor) || parent.is_within(ancestor)
            }
            None => {
                self.ns().isDescendantOf(ancestor)
                    || (crate::popup::any_open() && self.logically_within(ancestor))
            }
        }
    }

    /// Whether `ancestor` is it or one of its logical parents: a view of an
    /// overlay shown in a panel of its own ([`crate::popup`]) is not in its
    /// root view's AppKit hierarchy.
    fn logically_within(&self, ancestor: &NSView) -> bool {
        let mut at = Some(self.clone());
        while let Some(view) = at {
            if std::ptr::eq::<NSView>(view.ns(), ancestor) {
                return true;
            }
            at = view.parent_view();
        }
        false
    }

    /// Whether its layer is in its parent's with no view in the hierarchy.
    pub(crate) fn is_leaf_layer(&self) -> bool {
        self.ivars().leaf_of.get() != 0
    }

    /// Whether it has leaves: its list holds more than those that left it
    /// (a move within it makes one leave and come back).
    pub(crate) fn has_leaves(&self) -> bool {
        self.ivars()
            .leaf_kids
            .borrow()
            .as_deref()
            .is_some_and(|lc| lc.leaves.len() > lc.gone)
    }

    /// Takes the leaves that left it out of its list, in one pass.
    pub(crate) fn compact_leaves(&self) {
        let mut gone = Vec::new();
        {
            let mut kids = self.ivars().leaf_kids.borrow_mut();
            let Some(lc) = kids.as_deref_mut() else {
                return;
            };
            if std::mem::replace(&mut lc.gone, 0) == 0 {
                return;
            }
            let this = Retained::as_ptr(&self.0) as usize;
            lc.leaves.retain(|l| {
                let stays = l.ivars().leaf_of.get() == this;
                if !stays {
                    l.ivars().listed_in.set(0);
                    l.ivars().listed_by.borrow_mut().take();
                    gone.push(l.clone());
                }
                stays
            });
            if lc.leaves.is_empty() && lc.kids_order.is_empty() {
                *kids = None;
            }
        }
        // Freed (if this was their last owner) with the list not borrowed.
        drop(gone);
    }

    /// Puts [`LeafChildren::leaves`] in the order of their layers, bottom to top,
    /// once leaves went in below others or moved: one pass, not one
    /// search a move.
    fn order_leaves(&self) {
        {
            let mut kids = self.ivars().leaf_kids.borrow_mut();
            let Some(lc) = kids.as_deref_mut() else {
                return;
            };
            if !std::mem::replace(&mut lc.unordered, false) {
                return;
            }
        }
        let Some(host) = self.leaf_host_layer() else {
            return;
        };
        // SAFETY: a main-thread read of the host's sublayers.
        let Some(layers) = (unsafe { host.sublayers() }) else {
            return;
        };
        let mut kids = self.ivars().leaf_kids.borrow_mut();
        let Some(lc) = kids.as_deref_mut() else {
            return;
        };
        let leaves = &mut lc.leaves;
        let mut by_layer = std::collections::HashMap::with_capacity(leaves.len());
        // Bare leaves have no layers and are in order already: kept as they
        // are.
        let mut rest = Vec::new();
        for leaf in leaves.drain(..) {
            match NshView(leaf.clone()).made_layer() {
                Some(layer) => {
                    by_layer.insert(Retained::as_ptr(&layer) as usize, leaf);
                }
                None => rest.push(leaf),
            }
        }
        for layer in layers.iter() {
            if let Some(leaf) = by_layer.remove(&(Retained::as_ptr(&layer) as usize)) {
                leaves.push(leaf);
            }
        }
        leaves.extend(by_layer.into_values());
        leaves.extend(rest);
    }

    /// Makes its leaves child views again, in their order.
    pub(crate) fn materialize_leaves(&self) {
        self.compact_leaves();
        self.order_leaves();
        let leaves = {
            let mut kids = self.ivars().leaf_kids.borrow_mut();
            let Some(lc) = kids.as_deref_mut() else {
                return;
            };
            let leaves = std::mem::take(&mut lc.leaves);
            if lc.kids_order.is_empty() && lc.gone == 0 {
                *kids = None;
            }
            leaves
        };
        for leaf in leaves {
            let leaf = NshView(leaf);
            leaf.ivars().parent.borrow_mut().take();
            leaf.ivars().parent_id.set(None);
            leaf.ivars().leaf_of.set(0);
            leaf.ivars().listed_in.set(0);
            leaf.ivars().listed_by.borrow_mut().take();
            self.adjust_waiting(leaf.ivars().waiting.get(), false);
            leaf.ensure_backed();
            leaf.unleaf_content_layer();
            leaf.insert_view(self, None);
        }
    }

    /// Makes it (and its sibling leaves) views again once something needs
    /// it to be one: a listener, props or tracked states.
    pub(crate) fn settle_leaf(&self) {
        if !self.is_leaf_layer() {
            return;
        }
        let Some(parent) = self.parent_view() else {
            return;
        };
        let ok = match self.kind() {
            ViewKind::Text => self.leaf_eligible(),
            ViewKind::View => {
                let mixed = !parent.is_cell_leaf()
                    && parent
                        .container()
                        .subviews()
                        .iter()
                        .any(|v| NshView::from_ns(&v).is_some());
                self.box_ok(mixed)
            }
            _ => false,
        };
        if !ok {
            // A cell, or a view in one, becomes a view alone (or with sibling
            // non-Cell leaves when the parent is not cell-only, #2066).
            if self.kind() == ViewKind::View {
                return self.materialize_cell();
            }
            if parent.is_cell_leaf() {
                parent.materialize_cell();
            }
            parent.materialize_leaves();
        }
    }

    /// Detaches parent bookkeeping without calling `removeFromSuperview` or
    /// blurring when `self` holds inputs or the keyboard focus and moves to
    /// another parent in the same `NSWindow`. AppKit's `addSubview:` then
    /// transfers the view directly so first responder, field editors, and
    /// active IME compositions stay intact. Returns `true` when detached in
    /// place.
    pub(crate) fn detach_for_same_window_insert(&self, parent: &NshView) -> bool {
        if self.is_leaf_layer()
            || self.parent_view().as_ref() == Some(parent)
            || self.state().input_count == 0
                // One that could go in the new parent as a leaf leaves the
                // view hierarchy.
                && (!focus_within(self.ns()) || self.box_ok(false))
        {
            return false;
        }
        let Some(from_window) = self.ns().window() else {
            return false;
        };
        let Some(target) = std::iter::successors(Some(parent.clone()), NshView::parent_view)
            .find(|v| !v.is_leaf_layer())
        else {
            return false;
        };
        let target_container = target.container();
        let Some(to_window) = target_container.window() else {
            return false;
        };
        if !std::ptr::eq(&*from_window, &*to_window)
            || target_container.isHiddenOrHasHiddenAncestor()
            || parent.state().style().hidden
        {
            return false;
        }
        if let Some(old_parent) = self.parent_view() {
            old_parent.forget_order(self);
            old_parent.track_inputs(self.state().input_count, false);
            old_parent.track_scrolls(self.ivars().scrolls.get(), false);
            old_parent.adjust_waiting(self.ivars().waiting.get(), false);
        }
        self.ivars().parent.borrow_mut().take();
        self.ivars().parent_id.set(None);
        true
    }

    /// Takes it out of its parent.
    pub(crate) fn unparent(&self) {
        crate::access::table::invalidate();
        if let Some(p) = self.parent_view() {
            p.forget_order(self);
        }
        if self.ivars().leaf_of.replace(0) != 0 {
            crate::surface::quiet(|| crate::text::clear_selection_layer(self));
            let parent = self.ivars().parent.borrow_mut().take();
            self.ivars().parent_id.set(None);
            if let Some(parent) = parent.and_then(|p| p.load()).map(NshView) {
                // Left in its list until the list is next read or the
                // batch ends ([`NshView::compact_leaves`]).
                let gone = {
                    let mut kids = parent.ivars().leaf_kids.borrow_mut();
                    let lc = kids.get_or_insert_with(Box::default);
                    let gone = lc.gone;
                    lc.gone = gone + 1;
                    gone
                };
                if gone == 0 {
                    GONE_LEAVES.with_borrow_mut(|parents| parents.push(parent.clone()));
                }
                parent.adjust_waiting(self.ivars().waiting.get(), false);
            }
            self.unleaf_content_layer();
            crate::sight::moved();
            return;
        }
        if let Some(parent) = self.parent_view() {
            parent.track_inputs(self.state().input_count, false);
            parent.track_scrolls(self.ivars().scrolls.get(), false);
            parent.adjust_waiting(self.ivars().waiting.get(), false);
        }
        if self.state().input_count != 0 {
            crate::text_input::left(self);
        }
        self.ivars().parent.borrow_mut().take();
        self.ivars().parent_id.set(None);
        self.ns().removeFromSuperview();
    }

    /// Keeps subtree counts through attachment, removal and reparenting,
    /// so scrolling never searches the descendants for inputs.
    fn track_inputs(&self, count: u32, attached: bool) {
        if count == 0 {
            return;
        }
        for view in std::iter::successors(Some(self.clone()), NshView::parent_view) {
            let mut s = view.state_mut();
            if attached {
                s.input_count += count;
            } else {
                s.input_count -= count;
            }
        }
    }

    /// Nested bars follow a parent that scrolled: keep how many scroll
    /// views sit under each ancestor, as [`Self::track_inputs`] does.
    fn track_scrolls(&self, count: u32, attached: bool) {
        if count == 0 {
            return;
        }
        for view in std::iter::successors(Some(self.clone()), NshView::parent_view) {
            let scrolls = &view.ivars().scrolls;
            scrolls.set(if attached {
                scrolls.get() + count
            } else {
                scrolls.get() - count
            });
        }
    }

    /// Scroll views in this subtree, including this view.
    pub(crate) fn scroll_count(&self) -> u32 {
        self.ivars().scrolls.get()
    }

    /// Hosts `view` at `rect` (or moves it there).
    pub(crate) fn set_native(&self, view: &NSView, rect: Bounds<Points>) {
        {
            let mut s = self.state_mut();
            let natives = s.natives_mut();
            match natives.iter_mut().find(|n| &*n.view == view) {
                Some(n) => n.rect = rect,
                None => natives.push(Native {
                    view: Retained::from(view),
                    rect,
                    above: None,
                }),
            }
        }
        self.with_body(|body| {
            if superview(view).as_deref() != Some(body) {
                body.addSubview(view);
            }
        });
        view.setFrame(ns_rect(
            rect.origin.x.0,
            rect.origin.y.0,
            rect.size.width.0,
            rect.size.height.0,
        ));
    }

    /// Hosts `view` in the node's container directly above `anchor`, tracked
    /// at `rect` (the node's coordinates) for picking. A lifted input's pad
    /// lives here rather than among the node's subviews, so siblings stacked
    /// over the transformed subtree that holds the input stay over it.
    /// Above an overlay shown in a panel of its own, it goes into that
    /// panel ([`NshView::raised_container`]).
    pub(crate) fn set_raised(&self, view: &NSView, rect: Bounds<Points>, anchor: &NSView) {
        {
            let mut s = self.state_mut();
            let natives = s.natives_mut();
            match natives.iter_mut().find(|n| &*n.view == view) {
                Some(n) => {
                    n.rect = rect;
                    n.above = Some(objc2::rc::Weak::new(anchor));
                }
                None => natives.push(Native {
                    view: Retained::from(view),
                    rect,
                    above: Some(objc2::rc::Weak::new(anchor)),
                }),
            }
        }
        let container = self.raised_container(anchor);
        container.addSubview_positioned_relativeTo(view, NSWindowOrderingMode::Above, Some(anchor));
        view.setFrame(container_frame(self, rect));
    }

    /// Where a native raised directly above `anchor`, one of its children,
    /// lives: the node's container, or for an overlay of this root view
    /// moved into a panel of its own (`crate::popup`), the panel's host,
    /// which has the container's coordinates. In the container, behind the
    /// panel and in another window, the native would not show.
    fn raised_container(&self, anchor: &NSView) -> Retained<NSView> {
        crate::popup::host_of(self, anchor).unwrap_or_else(|| self.container())
    }

    /// Whether `view` is one of this view's natives raised into its
    /// container (`set_raised`).
    pub(crate) fn is_raised(&self, view: &NSView) -> bool {
        self.state()
            .natives()
            .iter()
            .any(|n| n.above.is_some() && std::ptr::eq(&*n.view, view))
    }

    /// Puts each raised native back directly above its anchor: moving a
    /// child in the container (a reparent, an insert) can leave a pad below
    /// it. A pad whose anchor left the container (or was freed) is taken
    /// out; placing its input again hosts it anew.
    pub(crate) fn raise_natives(&self) {
        type Raised = (Retained<NSView>, Option<Retained<NSView>>, Bounds<Points>);
        let raised: Vec<Raised> = self
            .state()
            .natives()
            .iter()
            .filter_map(|n| n.above.as_ref().map(|a| (n.view.clone(), a.load(), n.rect)))
            .collect();
        if raised.is_empty() {
            return;
        }
        for (view, anchor, rect) in raised {
            let Some(anchor) = anchor else {
                view.removeFromSuperview();
                continue;
            };
            let container = self.raised_container(&anchor);
            if superview(&anchor).as_deref() != Some(&*container) {
                view.removeFromSuperview();
                continue;
            }
            // Its overlay went to another window (`crate::popup`): placing
            // its input moves the pad there, which keeps the focus in it.
            if superview(&view).is_some() && view.window() != container.window() {
                continue;
            }
            let subviews = container.subviews();
            let mut previous: Option<Retained<NSView>> = None;
            let mut directly = false;
            for sub in subviews.iter() {
                if std::ptr::eq(&*sub, &*view) {
                    directly = previous
                        .as_deref()
                        .is_some_and(|p| std::ptr::eq(p, &*anchor));
                    break;
                }
                previous = Some(sub);
            }
            if !directly {
                container.addSubview_positioned_relativeTo(
                    &view,
                    NSWindowOrderingMode::Above,
                    Some(&anchor),
                );
                view.setFrame(container_frame(self, rect));
            }
        }
    }

    /// Stops hosting `view`.
    pub(crate) fn remove_native(&self, view: &NSView) {
        {
            let mut s = self.state_mut();
            if let Some(natives) = s.natives.as_deref_mut() {
                natives.retain(|n| &*n.view != view);
                if natives.is_empty() {
                    s.natives = None;
                }
            }
        }
        if self.hosts(view) {
            view.removeFromSuperview();
        }
    }

    /// Stops hosting `view`, also while its state is in use: for a hosted
    /// view outliving what put it here (an input's pad lifted onto a view
    /// above its input). Returns whether the tracked entry was removed; a
    /// borrowed (in-use) state leaves it for the caller to retry.
    pub(crate) fn forget_native(&self, view: &NSView) -> bool {
        let forgotten = match self.0.ivars().state.try_borrow_mut() {
            Ok(mut s) => {
                if let Some(natives) = s.natives.as_deref_mut() {
                    natives.retain(|n| &*n.view != view);
                    if natives.is_empty() {
                        s.natives = None;
                    }
                }
                true
            }
            Err(_) => false,
        };
        if self.hosts(view) {
            view.removeFromSuperview();
        }
        forgotten
    }

    /// Whether `view` is hosted by this view: a subview of it or of its
    /// container, or of the panel of one of its overlays (a raised native).
    fn hosts(&self, view: &NSView) -> bool {
        let Some(superview) = superview(view) else {
            return false;
        };
        self.with_body(|body| std::ptr::eq(&*superview, body))
            || self
                .container_view()
                .is_some_and(|c| std::ptr::eq(&*superview, &*c))
            || crate::popup::is_host_of(self, &superview)
    }

    /// Whether this view itself is hidden (`NSView` hidden or `style.hidden`).
    pub(crate) fn is_hidden(&self) -> bool {
        self.ns().isHidden() || self.try_state().is_none_or(|s| s.style().hidden)
    }

    /// Whether this view is attached to a window with no hidden `NSView` or
    /// `style.hidden` ancestor.
    pub(crate) fn is_shown_in_tree(&self) -> bool {
        let ns = self.ns();
        if ns.window().is_none() || ns.isHiddenOrHasHiddenAncestor() {
            return false;
        }
        let mut at = Some(self.clone());
        while let Some(v) = at {
            if v.try_state().is_none_or(|s| s.style().hidden) {
                return false;
            }
            at = v.parent_view();
        }
        true
    }

    /// Whether the pointer may target it (`pointerEvents` and visibility).
    pub(crate) fn can_target(&self) -> bool {
        let Some(s) = self.try_state() else {
            return false;
        };
        !s.style().hidden
            && !matches!(s.props().pointer_events, PointerEvents::None)
            // Animating out (`LayoutAnimation`): already gone for input.
            && !s.live.as_ref().is_some_and(|l| l.dying())
            // A screen under the top one, a modal leaving.
            && !self.ns().isHidden()
    }

    /// Whether input and keyboard focus can reach `self` through its ancestors.
    pub(crate) fn can_reach(&self) -> bool {
        let ns = self.ns();
        if ns.window().is_none() || ns.isHiddenOrHasHiddenAncestor() {
            return false;
        }
        // An input's own `none` / `box-none` lets presses through to what it
        // covers (Editor and RichEditor's caret sink); its keyboard focus does
        // not depend on it.
        if self.try_state().is_none_or(|s| {
            s.style().hidden
                || s.live.as_ref().is_some_and(|l| l.dying())
                || (s.kind != ViewKind::Input
                    && matches!(
                        s.props().pointer_events,
                        PointerEvents::None | PointerEvents::BoxNone
                    ))
        }) {
            return false;
        }
        let mut parent = self.parent_view();
        while let Some(ancestor) = parent {
            if !ancestor.can_target()
                || ancestor
                    .try_state()
                    .is_none_or(|s| s.props().pointer_events == PointerEvents::BoxOnly)
            {
                return false;
            }
            parent = ancestor.parent_view();
        }
        true
    }

    #[cfg(feature = "terminal")]
    fn local_to_parent(&self, parent: &NshView) -> Option<Matrix> {
        let origin = self.ns().frame().origin;
        let offset =
            if superview(self.ns()).is_some_and(|sup| sup.downcast_ref::<Container>().is_some()) {
                crate::scroll::bounds_origin(parent)
            } else {
                (0.0, 0.0)
            };
        let step = translation(origin.x - offset.0 as f64, origin.y - offset.1 as f64, 0.0);
        let transform = self.try_state()?.transform();
        Some(match transform {
            Some(t) => t.mul(&step),
            None => step,
        })
    }

    /// Transform from this view's coordinates to `root`'s (points).
    #[cfg(feature = "terminal")]
    pub(crate) fn to_root(&self, root: &NshView) -> Option<Matrix> {
        let mut m = Matrix::IDENTITY;
        let mut view = self.clone();
        while view != *root {
            let parent = view.parent_view()?;
            let local = view.local_to_parent(&parent)?;
            m = m.mul(&local);
            view = parent;
        }
        Some(m)
    }

    /// The axis-aligned box of this view (in its own coordinates) left in sight
    /// by clipping ancestors below the surface root.
    #[cfg(feature = "terminal")]
    pub(crate) fn terminal_visible_bounds(&self) -> Bounds<Points> {
        let size = self.ns().bounds().size;
        let (w, h) = (size.width as f32, size.height as f32);
        let full = Bounds::new(Point::default(), Size::new(Points(w), Points(h)));
        let (mut left, mut top) = (0.0f32, 0.0f32);
        let (mut right, mut bottom) = (w, h);
        let mut m = Matrix::IDENTITY;
        let mut view = self.clone();
        while let Some(parent) = view.parent_view() {
            let Some(local) = view.local_to_parent(&parent) else {
                return full;
            };
            m = m.mul(&local);
            let clip = parent.try_state().and_then(|p| {
                (p.id != ROOT_ID && p.clips()).then(|| {
                    let ps = parent.ns().bounds().size;
                    (ps.width as f32, ps.height as f32)
                })
            });
            if let Some((cw, ch)) = clip {
                let mut min = (f32::MAX, f32::MAX);
                let mut max = (f32::MIN, f32::MIN);
                for (cx, cy) in [(0.0, 0.0), (cw, 0.0), (0.0, ch), (cw, ch)] {
                    let Some((x, y)) = crate::input::unproject(&m, (cx, cy))
                        .filter(|&(px, py)| map_point(&m, px, py).is_some())
                    else {
                        return full;
                    };
                    min = (min.0.min(x), min.1.min(y));
                    max = (max.0.max(x), max.1.max(y));
                }
                left = left.max(min.0);
                top = top.max(min.1);
                right = right.min(max.0);
                bottom = bottom.min(max.1);
            }
            view = parent;
        }
        Bounds::new(
            Point::new(Points(left), Points(top)),
            Size::new(
                Points((right - left).max(0.0)),
                Points((bottom - top).max(0.0)),
            ),
        )
    }

    /// Sets whether navigation hides the view, refreshing animation frame
    /// demand because this can change outside a mount batch.
    pub(crate) fn set_nav_hidden(&self, hidden: bool) {
        if self.state().nav_hidden == hidden {
            return;
        }
        self.state_mut().nav_hidden = hidden;
        // Keyboard lookup follows the AppKit responder chain; containered
        // nsh views find their surface through their logical parents.
        let surface = self.surface().or_else(|| {
            let mut at = Some(self.clone());
            for _ in 0..256 {
                let view = at?;
                if let Some(surface) = view
                    .ivars()
                    .upgrade_surface()
                    .or_else(|| view.ivars().upgrade_window())
                {
                    return Some(surface);
                }
                at = view.parent_view();
            }
            None
        });
        if let Some(surface) = surface
            && let Ok(anim) = surface.anim.try_borrow()
        {
            anim.invalidate_visibility();
        }
    }
    /// Hides or shows the `NSView` as its style and navigation say: hidden
    /// while it is `visibility: hidden` or navigation hides it, as the iOS
    /// backend hides its `UIView`. A view whose layer alone is hidden stays
    /// live to AppKit (the responder chain, hosted views, tracking areas)
    /// and to [`crate::sight`], which would draw what changes in it. The
    /// subtree keeps its frames (a scroll view its offset) and draws what
    /// changed once it shows. AppKit shows the layer with the view, so it
    /// is placed again ([`Self::set_layer_geometry`] hides the layer of a
    /// view whose style still hides it).
    pub(crate) fn sync_hidden(&self) {
        let hidden = {
            let s = self.state();
            s.style().hidden || s.nav_hidden
        };
        if self.ivars().ns_hidden.get() == hidden && self.ns().isHidden() == hidden {
            return;
        }
        // `viewDidHide` / `viewDidUnhide` tell `sight` it moved.
        self.ivars().ns_hidden.set(hidden);
        self.ns().setHidden(hidden);
        if !hidden {
            self.place();
        }
    }

    /// Whether this non-root view is hidden on its `NSView`
    /// ([`Self::sync_hidden`]), read without an Objective-C call.
    pub(crate) fn sight_hidden(&self) -> bool {
        self.ivars().ns_hidden.get()
    }

    /// Whether a top-level view (one with no `NshView` parent) is in a window
    /// and neither it nor any host ancestor is hidden.
    pub(crate) fn top_shown(&self) -> bool {
        #[cfg(test)]
        if let Some(shown) = self.ivars().test_top_shown.get() {
            return shown;
        }
        let ns = self.ns();
        ns.window().is_some() && !ns.isHiddenOrHasHiddenAncestor()
    }

    /// Answers as though this root were in a window, for unit tests that open none.
    #[cfg(test)]
    pub(crate) fn set_test_top_shown(&self, shown: bool) {
        self.ivars().test_top_shown.set(Some(shown));
        crate::sight::moved();
    }

    /// Whether it was ever placed. A view inserted and not placed yet sits
    /// at its parent's origin with no size, and what it holds shows there:
    /// its clip and decor come with its first placement.
    pub(crate) fn placed_once(&self) -> bool {
        let f = self.ivars().ns_frame.get();
        f.size.width != 0.0 || f.size.height != 0.0 || f.origin.x != 0.0 || f.origin.y != 0.0
    }

    /// Its placed frame as a [`crate::sight::Span`], read from the cached
    /// [`Ivars::ns_frame`] for child views and from AppKit for top-level views.
    pub(crate) fn sight_frame(&self) -> crate::sight::Span {
        let rect = if self.ivars().layer_shifted.get() {
            // Shown where its layer is (`shift_layer`).
            self.placed_rect()
        } else if self.ivars().parent_id.get().is_some() {
            self.ivars().ns_frame.get()
        } else {
            self.ns().frame()
        };
        crate::sight::placed(rect)
    }

    /// Its planned frame (placed or waiting to be placed) as a
    /// [`crate::sight::Span`].
    pub(crate) fn planned_span(&self) -> crate::sight::Span {
        // A running layout animation shows its in-between frame.
        if self.state().live.is_some() || self.state().id == ROOT_ID {
            return self.sight_frame();
        }
        crate::sight::placed(self.placed_rect())
    }

    /// What its descendants cover outside its bounds
    /// ([`ViewState::overflow`]) as a [`crate::sight::Span`] from its top
    /// left, for [`crate::sight::Tree::overflow`].
    pub(crate) fn sight_overflow(&self) -> Option<crate::sight::Span> {
        let o = self.state().overflow()?;
        let (x, y) = (o.origin.x.0, o.origin.y.0);
        Some((x, y, x + o.size.width.0, y + o.size.height.0))
    }

    /// Its content origin, zoom and clip flag for
    /// [`crate::sight::Tree::content`].
    pub(crate) fn sight_content(&self) -> ((f32, f32), f32, bool) {
        let (clips, scale) = {
            let s = self.state();
            let clips = s.clips() || self.has_glass_content() || s.id == ROOT_ID;
            (clips, s.content_scale())
        };
        // A shared element's move shows its children scaled
        // ([`NshView::scale_content`]): a point `p` of theirs shows at
        // `k·p + at`, so the view shows them from `-at / k` at zoom `k`.
        // Their frames stay the ones they are laid out at, for the end of
        // the move; read against the moving bounds unscaled, what they lay
        // beyond those bounds would count as clipped away. Never a scroll
        // view's ([`ViewState::content_scale`]).
        if let Some((k, at)) = scale
            && k > 0.0
            && k.is_finite()
        {
            return ((-at.x.0 / k, -at.y.0 / k), k, clips);
        }
        (
            crate::scroll::bounds_origin(self),
            crate::scroll::zoom(self),
            clips,
        )
    }

    /// Whether the keyboard may reach it, as the headless driver's Tab
    /// stops are views it shows: it has an area, and neither it nor a view
    /// around it is `visibility: hidden`. `display: none` (an empty frame
    /// on each view it holds) hides no NSView, so AppKit's key view loop
    /// still holds them.
    ///
    /// A disabled view around it takes it out too, the fields in it
    /// included: a disabled view's subtree is no stop of Tab, as in the
    /// headless runner, the GTK host and a browser's disabled `fieldset`,
    /// and a focus inside leaves it as it is disabled
    /// ([`crate::input::release_hidden_focus`]). The view's own `disabled`
    /// is left to its caller (a stop's [`nsh_core::ViewProps::focus_stop`],
    /// an input's field).
    pub(crate) fn seen_by_keys(&self) -> bool {
        let size = self.state().frame.size;
        if size.width <= Points(0.0) || size.height <= Points(0.0) {
            return false;
        }
        let mut at = Some(self.clone());
        while let Some(view) = at {
            {
                let state = view.state();
                if state.style().hidden
                    || state.modal_exiting
                    || (state.props().accessibility.state.disabled && view != *self)
                {
                    return false;
                }
            }
            at = view.parent_view();
        }
        true
    }

    /// An object for `msg_send!` calls AppKit's bindings lack.
    #[allow(dead_code)]
    pub(crate) fn as_object(&self) -> &AnyObject {
        let view: &NSView = self.ns();
        view.as_ref()
    }
}

/// Row-vector matrix mapping `child`'s coordinates into `parent`'s under
/// live scroll offsets, zoom, sticky layer shifts and `child`'s transform.
fn child_to_parent(parent: &NshView, child: &NshView) -> Matrix {
    let origin = child.layer_origin();
    let in_container = parent.container_view().is_some_and(|c| {
        child.is_leaf_layer() || unsafe { child.ns().superview() }.as_deref() == Some(&*c)
    });
    let ((ox, oy), z) = if in_container {
        crate::input::container_offset(parent)
    } else {
        ((0.0, 0.0), 1.0)
    };
    let z = f64::from(z);
    let place = Matrix([
        z,
        0.0,
        0.0,
        0.0,
        0.0,
        z,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        (origin.x - f64::from(ox)) * z,
        (origin.y - f64::from(oy)) * z,
        0.0,
        1.0,
    ]);
    match child.state().transform() {
        Some(t) => t.mul(&place),
        None => place,
    }
}

/// The views as [`crate::sight`] reads them ([`NshView::shown`],
/// [`crate::mount::Mounter::revisit`]).
///
/// `visibleRect` follows the bounds as AppKit has them committed; while a
/// scroll offset shows as a layer transform the truth is the scroll state,
/// so each ancestor's content shows from its scroll-state origin
/// ([`crate::scroll::bounds_origin`]; a plain view's is (0, 0)). Transforms
/// map each ancestor's visible part into its content space. Frames are the
/// placed ones (`ns().frame()`: a sticky shift and mirroring applied), not the logical
/// ones, for the view and its ancestors alike: the clip spaces are the
/// ancestors' containers'. Hidden views are AppKit's (a screen under the
/// top one) or `style.hidden`, looked at once per view a pass resolves; the
/// containers between a view and its parent are never hidden.
pub(crate) struct Views;

impl crate::sight::Tree for Views {
    type Node = NshView;

    fn key(&self, node: &NshView) -> usize {
        Retained::as_ptr(&node.0) as usize
    }

    fn parent(&self, node: &NshView) -> Option<NshView> {
        // An overlay in a panel of its own is the top of what shows there.
        node.parent_view()
            .filter(|_| !crate::popup::any_open() || !crate::popup::adopted(node))
    }

    fn hidden(&self, node: &NshView) -> bool {
        node.sight_hidden()
    }

    fn top_shown(&self, node: &NshView) -> bool {
        node.top_shown()
    }

    fn frame(&self, node: &NshView) -> crate::sight::Span {
        node.sight_frame()
    }

    fn transform(&self, node: &NshView) -> Option<Matrix> {
        node.state().transform()
    }

    fn content(&self, node: &NshView) -> ((f32, f32), f32, bool) {
        node.sight_content()
    }
}

/// Rounds a scroll offset in points to the display's physical backing grid so
/// stacked cell fills stay pixel-aligned while scrolling and once committed.
fn snap_to_scale(offset: f32, scale: CGFloat) -> CGFloat {
    let scale = scale.max(1.0);
    (offset as CGFloat * scale).round() / scale
}

/// Device pixels per point in the view's coordinates, including ancestor
/// bounds scaling. Detached views use the usual 2x fallback.
pub(crate) fn backing_scale_of(view: &NSView) -> CGFloat {
    if view.window().is_none() {
        return 2.0;
    }
    let size = view.convertSizeToBacking(NSSize::new(1.0, 1.0));
    let scale = size.width.abs().max(size.height.abs());
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        2.0
    }
}

/// The Edit menu's history command an action is (`undo:`, `redo:`).
fn history_role(action: Sel) -> Option<MenuRole> {
    if action == sel!(undo:) {
        Some(MenuRole::Undo)
    } else if action == sel!(redo:) {
        Some(MenuRole::Redo)
    } else {
        None
    }
}

/// Whether a text listening to `events` can be a leaf: to none, or to the
/// mouse coming and going alone, as every text that can be cut does
/// (`nsh-core`'s `cut_text.rs`). The root hears the mouse, and its picking
/// reaches leaves.
pub(crate) fn leaf_events(mut events: nsh_core::EventMask) -> bool {
    events.set(nsh_core::EventKind::MouseEnter, false);
    events.set(nsh_core::EventKind::MouseLeave, false);
    events.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_offsets_snap_to_backing_pixels_consistently_across_commit() {
        assert_eq!(snap_to_scale(-14.37, 2.0), -14.5);
        assert_eq!(snap_to_scale(14.37, 2.0), 14.5);
        // Live delta (`committed - origin`) plus committed origin stays identical
        // to the snapped target when `commit_bounds` drops the transform.
        let committed = snap_to_scale(10.12, 2.0);
        let target: f32 = 24.37;
        let live_dx = snap_to_scale(committed as f32 - target, 2.0);
        assert_eq!(committed - live_dx, snap_to_scale(target, 2.0));
    }

    #[test]
    fn content_rasters_step_with_the_scale() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(close(raster_zoom(0.5), 1.0));
        assert!(close(raster_zoom(1.0), 1.0));
        assert!(close(raster_zoom(1.1), 1.25));
        assert!(close(raster_zoom(2.0), 1.25_f64.powi(4)));
        assert!(close(raster_zoom(f64::INFINITY), 1.0));
        assert!(raster_zoom(2.5) >= 2.5);
        assert!(raster_zoom(2.5) <= 2.5 * 1.25);
    }

    #[test]
    fn content_density_respects_the_pixel_bound_wherever_made() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let size = |width: f64, height: f64| CGSize::new(width, height);
        assert!(close(content_density(2.0, 4.0, size(100.0, 100.0)), 8.0));
        // 1000 points at 4x on a 2x display would be 8000 pixels a side.
        assert!(close(
            content_density(2.0, 4.0, size(1000.0, 1000.0)),
            4.096
        ));
        // The bound never draws below the window's backing scale.
        assert!(close(content_density(2.0, 1.0, size(5000.0, 10.0)), 2.0));
        // A view without a size yet still gets a usable density.
        assert!(close(content_density(2.0, 4.0, size(0.0, 0.0)), 8.0));
    }

    #[test]
    fn scripted_wheels_are_the_event_handled() {
        use objc2_core_graphics::{CGEvent, CGScrollEventUnit};
        let cg =
            CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 1, -3, 0, 0).unwrap();
        let wheel = NSEvent::eventWithCGEvent(&cg).unwrap();
        assert_eq!(scripted_type(), None);
        let inside = scripted(&wheel, scripted_type);
        assert_eq!(inside, Some(NSEventType::ScrollWheel));
        assert_eq!(scripted_type(), None);
    }

    #[test]
    fn a_default_scroll_state_is_unzoomed() {
        let s = ScrollState {
            content: (200.0, 300.0),
            ..Default::default()
        };
        assert_eq!(s.max((100.0, 100.0)), (100.0, 200.0));
    }

    #[test]
    fn view_state_and_ivars_stay_compact() {
        use std::mem::size_of;

        use objc2::ClassType;

        assert!(
            size_of::<ViewState>() <= 256,
            "ViewState grew to {} B",
            size_of::<ViewState>()
        );
        assert!(
            size_of::<Ivars>() <= 448,
            "Ivars grew to {} B",
            size_of::<Ivars>()
        );
        // SAFETY: `ViewObj` is a registered Objective-C class.
        let instance_size = unsafe { objc2::ffi::class_getInstanceSize(ViewObj::class()) };
        assert!(
            instance_size <= 1008,
            "ViewObj instance size ({instance_size} B) spilled past macOS tiny malloc zone (1008 B)"
        );
    }

    #[test]
    fn view_state_allocates_optional_fields_lazily() {
        let mut state = ViewState::new(1, ViewKind::View);
        assert!(state.style.is_none());
        assert!(state.props.is_none());
        assert!(state.anim.is_none());
        assert!(state.text.is_none());
        assert!(state.natives.is_none());
        assert!(state.overflow.is_none());
        assert!(state.decor.is_none());
        assert!(state.access.is_none());
        assert!(std::ptr::eq(state.style(), ViewState::default_style()));
        assert!(std::ptr::eq(state.props(), ViewState::default_props()));
        assert_eq!(*state.anim(), AnimValues::default());
        assert!(state.natives().is_empty());
        assert_eq!(state.overflow(), None);

        // Mutating props allocates on demand and preserves the value.
        state.props_mut().pointer_events = PointerEvents::None;
        assert!(state.props.is_some());
        assert_eq!(state.props().pointer_events, PointerEvents::None);

        // Non-default animation values allocate once and drop back to `None` when cleared.
        let mut animated = AnimValues::default();
        animated.opacity = Some(0.5);
        state.set_anim(animated);
        assert!(state.anim.is_some());
        assert_eq!(state.anim().opacity, Some(0.5));
        assert!((state.opacity() - 0.5).abs() < 1e-6);

        state.set_anim(AnimValues::default());
        assert!(state.anim.is_none());
        assert_eq!(state.anim().opacity, None);
        assert!((state.opacity() - 1.0).abs() < 1e-6);

        // Mutating style allocates on demand and reads back through `style()`.
        state.style_box_mut().hidden = true;
        assert!(state.style.is_some());
        assert!(state.style().hidden);
    }

    /// A deleted page's texts are the next one's views, as new; not one
    /// that something still holds, refers to, or that was a view.
    #[test]
    fn deleted_leaf_texts_are_reused_as_new() {
        use nsh_core::prelude::px;
        crate::access::forget_asked();
        // SAFETY: detached views, on this thread alone.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let row = NshView::mounted(mtm, 1, ViewKind::View);
        let texts: Vec<NshView> = (2..6)
            .map(|id| {
                let text = NshView::mounted(mtm, id, ViewKind::Text);
                text.state_mut().frame = nsh_core::Bounds {
                    origin: nsh_core::Point::new(px(3.0), px(4.0)),
                    size: nsh_core::Size::new(px(50.0), px(20.0)),
                };
                text.state_mut().style_box_mut().opacity = 0.5;
                text.insert_before(&row, None);
                assert!(text.is_leaf_layer() && text.placed_once());
                text
            })
            .collect();
        let address = |v: &NshView| Retained::as_ptr(&v.0);
        let plain = address(&texts[0]);
        let held = texts[1].clone();
        let weak = texts[2].weak();
        texts[3].ensure_backed();

        let mut spare = Vec::new();
        // The texts first, while their row still holds them, then the row.
        for text in texts {
            text.recycle(&mut spare, 8);
        }
        assert!(spare.is_empty(), "the row holds them");
        row.recycle(&mut spare, 8);
        assert_eq!(spare.iter().map(address).collect::<Vec<_>>(), [plain]);
        assert!(weak.load().is_none());
        assert_eq!(held.id(), 3);

        let text = spare.pop().unwrap().reused(9);
        assert_eq!((text.id(), text.kind()), (9, ViewKind::Text));
        assert!(!text.placed_once() && !text.is_leaf_layer() && !text.has_parent());
        assert_eq!(text.ns().frame(), NSRect::ZERO);
        assert!(text.state().style.is_none() && text.state().text.is_none());
        assert!(text.ivars().content.borrow().is_none());
        text.recycle(&mut spare, 0);
        assert!(spare.is_empty(), "no more than the limit");
    }

    #[test]
    fn materializing_unbacked_text_leaf_reattaches_its_content_layer() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let parent = NshView::new(mtm, 1, ViewKind::View);
        let text = NshView::mounted(mtm, 2, ViewKind::Text);
        assert!(!text.ivars().backed.get(), "mounted text starts unbacked");
        text.insert_before(&parent, None);
        assert!(text.is_leaf_layer());
        let content_layer = text
            .ivars()
            .content
            .borrow()
            .as_deref()
            .map(|(l, _)| l.clone())
            .expect("leaf text has a content layer");
        assert!(content_layer.superlayer().is_some());

        parent.materialize_leaves();
        assert!(!text.is_leaf_layer());
        assert!(text.ivars().backed.get());
        assert_eq!(
            content_layer.superlayer().as_deref(),
            text.ns().layer().as_deref(),
            "content layer must reattach to the text view's backing layer"
        );
    }
}
