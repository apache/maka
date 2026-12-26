//! The UI scale ([`Core::set_ui_scale`]): a surface drawn some times larger
//! than the platform's points, as a desktop app's interface zoom or a
//! browser's zoom draws it.
//!
//! The app, its components and the core keep working in the app's points:
//! the layout runs in a viewport the scale times smaller, and every length
//! JS and Rust components read (layouts, measurements, scroll offsets,
//! events) is the app's. The platform gets its own points: the mount items
//! of a batch are converted as it leaves the core ([`Core::scale_mount`]),
//! text is typeset at the size it is drawn at
//! ([`crate::text::UiScaled`]), and what the platform reports is converted
//! back as it arrives (the engine's messages, [`Environment::at_ui_scale`],
//! [`crate::animation::Graph::input_points`]). At 1.0 nothing is converted
//! and the batches are the ones the core made.
//!
//! [`Environment::at_ui_scale`]: crate::platform::Environment::at_ui_scale

use std::sync::Arc;

use rustc_hash::FxHashMap;

use super::{Core, Kind};
use crate::{
    animation::{self, AnimationOp, AnimationProp, MathOp, Operand},
    canvas::{CanvasOp, Drawing, Num},
    effects::{BoxShadow, Effects, Filter, Gradient},
    geometry::{AbsoluteLength, Bounds, DefiniteLength, Edges, Points},
    mount::{InputConfig, MountItem, ScreenConfig, ScrollBehavior},
    ops::{Command, NodeId, SheetDetent},
    style::{ObjectPosition, ViewStyle},
    text::TextEngine,
    transform::{Transform, TransformKind},
};

/// What the core keeps to bind animated lengths at the UI scale: a view
/// bound to an app's value for a length (a translation, a sticky offset)
/// is bound to a node holding the value times the scale instead.
#[derive(Default)]
pub(super) struct UiScaleState {
    /// The value node holding the scale, made with the first proxy.
    node: Option<animation::NodeId>,
    /// An app's node -> the node bound in its place.
    proxies: FxHashMap<animation::NodeId, animation::NodeId>,
}

impl<M: TextEngine> Core<M> {
    /// Draws the surface `scale` times larger than the platform's points
    /// (1.0: as large), as a desktop app's interface zoom does: text,
    /// spacing, sizes, radii, borders, shadows, images and icons grow
    /// together. The app keeps its points: it is laid out in a viewport
    /// `scale` times smaller (so its breakpoints follow, as a browser's do
    /// under its zoom), and every length it reads stays its own. With
    /// [`Core::set_font_scale`] text grows by both. Values outside
    /// [`crate::platform::UI_SCALE_RANGE`] are held to it, and values that
    /// are not finite and positive count as 1.0.
    ///
    /// A change lays the surface out again and sends the platform every
    /// view's frame and look again, as [`Core::remount`] does: the views
    /// stay, with their state and focus, and scroll views keep the content
    /// they show at their start.
    pub fn set_ui_scale(&mut self, scale: f32) {
        let scale = crate::platform::clamp_ui_scale(scale);
        if scale == self.ui_scale {
            return;
        }
        self.ui_scale = scale;
        self.text_engine.set_scale(scale);
        self.mount
            .push(MountItem::Animation(AnimationOp::SetInputScale { scale }));
        if let Some(node) = self.ui_scaled.node {
            self.mount.push(MountItem::Animation(AnimationOp::Set {
                node,
                value: scale,
            }));
        }
        self.remount();
        self.keep_scrolled();
    }

    /// The UI scale ([`Core::set_ui_scale`]).
    pub fn ui_scale(&self) -> f32 {
        self.ui_scale
    }

    /// Scroll views keep their offsets in the app's points across a change
    /// of the scale: the content at their start stays there. Lists that
    /// follow a target of a scroll command find it again themselves.
    fn keep_scrolled(&mut self) {
        let scrolled: Vec<(NodeId, (f32, f32))> = self
            .nodes
            .iter()
            .filter(|(_, n)| n.created && n.kind == Kind::Scroll)
            .filter(|(_, n)| !n.list.as_ref().is_some_and(|l| l.pinned()))
            .filter_map(|(_, n)| Some((n.id, n.scroll.as_ref()?.offset)))
            .filter(|&(_, (x, y))| x != 0.0 || y != 0.0)
            .collect();
        for (id, (x, y)) in scrolled {
            self.commands.push((
                id,
                Command::ScrollTo {
                    x: Points(x),
                    y: Points(y),
                    animated: false,
                },
            ));
        }
    }

    /// Converts the batch about to leave the core to the platform's points
    /// (`self.mount`). Nothing happens at 1.0 unless views are still bound
    /// to proxies made at another scale.
    pub(super) fn scale_mount(&mut self) {
        let s = self.ui_scale;
        if s == 1.0 && self.ui_scaled.proxies.is_empty() {
            return;
        }
        // The device pixels per app point, which lengths are rounded to:
        // the display's times the scale (one device pixel per platform
        // point when the platform reports none).
        let ratio = Some(self.components.environment.pixel_ratio)
            .filter(|r| r.is_finite() && *r > 0.0)
            .unwrap_or(s);
        let items = std::mem::take(&mut self.mount);
        let mut out = Vec::with_capacity(items.len());
        for mut item in items {
            match &mut item {
                MountItem::AnimationBindings { id, bindings } => {
                    let id = *id;
                    for (prop, node) in bindings.iter_mut() {
                        if self.binds_length(id, *prop) {
                            *node = self.proxy(*node, &mut out);
                        }
                    }
                }
                MountItem::StickyCells { cells, .. } => {
                    for cell in cells.iter_mut() {
                        if let Some(node) = cell.offset {
                            cell.offset = Some(self.proxy(node, &mut out));
                        }
                        cell.start *= s;
                        cell.end *= s;
                    }
                }
                MountItem::Animation(AnimationOp::Release { node }) => {
                    if let Some(proxy) = self.ui_scaled.proxies.remove(node) {
                        out.push(MountItem::Animation(AnimationOp::Release { node: proxy }));
                    }
                }
                _ => scale_item(&mut item, s, ratio),
            }
            out.push(item);
        }
        self.mount = out;
    }

    /// Whether `prop` of view `id` is a length: a translation or
    /// perspective of its transform, or a sticky offset.
    fn binds_length(&self, id: NodeId, prop: AnimationProp) -> bool {
        match prop {
            AnimationProp::Transform(i) => {
                let Ok(key) = self.key(id) else { return false };
                self.nodes[key as usize]
                    .view_style
                    .transform
                    .ops()
                    .get(i as usize)
                    .is_some_and(|op| {
                        matches!(
                            op.kind,
                            TransformKind::TranslateX
                                | TransformKind::TranslateY
                                | TransformKind::Perspective
                        )
                    })
            }
            AnimationProp::StickyTop | AnimationProp::StickyLeft => true,
            // Canvases draw in the app's points under a scale
            // (`scale_drawing`); a component's slots are its own.
            AnimationProp::CanvasArg(_)
            | AnimationProp::ComponentSlot(_)
            | AnimationProp::Opacity
            | AnimationProp::BackgroundColor
            | AnimationProp::BorderColor
            | AnimationProp::Color => false,
        }
    }

    /// The node bound in place of `node`: `node` times the scale, made
    /// (into `out`, before the item binding it) the first time.
    fn proxy(&mut self, node: animation::NodeId, out: &mut Vec<MountItem>) -> animation::NodeId {
        if let Some(&proxy) = self.ui_scaled.proxies.get(&node) {
            return proxy;
        }
        let scale = match self.ui_scaled.node {
            Some(scale) => scale,
            None => {
                let scale = self.components.executor.next_animation_id();
                out.push(MountItem::Animation(AnimationOp::CreateValue {
                    node: scale,
                    value: self.ui_scale,
                }));
                self.ui_scaled.node = Some(scale);
                scale
            }
        };
        let proxy = self.components.executor.next_animation_id();
        out.push(MountItem::Animation(AnimationOp::CreateMath {
            node: proxy,
            op: MathOp::Mul,
            a: Operand::Node(node),
            b: Operand::Node(scale),
        }));
        self.ui_scaled.proxies.insert(node, proxy);
        proxy
    }
}

/// `value` times `s`, rounded to the device pixels `ratio` gives per app
/// point (`ratio` already holds the scale: it is the app's pixel ratio).
fn aligned(value: Points, s: f32, ratio: f32) -> Points {
    Points((value.0 * ratio).round() / ratio * s)
}

/// A line `width` wide times `s`, on whole device pixels and never thinner
/// than one where it shows at all.
fn line(width: Points, s: f32, ratio: f32) -> Points {
    if width.0 <= 0.0 {
        return width;
    }
    let pixels = (width.0 * ratio).round().max(1.0);
    Points(pixels / ratio * s)
}

/// `frame` times `s`, its edges on device pixels.
fn frame(frame: Bounds<Points>, s: f32, ratio: f32) -> Bounds<Points> {
    let left = aligned(frame.origin.x, s, ratio);
    let top = aligned(frame.origin.y, s, ratio);
    let right = aligned(frame.origin.x + frame.size.width, s, ratio);
    let bottom = aligned(frame.origin.y + frame.size.height, s, ratio);
    let mut scaled = frame;
    scaled.origin.x = left;
    scaled.origin.y = top;
    scaled.size.width = right - left;
    scaled.size.height = bottom - top;
    scaled
}

fn edges(e: Edges<Points>, s: f32) -> Edges<Points> {
    e.map(|v| *v * s)
}

fn definite(length: DefiniteLength, s: f32) -> DefiniteLength {
    match length {
        DefiniteLength::Absolute(AbsoluteLength::Points(p)) => {
            DefiniteLength::Absolute(AbsoluteLength::Points(p * s))
        }
        DefiniteLength::Absolute(AbsoluteLength::Rems(r)) => {
            DefiniteLength::Absolute(AbsoluteLength::Rems(r * s))
        }
        DefiniteLength::Fraction(f) => DefiniteLength::Fraction(f),
    }
}

fn position(mut p: ObjectPosition, s: f32) -> ObjectPosition {
    p.x.offset = definite(p.x.offset, s);
    p.y.offset = definite(p.y.offset, s);
    p
}

fn transform(t: &Transform, s: f32) -> Transform {
    let mut scaled = Transform::IDENTITY;
    for op in t.ops() {
        let value = match op.kind {
            TransformKind::TranslateX | TransformKind::TranslateY | TransformKind::Perspective => {
                op.value * s
            }
            _ => op.value,
        };
        scaled.push(op.kind, value);
    }
    scaled
}

fn shadow(mut shadow: BoxShadow, s: f32) -> BoxShadow {
    shadow.offset_x *= s;
    shadow.offset_y *= s;
    shadow.blur *= s;
    shadow.spread *= s;
    shadow
}

fn filter(f: Filter, s: f32) -> Filter {
    match f {
        Filter::Blur(radius) => Filter::Blur(radius * s),
        Filter::DropShadow {
            offset_x,
            offset_y,
            blur,
            color,
        } => Filter::DropShadow {
            offset_x: offset_x * s,
            offset_y: offset_y * s,
            blur: blur * s,
            color,
        },
        other => other,
    }
}

fn gradient(g: &Gradient, s: f32) -> Gradient {
    let mut g = g.clone();
    for stop in &mut g.stops {
        stop.position = stop.position.map(|p| definite(p, s));
    }
    g
}

fn effects(e: &Effects, s: f32) -> Effects {
    let mut e = e.clone();
    for b in &mut e.box_shadows {
        *b = shadow(*b, s);
    }
    for g in e.background_images.iter_mut().chain(&mut e.mask_images) {
        *g = gradient(g, s);
    }
    for f in e.filters.iter_mut().chain(&mut e.backdrop_filters) {
        *f = filter(*f, s);
    }
    if let Some(clip) = e.clip_path.as_mut() {
        *clip = clip.scaled(s);
    }
    e
}

fn view_style(style: &mut ViewStyle, s: f32, ratio: f32) {
    style.border_radius *= s;
    style.corner_radius = style.corner_radius.map(|r| r.map(|r| r * s));
    // Already snapped in app points at the effective pixel ratio.
    style.borders.widths = style.borders.widths.map(|w| *w * s);
    style.transform = transform(&style.transform, s);
    style.elevation *= s;
    style.transform_origin.x = definite(style.transform_origin.x, s);
    style.transform_origin.y = definite(style.transform_origin.y, s);
    style.transform_origin.z *= s;
    style.object_position = position(style.object_position, s);
    if let Some(e) = style.effects.as_ref() {
        style.effects = Some(Arc::new(effects(e, s)));
    }
    style.outline.width = line(style.outline.width, s, ratio);
    style.outline.offset *= s;
}

fn scroll_behavior(b: &mut ScrollBehavior, s: f32) {
    b.snap_interval *= s;
    for offset in &mut b.snap_offsets {
        *offset *= s;
    }
    b.wheel_line_height *= s;
    b.content_inset = edges(b.content_inset, s);
    b.scrollbar_inset = edges(b.scrollbar_inset, s);
    b.fading_edge.start *= s;
    b.fading_edge.end *= s;
    b.refresh_indicator = b.refresh_indicator.map(|r| r * s);
}

fn detent(d: SheetDetent, s: f32) -> SheetDetent {
    match d {
        SheetDetent::Height(h) => SheetDetent::Height(h * s),
        other => other,
    }
}

/// A canvas drawing in the app's points, drawn on a canvas of the
/// platform's: under a scale, which `setTransform` keeps (it sets the
/// transform the drawing's scale is applied to), with the shadows, which
/// no transform reaches, scaled too.
fn scale_drawing(drawing: &Drawing, s: f32) -> Drawing {
    let mut scaled = drawing.clone();
    let mut ops = Vec::with_capacity(drawing.ops.len() + 1);
    ops.push(CanvasOp::Scale(Num::Const(s), Num::Const(s)));
    for op in &drawing.ops {
        match op {
            CanvasOp::SetTransform(m) => {
                ops.push(CanvasOp::SetTransform([
                    Num::Const(s),
                    Num::Const(0.0),
                    Num::Const(0.0),
                    Num::Const(s),
                    Num::Const(0.0),
                    Num::Const(0.0),
                ]));
                ops.push(CanvasOp::Transform(*m));
            }
            CanvasOp::ShadowBlur(blur) => ops.push(CanvasOp::ShadowBlur(*blur * s)),
            CanvasOp::ShadowOffset(offset) => ops.push(CanvasOp::ShadowOffset(*offset * s)),
            other => ops.push(other.clone()),
        }
    }
    scaled.ops = ops;
    for node in &mut scaled.nodes {
        node.bounds *= s;
    }
    scaled
}

fn input_config(config: &mut InputConfig, s: f32) {
    config.style = config.style.ui_scaled(s);
}

fn screen_config(config: &mut ScreenConfig, s: f32) {
    config.header_height *= s;
}

fn view_props(props: &mut crate::props::ViewProps, s: f32, ratio: f32) {
    props.hit_slop = edges(props.hit_slop, s);
    props.selection_margins = (props.selection_margins.0 * s, props.selection_margins.1 * s);
    if let Some(anchor) = &mut props.overlay_anchor {
        // Root coordinates, rounded on device pixels like `MountItem::Frame` so
        // the gap between the overlay and its anchor stays in whole pixels.
        anchor.bounds = frame(anchor.bounds, s, ratio);
    }
    if let Some(ripple) = &mut props.ripple {
        ripple.radius = ripple.radius.map(|r| r * s);
    }
    if let Some(pan) = &mut props.pan_activation {
        pan.active_offset_x = pan.active_offset_x.map(|v| v * s);
        pan.active_offset_y = pan.active_offset_y.map(|v| v * s);
        pan.fail_offset_x = pan.fail_offset_x.map(|v| v * s);
        pan.fail_offset_y = pan.fail_offset_y.map(|v| v * s);
    }
}

fn command(command: &mut Command, s: f32) {
    match command {
        Command::ScrollTo { x, y, .. } => {
            *x *= s;
            *y *= s;
        }
        Command::ScrollBy { x, y } => {
            *x *= s;
            *y *= s;
        }
        Command::ScrollToIndex { view_offset, .. } => *view_offset *= s,
        Command::ZoomTo { center, .. } => *center = center.map(|c| c * s),
        Command::OpenEditMenu { bounds, .. } => *bounds *= s,
        Command::Desktop(desktop) => {
            // Window commands stay in the screen's points; a popup menu's
            // anchor is in the surface's root coordinates.
            if let crate::desktop::DesktopCommand::PopupMenu { at, .. } = desktop.as_mut() {
                *at = at.map(|p| p * s);
            }
        }
        // The rest carry no lengths of the surface.
        _ => {}
    }
}

/// Converts `item` to the platform's points at scale `s`, with lines and
/// frames on device pixels (`ratio` per app point).
fn scale_item(item: &mut MountItem, s: f32, ratio: f32) {
    use MountItem as M;
    match item {
        M::Frame { frame: f, .. } => *f = frame(*f, s, ratio),
        M::Overflow { extent, .. } => *extent = extent.map(|e| e * s),
        M::FrameContent { size, .. } => *size *= s,
        M::ViewStyle { style, .. } => view_style(style, s, ratio),
        M::Text { text, content, .. } => {
            // The layout was typeset at the scale (`UiScaled`).
            *text = Arc::new(text.ui_scaled(s));
            *content *= s;
        }
        M::Image { options, .. } => {
            options.blur_radius *= s;
            options.position = position(options.position, s);
        }
        M::ScrollContent { size, .. } => *size *= s,
        M::ScrollBy { dx, dy, .. } => {
            *dx *= s;
            *dy *= s;
        }
        M::ScrollBehavior { behavior, .. } => scroll_behavior(behavior, s),
        M::Canvas { drawing, .. } => *drawing = Arc::new(scale_drawing(drawing, s)),
        M::ViewProps { props, .. } => view_props(props, s, ratio),
        M::Input { config, .. } => input_config(config, s),
        M::InputContent { content, .. } => *content *= s,
        M::ScreenConfig { config, .. } => screen_config(config, s),
        M::ModalConfig { config, .. } => {
            for d in &mut config.detents {
                *d = detent(*d, s);
            }
            config.detent = config.detent.map(|d| detent(d, s));
            config.default_detent = config.default_detent.map(|d| detent(d, s));
            config.largest_undimmed_detent = config.largest_undimmed_detent.map(|d| detent(d, s));
        }
        M::Command { command: c, .. } => command(c, s),
        // Handled by `Core::scale_mount`, which knows the views' bindings.
        M::AnimationBindings { .. } | M::StickyCells { .. } | M::Animation(_) => {}
        // How far one frame goes by another, both at the scale.
        M::FrameFrom { .. } => {}
        // No lengths: ids, states, events, colors, sources, configs of
        // what the platform sizes itself, values of the app's own
        // components (a native component's props are the app's).
        M::TreeOrder(_)
        | M::Create { .. }
        | M::TrackStates { .. }
        | M::ProjectStates { .. }
        | M::Insert { .. }
        | M::Remove { .. }
        | M::Delete { .. }
        | M::Events { .. }
        | M::ScrollConfig { .. }
        | M::LayoutDirection { .. }
        | M::Appearance { .. }
        | M::Keymap(_)
        | M::Refreshing { .. }
        | M::Shader { .. }
        | M::GpuView { .. }
        | M::ShaderTransition { .. }
        | M::NavShader { .. }
        | M::ShaderInput { .. }
        | M::Gestures { .. }
        | M::AccessibilityLabel { .. }
        | M::LayoutAnimation(_)
        | M::InputValue { .. }
        | M::NativeProps { .. }
        | M::Component { .. }
        | M::ComponentPropSlots { .. }
        | M::ComponentProps { .. } => {}
    }
}

impl crate::ops::EventPayload {
    /// Converts the lengths of an event the platform reported in its own
    /// points to the app's at UI scale `scale` ([`Core::set_ui_scale`]):
    /// positions, translations, velocities, sizes and the points, sizes
    /// and bounds of a map. What the platform does not measure in points
    /// stays: pixel sizes of pictures, plain numbers, values the animation
    /// graph holds (a drag's `value_x`, already the app's), windows on the
    /// screen.
    pub fn unscale(&mut self, scale: f32) {
        use crate::ops::{EventPayload as P, PayloadValue as V, WheelDelta};
        if scale == 1.0 {
            return;
        }
        let point = |p: &mut crate::geometry::Point<Points>| *p = *p / scale;
        match self {
            P::Value(v) => unscale_value(v, scale),
            P::Map(fields) => {
                for (_, v) in fields {
                    unscale_value(v, scale);
                }
            }
            P::Pan {
                origin,
                translation,
                velocity_x,
                velocity_y,
                ..
            }
            | P::PanCancelled {
                origin,
                translation,
                velocity_x,
                velocity_y,
                ..
            } => {
                point(origin);
                point(translation);
                *velocity_x /= scale;
                *velocity_y /= scale;
            }
            P::Scroll(offset) => point(offset),
            P::Touch(touch) => {
                for p in &mut touch.points {
                    point(&mut p.page);
                    point(&mut p.location);
                    for c in &mut p.coalesced {
                        point(&mut c.page);
                        point(&mut c.location);
                    }
                }
            }
            P::Mouse(e) => {
                point(&mut e.position);
                point(&mut e.page_position);
            }
            P::AuxClick(e) => {
                point(&mut e.position);
                point(&mut e.page_position);
            }
            P::ContextMenu(e) => {
                point(&mut e.position);
                point(&mut e.page_position);
            }
            P::Wheel(e) => {
                point(&mut e.position);
                point(&mut e.page_position);
                if let WheelDelta::Points(delta) = &mut e.delta {
                    point(delta);
                }
            }
            P::Pinch(e) => {
                point(&mut e.position);
                point(&mut e.page_position);
            }
            P::Press(e) => {
                point(&mut e.position);
                point(&mut e.page_position);
            }
            P::FileDropAt { page_position, .. } => point(page_position),
            P::TextDrop(drop) => point(&mut drop.page_position),
            P::Drag(drag) => {
                point(&mut drag.position);
                drag.size = drag.size / scale;
            }
            // Made by the core, in the app's points already.
            P::Layout(_) | P::TextLayout(_) => {}
            P::None
            | P::Image(_)
            | P::Error { .. }
            | P::Text { .. }
            | P::Key(_)
            | P::FileDrop(_)
            | P::FileContents(_)
            | P::Paste(_)
            | P::Picked { .. }
            | P::Audio { .. }
            | P::Window(_)
            | P::FileRequest { .. }
            | P::CanvasImage { .. }
            | P::Native { .. }
            | P::Json(_)
            | P::Binary(_) => {}
        }

        fn unscale_value(v: &mut V, scale: f32) {
            match v {
                V::Point(p) => *p = *p / scale,
                V::Size(s) => *s = *s / scale,
                V::Bounds(b) => *b = *b / scale,
                V::Number(_) | V::Bool(_) | V::Str(_) | V::Null => {}
            }
        }
    }
}
