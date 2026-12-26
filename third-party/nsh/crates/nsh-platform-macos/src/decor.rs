//! Backgrounds, borders, rounded corners, clipping and shadows, all drawn by
//! Core Animation on a view's layer and sublayers ([`apply`]).
//!
//! The cheap path is the view's own layer: `cornerRadius` covers every
//! shape whose corners share one radius. Other corners need shape layers
//! (scroll views take the largest radius instead). A view
//! that both clips its children and draws outside its box (an outer box
//! shadow, an outline) gets a container ([`NshView::ensure_container`])
//! that clips the children, so its own layer keeps what it draws outside
//! (clipping a layer clips that too). Scroll
//! views always have a container: there it clips too, and the decoration
//! stays in the view's own layer, where it does not scroll.
//!
//! A shader view's frames are the contents of a sublayer
//! ([`crate::shader`]; a GPU view's, [`crate::gpu_view`]) shaped here as an image view's image layer is. An
//! effect's or a running transition's frames show instead of the children:
//! their container's mask hides them ([`hide_children`]), and clipping
//! leaves it in place until they show again.
//!
//! Text and canvas views draw into a content sublayer
//! ([`NshView::redraw`]: `drawLayer:inContext:`) at `BEHIND / 2`, above the
//! decoration behind them and below their children and the borders in
//! front. Their background is the layer's own, never a fill layer.
//!
//! A `drop-shadow()` filter is the layer's own shadow: it follows the
//! content.
//!
//! [`apply`] runs on every frame of an animation that touches the view
//! (transitions, animated colors): it compares what it applied last and
//! only sets the colors when nothing else changed.

use nsh_core::{
    BorderStyle, Borders, Color, CornerRadii, Edges, ImageRendering, ObjectPosition, Points,
    ResizeMode, ViewKind, ViewStyle,
    geometry::{px, size},
};
use nsh_platform_apple::border_parts::{self, parts_path};
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath};
use objc2_foundation::{NSArray, NSNumber, ns_string};
use objc2_quartz_core::{
    CAKeyframeAnimation, CALayer, CAMediaTiming, CAShapeLayer, CATransition, kCAAnimationDiscrete,
    kCACornerCurveCircular, kCACornerCurveContinuous, kCAFillRuleEvenOdd, kCAFilterLinear,
    kCAFilterNearest, kCAGravityResize, kCALineCapButt, kCALineCapRound, kCATransitionFade,
};

use crate::{
    image::Picture,
    surface::quiet,
    view::{NshView, ViewState},
};

/// Fills sit behind the children. Borders too (CSS), except where the
/// children are clipped: there they are drawn in front, as the layer's own
/// border always is.
pub(crate) const BEHIND: CGFloat = -1024.0;
const BORDER_BEHIND: CGFloat = BEHIND + 1.0;
pub(crate) const IN_FRONT: CGFloat = 1024.0;

/// What a view is, as far as decoration goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    /// Has children.
    View,
    /// Draws its content in the layer itself (below any sublayer).
    Text,
    /// Shows an image in a [`Decor`] image sublayer.
    Image,
    /// Has a container that scrolls; its decoration must not.
    Scroll,
}

impl Kind {
    fn of(state: &ViewState) -> Self {
        match state.kind {
            ViewKind::Scroll => Kind::Scroll,
            ViewKind::Image => Kind::Image,
            ViewKind::Text | ViewKind::Canvas => Kind::Text,
            _ if state.draws() => Kind::Text,
            _ => Kind::View,
        }
    }
}

/// What shapes the layers: when it and the blend mode are unchanged, only
/// colors may need setting again.
#[derive(Clone, PartialEq)]
struct Shape {
    kind: Kind,
    size: (f32, f32),
    /// The view's own background covers the whole box: a brightness veil
    /// below 1 would hide nothing (see [`crate::visual::opaque_background`]).
    opaque: bool,
    radii: CornerRadii,
    clips: bool,
    widths: Edges<Points>,
    border_style: BorderStyle,
    /// Whether every side has the same color (one ring layer, or four).
    one_color: bool,
    /// Whether a side draws something: [`Decor::shape`] gives the layers a
    /// border only then, so a transparent border turning visible (a
    /// `border-transparent` row's `focus:border-*`) shapes them again.
    border_visible: bool,
    tint: Option<Color>,
    outline: nsh_core::Outline,
    effects: Option<std::sync::Arc<nsh_core::Effects>>,
    /// The glass effect, its tint, interactivity, and `macos={{ backdrop }}`:
    /// a change redraws the backdrop (its material, style, tint or
    /// interactivity), which no other entry of the shape covers.
    glass: nsh_core::GlassEffect,
    glass_tint: Option<Color>,
    glass_interactive: bool,
    backdrop: Option<nsh_core::MacOsBackdrop>,
    /// It shows a shader's frames ([`crate::shader`]).
    shader: bool,
    /// It shows a GPU view's frames ([`crate::gpu_view`]).
    gpu: bool,
}

/// The colors [`apply`] set last.
#[derive(Clone, Copy, PartialEq)]
struct Colors {
    background: Color,
    borders: [Color; 4],
}

/// Image-view-only layer and fit state held lazily inside [`Decor`].
#[derive(Default)]
struct ImageDecor {
    /// Image content (image views only): clips the picture to the view's
    /// shape.
    image: Option<Retained<CALayer>>,
    /// The image itself, inside `image`, framed where the resize mode and
    /// position put it.
    picture: Option<Retained<CALayer>>,
    /// The image shown, and its natural size in points.
    contents: Option<(Picture, (f32, f32))>,
    /// How the image fits.
    mode: ResizeMode,
    /// Where the fitted image sits.
    position: ObjectPosition,
    /// `imageRendering`: how the picture is magnified.
    rendering: ImageRendering,
    /// `tintColor`: the image layer shows this color through a mask of the
    /// image.
    tint: Option<(Color, Retained<CALayer>)>,
    /// When the image's fade-in ends (`CACurrentMediaTime`), for a test's
    /// screenshot ([`Decor::fading`]).
    #[cfg(any(feature = "dev", test))]
    fade_end: f64,
}

/// The layers decoration added to a view, created on demand.
#[derive(Default)]
pub(crate) struct Decor {
    /// Background for corners of different radii.
    fill: Option<Retained<CAShapeLayer>>,
    /// Border for corners of different radii, dashes, or behind children.
    stroke: Option<Retained<CAShapeLayer>>,
    /// Clip shape for corners of different radii.
    mask: Option<Retained<CAShapeLayer>>,
    /// A shader draws instead of the children: their container's mask
    /// hides them ([`hide_children`]) in place of the clip shape.
    hidden: bool,
    /// Borders whose sides differ: one even-odd ring per color.
    ring: Vec<Retained<CAShapeLayer>>,
    /// Image-only layers and fit state (image views only).
    image: Option<Box<ImageDecor>>,
    /// Layered shadows, gradients, outline, filters: boxed once a view has
    /// one, since most views have none and a view's state is allocated
    /// with its AppKit view.
    visual: Option<Box<crate::visual::Visual>>,
    /// What was applied last.
    shape: Option<Box<Shape>>,
    colors: Option<Colors>,
    /// The `mixBlendMode` set on the view's layer (`normal`: none).
    blend: nsh_core::BlendMode,
}

impl Decor {
    /// The `NSGlassEffectView.contentView` container when this decoration hosts
    /// active interactive Liquid Glass (macOS 27+).
    pub(crate) fn interactive_glass_content(&self) -> Option<&objc2_app_kit::NSView> {
        self.visual.as_ref()?.interactive_glass_content()
    }

    /// A shader draws instead of the children: their container's mask
    /// hides them ([`hide_children`]), and nothing else may take its place.
    pub(crate) fn hides_children(&self) -> bool {
        self.hidden
    }

    #[cfg(test)]
    pub(crate) fn picture_layer(&self) -> &CALayer {
        self.image.as_ref().unwrap().picture.as_deref().unwrap()
    }

    /// The image layer of an image view, made on first use (clipped on its
    /// own, so the view's layer can cast an unclipped shadow), with the
    /// picture layer inside it.
    fn image_layer(&mut self) -> Retained<CALayer> {
        let img = self.image.get_or_insert_with(Box::default);
        if let Some(l) = &img.image {
            return l.clone();
        }
        let l = CALayer::new();
        l.setMasksToBounds(true);
        let picture = CALayer::new();
        // SAFETY: an immutable Core Animation constant.
        picture.setContentsGravity(unsafe { kCAGravityResize });
        l.addSublayer(&picture);
        img.image = Some(l.clone());
        img.picture = Some(picture);
        // Shaped (and added to the view's layer) by the next `apply`.
        self.shape = None;
        l
    }

    /// Shows `image` (natural size `natural` in points), fading in over
    /// `fade` seconds. A finite animation rests on its last frame.
    pub(crate) fn set_image(&mut self, image: Option<(&Picture, (f32, f32))>, fade: f64) {
        self.image.get_or_insert_with(Box::default).contents = image.map(|(d, n)| (d.clone(), n));
        self.image_layer();
        let Some(layer) = self.image.as_deref().and_then(|i| i.picture.clone()) else {
            return;
        };
        let key = ns_string!("frames");
        layer.removeAnimationForKey(key);
        #[cfg(any(feature = "dev", test))]
        if let Some(img) = self.image.as_deref_mut() {
            img.fade_end = objc2_quartz_core::CACurrentMediaTime() + fade.max(0.0);
        }
        if fade > 0.0 {
            // A crossfade from what was shown (nothing or a placeholder).
            let transition = CATransition::animation();
            transition.setDuration(fade);
            // SAFETY: an immutable Core Animation constant.
            transition.setType(unsafe { kCATransitionFade });
            layer.addAnimation_forKey(&transition, Some(ns_string!("fade")));
        }
        quiet(|| {
            self.show_contents();
            self.fit_contents();
        });
        let Some(img) = self.image.as_deref() else {
            return;
        };
        let Some((decoded, _)) = &img.contents else {
            return;
        };
        if img.tint.is_none()
            && let Some(values) = decoded.animation_objects()
        {
            let times: Vec<Retained<NSNumber>> = decoded
                .key_times
                .iter()
                .map(|t| NSNumber::new_f64(*t))
                .collect();
            let animation = CAKeyframeAnimation::animationWithKeyPath(Some(ns_string!("contents")));
            // SAFETY: an array of IOSurfaces or CGImages, valid `contents` values.
            unsafe { animation.setValues(Some(&NSArray::from_retained_slice(&values))) };
            animation.setKeyTimes(Some(&NSArray::from_retained_slice(&times)));
            // SAFETY: an immutable Core Animation constant.
            animation.setCalculationMode(unsafe { kCAAnimationDiscrete });
            animation.setDuration(decoded.duration);
            if decoded.plays == 0 {
                animation.setRepeatCount(f32::INFINITY);
            } else {
                animation.setRepeatCount(decoded.plays as f32);
                // Leave the last frame on the model layer when Core Animation
                // removes the animation. Tint masks still use the first frame.
                quiet(|| {
                    // SAFETY: each value is an IOSurface or a CGImage, valid layer contents.
                    unsafe { layer.setContents(values.last().map(|frame| &**frame)) };
                });
            }
            layer.addAnimation_forKey(&animation, Some(key));
        }
    }

    /// Whether its image still fades in ([`Decor::set_image`]). Core
    /// Animation runs the fade on its own clock, and leaves a transition
    /// that ended on the layer until something commits again: an idle
    /// app's still lists it seconds later. So the time it ends is kept.
    #[cfg(any(feature = "dev", test))]
    pub(crate) fn fading(&self) -> bool {
        self.image
            .as_deref()
            .is_some_and(|i| objc2_quartz_core::CACurrentMediaTime() < i.fade_end)
    }

    /// Puts the image into the picture layer, or into the tint mask.
    fn show_contents(&self) {
        let Some(img) = self.image.as_deref() else {
            return;
        };
        let Some(layer) = &img.picture else { return };
        let target = match &img.tint {
            Some((_, tint)) => {
                // SAFETY: clearing the contents.
                unsafe { layer.setContents(None) };
                match tint.mask() {
                    Some(mask) => mask,
                    None => return,
                }
            }
            None => layer.clone(),
        };
        // The mask shares the picture's own store too: no per-view copy.
        let contents = img.contents.as_ref().map(|(d, _)| d.contents_object());
        // SAFETY: a CGImage or IOSurface is a valid `contents` object.
        unsafe { target.setContents(contents.as_deref()) };
    }

    /// How an image view fits its image.
    pub(crate) fn resize_mode(&self) -> ResizeMode {
        self.image
            .as_deref()
            .map_or(ResizeMode::default(), |i| i.mode)
    }

    /// How an image view fits its image (`objectFit`), where it places
    /// it (`objectPosition`) and how it scales its pixels (`imageRendering`).
    pub(crate) fn set_fit(
        &mut self,
        mode: ResizeMode,
        position: ObjectPosition,
        rendering: ImageRendering,
    ) {
        let img = self.image.get_or_insert_with(Box::default);
        if img.mode != mode
            || img.position != position
            || img.rendering != rendering
            || img.image.is_none()
        {
            img.mode = mode;
            img.position = position;
            img.rendering = rendering;
            self.image_layer();
            quiet(|| self.fit_contents());
        }
    }

    /// Frames the picture layer (and the tint in it) where the resize mode
    /// and the position put the image in the image layer, which crops what
    /// reaches outside: `center` shows the image at its natural size,
    /// `scale-down` too unless it is larger than the view (then it is
    /// shrunk to fit), as CSS's `object-fit`.
    fn fit_contents(&self) {
        let Some(img) = self.image.as_deref() else {
            return;
        };
        let (Some(layer), Some(picture)) = (&img.image, &img.picture) else {
            return;
        };
        let bounds = layer.bounds().size;
        let natural = img.contents.as_ref().map(|(d, n)| (d, *n));
        let (w, h) = natural.map_or((0.0, 0.0), |(_, n)| n);
        let fitted = img.mode.fit(
            size(px(w), px(h)),
            size(px(bounds.width as f32), px(bounds.height as f32)),
            img.position,
        );
        let frame = CGRect::new(
            CGPoint::new(fitted.origin.x.0 as CGFloat, fitted.origin.y.0 as CGFloat),
            CGSize::new(
                fitted.size.width.0 as CGFloat,
                fitted.size.height.0 as CGFloat,
            ),
        );
        // SAFETY: immutable Core Animation constants.
        let filter = unsafe {
            if img.rendering.is_pixelated() {
                kCAFilterNearest
            } else {
                kCAFilterLinear
            }
        };
        picture.setMagnificationFilter(filter);
        if let Some(mask) = img.tint.as_ref().and_then(|(_, t)| t.mask()) {
            mask.setMagnificationFilter(filter);
        }
        picture.setFrame(frame);
        // Pixels per point of the decoded image at its natural size.
        let scale = natural.map_or(1.0, |(d, (w, _))| {
            if w > 0.0 {
                d.pixel_width() as CGFloat / w as CGFloat
            } else {
                1.0
            }
        });
        picture.setContentsScale(scale.max(0.01));
        if let Some((_, tint)) = &img.tint {
            let inner = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);
            tint.setFrame(inner);
            if let Some(mask) = tint.mask() {
                mask.setFrame(inner);
                mask.setContentsScale(scale.max(0.01));
            }
        }
    }

    /// Shows the image in a single color (`tintColor`), or as is.
    fn set_tint(&mut self, tint: Option<Color>) {
        let Some((layer, current_tint)) = self
            .image
            .as_deref()
            .and_then(|i| Some((i.picture.clone()?, i.tint.clone())))
        else {
            return;
        };
        match (tint, current_tint) {
            (Some(color), Some((current, t))) => {
                if color != current {
                    t.setBackgroundColor(cg_color(color).as_deref());
                    if let Some(img) = self.image.as_deref_mut() {
                        img.tint = Some((color, t));
                    }
                }
            }
            (Some(color), None) => {
                let t = CALayer::new();
                t.setBackgroundColor(cg_color(color).as_deref());
                let mask = CALayer::new();
                // SAFETY: an immutable Core Animation constant.
                mask.setContentsGravity(unsafe { kCAGravityResize });
                // SAFETY: a fresh mask layer owned by the tint layer.
                unsafe { t.setMask(Some(&mask)) };
                layer.addSublayer(&t);
                // A tinted image does not animate its frames.
                layer.removeAnimationForKey(ns_string!("frames"));
                if let Some(img) = self.image.as_deref_mut() {
                    img.tint = Some((color, t));
                }
                self.show_contents();
            }
            (None, Some((_, t))) => {
                t.removeFromSuperlayer();
                if let Some(img) = self.image.as_deref_mut() {
                    img.tint = None;
                }
                self.show_contents();
            }
            (None, None) => {}
        }
    }

    /// Sets the background color: the fill layer's if there is one.
    fn set_background(&self, layer: &CALayer, color: Color) {
        match &self.fill {
            Some(fill) => fill.setFillColor(cg_color(color).as_deref()),
            None => layer.setBackgroundColor(cg_color(color).as_deref()),
        }
    }

    /// Sets the colors of the border layers [`Decor::shape`] made.
    fn set_border_colors(&self, layer: &CALayer, container: Option<&CALayer>, b: &Borders) {
        if let Some(s) = &self.stroke {
            s.setStrokeColor(cg_color(b.colors[0]).as_deref());
        }
        for (i, r) in self.ring.iter().enumerate() {
            let color = cg_color(b.colors[i]);
            if b.style == BorderStyle::Solid {
                r.setStrokeColor(None);
                r.setFillColor(color.as_deref());
            } else {
                r.setFillColor(None);
                r.setStrokeColor(color.as_deref());
            }
        }
        let border_layer = container.unwrap_or(layer);
        if border_layer.borderWidth() > 0.0 {
            border_layer.setBorderColor(cg_color(b.colors[0]).as_deref());
        }
    }

    /// Shapes the layers of `view` after `s` at its current size.
    #[allow(clippy::too_many_arguments)]
    fn shape(
        &mut self,
        view: &NshView,
        layer: &CALayer,
        container: Option<&CALayer>,
        kind: Kind,
        s: &ViewState,
        shape: &Shape,
    ) {
        let style = s.style();
        let size = CGSize::new(shape.size.0 as CGFloat, shape.size.1 as CGFloat);
        let (w, h) = shape.size;
        let local = CGRect::new(CGPoint::ZERO, size);
        let raw = style.radii();
        let radii = shape.radii;
        let borders = s.borders();
        let glass_layer = view.glass_layer();
        let paint = glass_layer.as_deref().unwrap_or(layer);
        let clips = shape.clips;
        // Sides that differ are drawn as rings; equal sides by the layer's
        // border or a stroke.
        let uniform = borders.uniform().filter(|_| borders.is_visible());
        let ring = uniform.is_none() && borders.is_visible();
        let border = uniform.is_some();
        let dashed = borders.style != BorderStyle::Solid;

        // Corners sharing one radius are drawn by the layer itself. Scroll
        // views always do so (a mask on their container would scroll): the
        // largest radius stands in for the others.
        let shared = shared(&raw).or_else(|| {
            (kind == Kind::Scroll).then(|| raw.to_array().into_iter().fold(0.0, |m, r| r.0.max(m)))
        });

        // Text draws into the layer's own contents, below every sublayer:
        // it cannot have a fill layer, so its odd corners clip it instead.
        let border_behind = kind == Kind::View && !clips;
        let stroke = border && (shared.is_none() || border_behind || dashed);
        // Core Animation's continuous corners differ slightly from the
        // shared outline (`nsh_core::shape`): a stroke drawn along the
        // latter gets its background from the same outline. A backdrop
        // blur is a subview, above the layer's own background: the
        // background moves to a fill layer above the blur.
        // An opaque background under outer box shadows moves to the fill
        // layer too: above the shadows, it hides them inside the box, and
        // they need no mask (`visual.rs`).
        let covers_shadows = crate::visual::has_outer_shadow(style)
            && style.background_color.0 & 0xff == 0xff
            && s.anim().background.is_none();
        let fill = (shared.is_none()
            || (raw.continuous && stroke)
            || crate::visual::has_backdrop(style)
            || covers_shadows)
            && kind != Kind::Text;

        // Corners of the layer itself. Core Animation draws nothing for a
        // radius over half the short side (`rounded-full` is 9999). Empty
        // views get none: in-process renderings draw an empty layer's
        // background as the corners of its radius (list cells the core
        // never placed are 0 × 0 at their parent's origin).
        let half = w.min(h).max(0.0) / 2.0;
        let r = shared.map_or(0.0, |r| r.min(half)) as CGFloat;
        // Continuous corners need about 1.53 times their radius of straight
        // edge; past that Core Animation draws them with stray edges (in
        // process renderings): a circle or a pill is circular anyway.
        let continuous = raw.continuous && (r as f32) * 1.528 <= half;
        set_corners(layer, r, continuous);

        // Background.
        match (fill, &self.fill) {
            (true, None) => {
                let f = CAShapeLayer::new();
                f.setZPosition(BEHIND);
                paint.insertSublayer_atIndex(&f, 0);
                self.fill = Some(f);
                layer.setBackgroundColor(None);
            }
            (false, Some(f)) => {
                f.removeFromSuperlayer();
                self.fill = None;
            }
            _ => {}
        }
        if let Some(f) = &self.fill {
            f.setFrame(local);
            f.setPath(Some(&rounded(local, radii)));
        }

        // Border: a stroke behind the children or for odd corners, else the
        // layer's own (on the container when there is one, so the children
        // do not cover it).
        match (stroke, &self.stroke) {
            (true, None) => {
                let st = CAShapeLayer::new();
                st.setFillColor(None);
                paint.addSublayer(&st);
                self.stroke = Some(st);
            }
            (false, Some(st)) => {
                st.removeFromSuperlayer();
                self.stroke = None;
            }
            _ => {}
        }
        let bw = uniform.map_or(0.0, |(w, _)| w.0);
        if let Some(st) = &self.stroke {
            st.setZPosition(if border_behind {
                BORDER_BEHIND
            } else {
                IN_FRONT
            });
            st.setFrame(local);
            st.setPath(Some(&rounded(
                inset(local, (bw / 2.0) as CGFloat),
                radii.inset(px(bw / 2.0)),
            )));
            st.setLineWidth(bw as CGFloat);
            set_dashes(st, borders.style, bw);
        }
        self.set_ring(paint, ring.then_some(&borders), local, radii, border_behind);
        let ca_border = border && !stroke;
        let width = if ca_border { bw as CGFloat } else { 0.0 };
        let border_layer = container.unwrap_or(layer);
        if container.is_some() {
            layer.setBorderWidth(0.0);
        }
        border_layer.setBorderWidth(width);

        // Clipping: by the container when there is one, else by the view's
        // own layer (never an image view's: its image layer clips).
        let clip_layer = match kind {
            Kind::Image => None,
            _ => Some(container.unwrap_or(layer)),
        };
        if let Some(c) = container {
            set_corners(c, r, continuous);
            layer.setMasksToBounds(false);
            // SAFETY: clearing the mask (the container clips).
            unsafe { layer.setMask(None) };
        }
        if kind == Kind::Image {
            layer.setMasksToBounds(false);
        }
        // A text view with odd corners is masked even when it does not clip.
        let masks = shared.is_none() && (clips || kind == Kind::Text);
        // A text that does not clip leaves its layer unclipped: it draws in
        // a content layer of its own no larger than what it shows (`view.rs`
        // `desired_content_bounds`, past its box only for a `nowrap` line,
        // which shows there as a leaf text's does). Every clipping layer is
        // a scissor rectangle of the window server's render pass: a dense
        // table of interactive text cells on a large display made over a
        // thousand, past what the GPU allows, and the window flashed
        // (#5335).
        if let Some(cl) = clip_layer {
            cl.setMasksToBounds(clips && shared.is_some());
            let mask = if masks {
                Some(shape_mask(&mut self.mask, local, radii))
            } else {
                self.mask = None;
                None
            };
            // A scroll view's fading edges mask its container in place of
            // a clip shape, which it never has (it takes one radius).
            let fade = container.and_then(|_| crate::scroll::fade_mask(s));
            let mask: Option<&CALayer> = mask.as_deref().map(|m| &**m).or(fade.as_deref());
            set_clip_mask(cl, mask, self.hidden && container.is_some());
        }

        // Image content follows the view's shape.
        self.set_tint(shape.tint.filter(|_| kind == Kind::Image));
        if let Some(image) = self.image.as_deref().and_then(|i| i.image.as_ref()) {
            image.setFrame(local);
            set_corners(image, r, continuous);
            if shared.is_some() {
                // SAFETY: clearing the mask.
                unsafe { image.setMask(None) };
            } else {
                let m = CAShapeLayer::new();
                m.setPath(Some(&rounded(local, radii)));
                // SAFETY: a fresh mask layer, owned by the image layer.
                unsafe { image.setMask(Some(&m)) };
            }
            if image.superlayer().is_none() {
                image.setZPosition(BEHIND + 0.5);
                paint.addSublayer(image);
            }
            self.fit_contents();
        }

        // A shader's or a GPU view's frames fill the view's shape, as a
        // background does (clipped even when the children are not).
        let fills = [
            s.shader.as_ref().filter(|s| s.fills()).map(|s| s.layer()),
            s.gpu.as_ref().map(|g| g.layer()),
        ];
        for l in fills.into_iter().flatten() {
            l.setFrame(local);
            set_corners(l, r, continuous);
            if shared.is_some() {
                // SAFETY: clearing the mask.
                unsafe { l.setMask(None) };
            } else {
                let m = CAShapeLayer::new();
                m.setPath(Some(&rounded(local, radii)));
                // SAFETY: a fresh mask layer, owned by the frames' layer.
                unsafe { l.setMask(Some(&m)) };
            }
            if l.superlayer().is_none() {
                paint.addSublayer(l);
            }
        }

        sync_drop_shadow(layer, style);
        let covered = covers_shadows && kind != Kind::Text;
        // The corner mask sits on the view's own layer when there is no
        // container: the visual masks that layer too, and chains its masks
        // under this one.
        let corner: Option<&CALayer> = self
            .mask
            .as_deref()
            .filter(|_| clip_layer.is_some() && container.is_none())
            .map(|m| &**m);
        if corner.is_none()
            && let Some(m) = &self.mask
            && m.mask().is_some()
        {
            // The shape masked the layer with the visual's mask (a gradient
            // or clip shape) until a container took it over: the visual
            // would make it the layer's mask too, and a layer is the mask of
            // one layer only.
            // SAFETY: clearing the mask of the decoration's own shape.
            unsafe { m.setMask(None) };
        }
        // The size a running layout animation takes the box to.
        let heading = s
            .live
            .as_ref()
            .and_then(|l| l.frame_target())
            .map(|to| CGSize::new(to.size.width.0 as CGFloat, to.size.height.0 as CGFloat));
        match &mut self.visual {
            Some(visual) => visual.apply(
                view,
                layer,
                s,
                local,
                radii,
                kind,
                covered,
                shape.opaque,
                corner,
                heading,
            ),
            None => {
                let mut visual = crate::visual::Visual::default();
                visual.apply(
                    view,
                    layer,
                    s,
                    local,
                    radii,
                    kind,
                    covered,
                    shape.opaque,
                    corner,
                    heading,
                );
                if !visual.is_empty() {
                    self.visual = Some(Box::new(visual));
                }
            }
        }
    }

    /// Draws borders with differing sides: a filled ring for solid borders,
    /// or a stroke per side for patterns, masked to the sides' parts of the box
    /// (`nsh_platform_apple::border_parts`).
    fn set_ring(
        &mut self,
        layer: &CALayer,
        borders: Option<&Borders>,
        local: CGRect,
        radii: CornerRadii,
        behind: bool,
    ) {
        let Some(b) = borders else {
            for r in self.ring.drain(..) {
                r.removeFromSuperlayer();
            }
            return;
        };
        let [top, right, bottom, left] = b.widths.to_array().map(|w| w.0 as CGFloat);
        let ring = ring_path(local, radii, [top, right, bottom, left]);
        let same_color = b.colors.iter().all(|&c| c == b.colors[0]);
        let count = if same_color && b.style == BorderStyle::Solid {
            1
        } else {
            4
        };
        while self.ring.len() > count {
            if let Some(r) = self.ring.pop() {
                r.removeFromSuperlayer();
            }
        }
        while self.ring.len() < count {
            let r = CAShapeLayer::new();
            // SAFETY: an immutable Core Animation constant.
            r.setFillRule(unsafe { kCAFillRuleEvenOdd });
            layer.addSublayer(&r);
            self.ring.push(r);
        }
        let (w, h) = (local.size.width, local.size.height);
        let widths = [top, right, bottom, left];
        let solid = b.style == BorderStyle::Solid;
        for (i, r) in self.ring.iter().enumerate() {
            r.setZPosition(if behind { BORDER_BEHIND } else { IN_FRONT });
            r.setFrame(local);
            if solid {
                // The sides of one color share the layer of the first: no
                // seam where they meet.
                let first = count == 1 || (0..i).all(|k| b.colors[k] != b.colors[i]);
                r.setPath(Some(&ring));
                r.setHidden(!first);
                if !first {
                    continue;
                }
            } else {
                // Stroke each side at its own width, then keep only its
                // part. Merely dashing the filled ring has no effect.
                let width = b.widths.to_array()[i].0;
                r.setHidden(width <= 0.0);
                if width <= 0.0 {
                    continue;
                }
                r.setPath(Some(&side_stroke(local, radii, i, width)));
                r.setLineWidth(width as CGFloat);
                set_dashes(r, b.style, width);
            }
            if count == 1 {
                // SAFETY: clearing the mask.
                unsafe { r.setMask(None) };
                continue;
            }
            let path = if solid {
                let color = b.colors[i];
                parts_path(w, h, widths, (i..4).filter(|&j| b.colors[j] == color))
            } else {
                parts_path(
                    w,
                    h,
                    border_parts::pattern_widths(widths),
                    std::iter::once(i),
                )
            };
            let mask = CAShapeLayer::new();
            mask.setFrame(local);
            mask.setPath(Some(&path));
            // SAFETY: a fresh mask layer owned by the ring layer.
            unsafe { r.setMask(Some(&mask)) };
        }
    }
}

/// Square sides use an open line: a closed rectangle would double back
/// over itself on a one-point separator, filling the dash gaps.
fn side_stroke(
    rect: CGRect,
    radii: CornerRadii,
    side: usize,
    width: f32,
) -> CFRetained<CGMutablePath> {
    let half = width as CGFloat / 2.0;
    if radii.to_array().iter().any(|r| r.0 > 0.0) {
        return rounded(inset(rect, half), radii.inset(px(width / 2.0)));
    }
    let (w, h) = (rect.size.width, rect.size.height);
    let (start, end) = match side {
        0 => ((0.0, half), (w, half)),
        1 => ((w - half, 0.0), (w - half, h)),
        2 => ((w, h - half), (0.0, h - half)),
        _ => ((half, h), (half, 0.0)),
    };
    let path = CGMutablePath::new();
    // SAFETY: a valid mutable path and a null transform.
    unsafe {
        CGMutablePath::move_to_point(Some(&path), std::ptr::null(), start.0, start.1);
        CGMutablePath::add_line_to_point(Some(&path), std::ptr::null(), end.0, end.1);
    }
    path
}

/// Clips the children with `mask` (corners of different radii) or none on
/// `cl`, the layer that clips them, unless a shader `hides` them: their
/// container keeps the mask that hides them ([`hide_children`]).
fn set_clip_mask(cl: &CALayer, mask: Option<&CALayer>, hides: bool) {
    if !hides {
        // SAFETY: a mask layer owned by this decoration (or none).
        unsafe { cl.setMask(mask) };
    }
}

/// Hides `view`'s children while a shader draws instead of them
/// ([`crate::shader`]): an empty mask on their container (AppKit hit-tests
/// views, so they keep their clicks), which clipping leaves in place.
/// Shown again, the view is shaped anew and its own clip comes back.
pub(crate) fn hide_children(view: &NshView, hidden: bool) {
    {
        let mut state = view.state_mut();
        if state.decor().is_some_and(|d| d.hidden) == hidden {
            return;
        }
        let decor = state.decor_mut();
        decor.hidden = hidden;
        if !hidden {
            decor.shape = None;
        }
    }
    if !hidden {
        apply(view);
        return;
    }
    if let Some(layer) = view.ensure_container().layer() {
        let mask = CALayer::new();
        // SAFETY: a fresh, empty mask layer owned by the container's layer.
        quiet(|| unsafe { layer.setMask(Some(&mask)) });
    }
}

/// Sets the shadow of `style`'s `drop-shadow()` on the view's own layer.
fn sync_drop_shadow(layer: &CALayer, style: &ViewStyle) {
    if let Some((x, y, blur, color)) = crate::visual::drop_shadow(style) {
        // `drop-shadow()`: follows the content's shape (no path).
        layer.setShadowColor(cg_color(Color(color.0 | 0xff)).as_deref());
        layer.setShadowOpacity((color.0 & 0xff) as f32 / 255.0);
        layer.setShadowOffset(CGSize::new(x as CGFloat, y as CGFloat));
        layer.setShadowRadius(blur as CGFloat / 2.0);
        layer.setShadowPath(None);
    } else {
        layer.setShadowOpacity(0.0);
        layer.setShadowPath(None);
    }
}

/// AppKit clears a view layer's `shadowOpacity` when its appearance changes
/// (`-[NSView _viewDidChangeAppearance:]`); re-apply the view's `drop-shadow()`
/// without waiting for a shape change that the decor cache would skip.
pub(crate) fn apply_drop_shadow(view: &NshView) {
    if let Some(layer) = view.ns().layer() {
        sync_drop_shadow(&layer, view.state().style());
    }
}

/// Applies a view's decoration (background, corners, borders, shadows,
/// clipping, effects) to its layers. Cheap when nothing changed.
pub(crate) fn apply(view: &NshView) {
    let Some(layer) = view.ns().layer() else {
        return;
    };
    // Move the children while both parents are still in the window: tearing
    // down an outgoing backdrop first resigns a descendant field's editor.
    if view.has_glass_content() && !crate::visual::uses_glass_content(&view.state()) {
        quiet(|| view.set_glass_content(None));
    }
    let kind = Kind::of(&view.state());
    // A view that clips its children and draws outside its box (a shadow,
    // an outline) clips them in a container instead; so does one with a
    // clip path, whose mask takes the view's own layer, and one whose
    // children a shared element's move scales, by their container's
    // sublayer transform ([`NshView::moved`]).
    let needs_container = {
        let s = view.state();
        kind == Kind::View
            && s.clips()
            && (crate::visual::draws_outside(s.style())
                || s.style().clip_path().is_some()
                || s.content_scale().is_some())
    };
    if needs_container && view.container_view().is_none() {
        view.ensure_container();
    }
    let container = view.container_view().and_then(|c| c.layer());
    let mut guard = view.state_mut();
    let state = &mut *guard;
    let shape = shape_of(state, kind);
    let borders = state.borders();
    let colors = Colors {
        background: state.background(),
        borders: borders.colors,
    };
    let reshape = state.decor().and_then(|d| d.shape.as_deref()) != Some(&shape);
    // `mixBlendMode` goes on the view's own layer, which composites its
    // content layer, fill layers and the container clipped children live
    // in as one with what is behind it: a view that gains or loses either
    // keeps the filter where it is (the view's layer stays the outermost).
    let blend = state.style().blend_mode;
    let blend_changed = state.decor().map_or(Default::default(), |d| d.blend) != blend;
    if !reshape && state.decor().and_then(|d| d.colors) == Some(colors) && !blend_changed {
        return;
    }
    quiet(|| {
        if reshape {
            // The decoration is taken out of the state it reads.
            let mut d = state.decor.take().unwrap_or_default();
            d.shape(view, &layer, container.as_deref(), kind, state, &shape);
            state.decor = Some(d);
        }
        let d = state.decor_mut();
        d.set_background(&layer, colors.background);
        d.set_border_colors(&layer, container.as_deref(), &borders);
        if blend_changed {
            crate::visual::set_blend(&layer, blend);
        }
    });
    let decor = state.decor_mut();
    decor.shape = Some(Box::new(shape));
    decor.colors = Some(colors);
    decor.blend = blend;
    // Reparent only when AppKit actually gained or lost glass. Moving a view
    // can call its window hooks, so release the state borrow before doing it.
    let glass = if reshape && !view.has_glass_content() && crate::visual::uses_glass_content(state)
    {
        state
            .decor()
            .and_then(|d| d.visual.as_ref())
            .and_then(|v| v.glass_content())
            .map(Retained::from)
    } else {
        None
    };
    drop(guard);
    if let Some(content) = glass {
        quiet(|| view.set_glass_content(Some(content)));
    }
    // Text leaves in a box that gained a backdrop become views above it
    // (`NshView::takes_leaves`).
    if reshape && view.has_leaves() && view.has_backdrop() {
        view.materialize_leaves();
    }
    if kind == Kind::Image {
        // An image decodes at its view's size, once that is known.
        crate::image::resume(view);
    }
}

/// Whether `s` draws nothing on its view's own layer: no background,
/// border, outline, effects, glass, backdrop, clipping or blending (#2066).
pub(crate) fn bare(s: &ViewState) -> bool {
    bare_style(s.style())
        && !s.clips()
        && s.anim().background.is_none()
        && s.anim().border_color.is_none()
        && s.shader.is_none()
        && s.gpu.is_none()
}

/// What [`bare`] asks of the style alone.
pub(crate) fn bare_style(style: &ViewStyle) -> bool {
    undecorated(style)
        && !style.overflow_hidden
        && !style.borders.is_visible()
        && style.background_color.is_transparent()
}

/// No outline, effects, glass, tint, clip path or blend mode, none of which
/// a leaf's layer shows.
fn undecorated(style: &ViewStyle) -> bool {
    style.outline.width.0 <= 0.0
        && style.effects.is_none()
        && style.glass_effect == Default::default()
        && style.macos_backdrop.is_none()
        && style.tint_color.is_none()
        && style.clip_path().is_none()
        && style.blend_mode == Default::default()
}

/// [`bare`] but for what a leaf's box draws itself (#2066): a clip, a
/// solid background and corners sharing one radius, which its `CALayer`
/// carries as `masksToBounds`, `backgroundColor` and `cornerRadius`
/// ([`box_paint`]), and a plain border ([`box_border`]). Other borders,
/// shadows, gradients and the rest need its view.
pub(crate) fn boxable(s: &ViewState) -> bool {
    boxable_style(s.style())
        && s.anim().background.is_none()
        && s.anim().border_color.is_none()
        && s.shader.is_none()
        && s.gpu.is_none()
}

/// What [`boxable`] asks of the style alone.
pub(crate) fn boxable_style(style: &ViewStyle) -> bool {
    undecorated(style)
        && shared(&style.radii()).is_some()
        && (!style.borders.is_visible() || plain_border(style, false).is_some())
}

/// What a leaf's box shows of a [`boxable`] view `w` × `h` points large:
/// its background and its corner radius, circular or continuous, as
/// [`Decor::shape`] sets them on a view's own layer.
pub(crate) fn box_paint(s: &ViewState, w: f32, h: f32) -> BoxPaint {
    let style = s.style();
    let raw = style.radii();
    let half = w.min(h).max(0.0) / 2.0;
    let r = shared(&raw).map_or(0.0, |r| r.min(half).max(0.0));
    BoxPaint {
        background: style.background_color,
        radius: r,
        continuous: raw.continuous && r * 1.528 <= half,
    }
}

/// What [`box_paint`] gives a box (a new layer shows the default: nothing).
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub(crate) struct BoxPaint {
    pub(crate) background: Color,
    pub(crate) radius: f32,
    pub(crate) continuous: bool,
}

impl BoxPaint {
    /// Sets what changed from `old` on `layer`.
    pub(crate) fn write(self, old: BoxPaint, layer: &CALayer) {
        if self.background != old.background {
            layer.setBackgroundColor(cg_color(self.background).as_deref());
        }
        if self.radius != old.radius || self.continuous != old.continuous {
            set_corners(layer, self.radius as CGFloat, self.continuous);
        }
    }
}

/// A border a leaf's box draws: one solid side, or two facing ones, of one
/// color (a row's `border-b`, a table's rules), each a plain layer filled
/// with the color. Sides that meet are one shape, as two layers would show
/// a seam between device pixels. A ring's shape layer costs Core Animation a path to
/// encode and rasterize, and its view a backing layer and an `NSView` in
/// the hierarchy; a page of ruled rows has one of each per row.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct BoxBorder {
    /// Top, right, bottom, left; 0 for a side that draws nothing.
    widths: [f32; 4],
    color: Color,
    /// Drawn over the children, as [`Decor::shape`] does where they are
    /// clipped.
    in_front: bool,
}

/// The visible border of `s` a box can draw ([`BoxBorder`]), if it is one.
pub(crate) fn box_border(s: &ViewState) -> Option<BoxBorder> {
    plain_border(s.style(), s.clips())
}

/// The visible border of `style` if a box can draw it. Not one whose color
/// may animate, which its view's layer shows.
fn plain_border(style: &ViewStyle, in_front: bool) -> Option<BoxBorder> {
    let b = &style.borders;
    if !b.is_visible()
        || b.style != BorderStyle::Solid
        || style.animation.is_some()
        || style.transition.is_some()
        || shared(&style.radii()).is_none_or(|r| r > 0.0)
    {
        return None;
    }
    let widths = b.widths.to_array().map(|w| w.0.max(0.0));
    let [top, right, bottom, left] = widths.map(|w| w > 0.0);
    if (top || bottom) && (left || right) {
        return None;
    }
    let mut colors = (0..4).filter(|&i| widths[i] > 0.0).map(|i| b.colors[i]);
    let color = colors.next()?;
    colors.all(|c| c == color).then_some(BoxBorder {
        widths,
        color,
        in_front,
    })
}

/// The layers a box shows its border with ([`BoxBorder`]), and what they
/// show.
#[derive(Default)]
pub(crate) struct BoxSides {
    shown: Option<(BoxBorder, (f32, f32))>,
    layers: Vec<Retained<CALayer>>,
}

impl BoxSides {
    /// Shows `border` (none: takes its layers out) in `host`, a box
    /// `w` × `h` points large.
    pub(crate) fn show(&mut self, border: Option<BoxBorder>, host: &CALayer, w: f32, h: f32) {
        let next = border.map(|b| (b, (w, h)));
        if self.shown == next {
            return;
        }
        self.shown = next;
        let Some(b) = border else {
            return self.clear();
        };
        let [top, right, bottom, left] = b.widths;
        // Facing sides share a box smaller than both: no pixel is painted
        // twice, which a translucent color would show.
        let (top, left) = (top.min(h), left.min(w));
        let (bottom, right) = (bottom.min(h - top), right.min(w - left));
        let sides = [
            (0.0, 0.0, w, top),
            (w - right, 0.0, right, h),
            (0.0, h - bottom, w, bottom),
            (0.0, 0.0, left, h),
        ];
        let color = cg_color(b.color);
        let mut used = 0;
        for (x, y, w, h) in sides.into_iter().filter(|s| s.2 > 0.0 && s.3 > 0.0) {
            if used == self.layers.len() {
                let layer = CALayer::new();
                layer.setAnchorPoint(CGPoint::ZERO);
                host.addSublayer(&layer);
                self.layers.push(layer);
            }
            let layer = &self.layers[used];
            layer.setZPosition(if b.in_front { IN_FRONT } else { BORDER_BEHIND });
            layer.setBackgroundColor(color.as_deref());
            layer.setBounds(CGRect::new(
                CGPoint::ZERO,
                CGSize::new(w as CGFloat, h as CGFloat),
            ));
            layer.setPosition(CGPoint::new(x as CGFloat, y as CGFloat));
            used += 1;
        }
        for layer in self.layers.drain(used..) {
            layer.removeFromSuperlayer();
        }
    }

    /// Takes its layers out of the box, before the box's other layers go
    /// to its view's or the view draws the border itself.
    pub(crate) fn clear(&mut self) {
        self.shown = None;
        for layer in self.layers.drain(..) {
            layer.removeFromSuperlayer();
        }
    }
}

/// What shapes `s`'s layers.
fn shape_of(s: &ViewState, kind: Kind) -> Shape {
    let style = s.style();
    let (w, h) = (s.frame.size.width.0, s.frame.size.height.0);
    let borders = s.borders();
    Shape {
        kind,
        size: (w, h),
        opaque: crate::visual::opaque_background(s.background(), style, kind == Kind::Text),
        radii: style.radii().fit(size(px(w), px(h))),
        clips: s.clips(),
        widths: borders.widths,
        border_style: borders.style,
        one_color: borders.colors.iter().all(|&c| c == borders.colors[0]),
        border_visible: borders.is_visible(),
        tint: style.tint_color,
        outline: style.outline,
        effects: style.effects.clone(),
        glass: style.glass_effect,
        glass_tint: style.glass_tint_color,
        glass_interactive: style.glass_interactive,
        backdrop: style.macos_backdrop,
        shader: s.shader.as_ref().is_some_and(|s| s.fills()),
        gpu: s.gpu.is_some(),
    }
}

/// A view's style changed (`old` is the previous one): images decode again
/// when their filters changed (they apply to the pixels).
pub(crate) fn style_changed(view: &NshView, old: &ViewStyle) {
    let changed = {
        let s = view.state();
        s.kind == ViewKind::Image
            && old.effects.as_ref().map(|e| &e.filters)
                != s.style().effects.as_ref().map(|e| &e.filters)
    };
    if changed {
        crate::image::filters_changed(view);
    }
}

/// True if `backfaceVisibility: "hidden"` hides the view: its own
/// rotations turn it away (its ancestors' are not considered, as on
/// Android).
pub(crate) fn backface_away(state: &ViewState) -> bool {
    // The z axis's own component keeps its sign through translations and
    // a perspective, so it tells which way the face points.
    state.style().backface_hidden && state.transform().is_some_and(|t| t.0[10] < 0.0)
}

/// `color` as a Core Graphics color (`None` when transparent).
pub(crate) fn cg_color(color: Color) -> Option<CFRetained<CGColor>> {
    if color.is_transparent() {
        return None;
    }
    let (r, g, b, a) = color.to_f64();
    Some(CGColor::new_srgb(r, g, b, a))
}

/// A CGImage as an object (`contents` values).
pub(crate) fn image_object(image: &objc2_core_graphics::CGImage) -> Retained<AnyObject> {
    let ptr = image as *const objc2_core_graphics::CGImage as *mut AnyObject;
    // SAFETY: CF objects are Objective-C objects; retained for the result.
    unsafe { Retained::retain(ptr) }.expect("image")
}

/// An IOSurface as an object (`contents` values).
pub(crate) fn surface_object(surface: &objc2_io_surface::IOSurfaceRef) -> Retained<AnyObject> {
    let ptr = surface as *const objc2_io_surface::IOSurfaceRef as *mut AnyObject;
    // SAFETY: an IOSurfaceRef is an Objective-C object (`IOSurface`, toll-free
    // bridged); retained for the result.
    unsafe { Retained::retain(ptr) }.expect("surface")
}

/// Sets the dash pattern of a stroke `width` wide in `style`.
pub(crate) fn set_dashes(layer: &CAShapeLayer, style: BorderStyle, width: f32) {
    let w = width as f64;
    let pattern: Option<Retained<NSArray<NSNumber>>> = match style {
        BorderStyle::Solid => None,
        BorderStyle::Dashed => Some(NSArray::from_retained_slice(&[
            NSNumber::new_f64(w * 3.0),
            NSNumber::new_f64(w * 3.0),
        ])),
        // A tiny positive dash keeps Core Animation from dropping dots on
        // an open, straight path. Round caps supply the visible circle.
        BorderStyle::Dotted => Some(NSArray::from_retained_slice(&[
            NSNumber::new_f64(w * 0.001),
            NSNumber::new_f64(w * 2.0),
        ])),
    };
    layer.setLineDashPattern(pattern.as_deref());
    // SAFETY: immutable Core Animation constants.
    layer.setLineCap(unsafe {
        if style == BorderStyle::Dotted {
            kCALineCapRound
        } else {
            kCALineCapButt
        }
    });
}

fn shape_mask(
    slot: &mut Option<Retained<CAShapeLayer>>,
    rect: CGRect,
    radii: CornerRadii,
) -> Retained<CAShapeLayer> {
    let mask = slot.get_or_insert_with(CAShapeLayer::new).clone();
    mask.setFrame(rect);
    mask.setPath(Some(&rounded(rect, radii)));
    mask
}

/// `rect` shrunk by `d` on every side.
pub(crate) fn inset(rect: CGRect, d: CGFloat) -> CGRect {
    CGRect::new(
        CGPoint::new(rect.origin.x + d, rect.origin.y + d),
        CGSize::new(
            (rect.size.width - 2.0 * d).max(0.0),
            (rect.size.height - 2.0 * d).max(0.0),
        ),
    )
}

/// The area between the outer edge (corners `radii`) and the inner edge of
/// borders `[top, right, bottom, left]` wide, for an even-odd fill. Inner
/// corners are elliptical where the adjacent sides differ.
fn ring_path(rect: CGRect, radii: CornerRadii, widths: [CGFloat; 4]) -> CFRetained<CGMutablePath> {
    let [top, right, bottom, left] = widths;
    let [tl, tr, br, bl] = radii.to_array().map(|r| r.0 as CGFloat);
    let inner = CGRect::new(
        CGPoint::new(rect.origin.x + left, rect.origin.y + top),
        CGSize::new(
            rect.size.width - left - right,
            rect.size.height - top - bottom,
        ),
    );
    if inner.size.width <= 0.0 || inner.size.height <= 0.0 {
        return rounded(rect, radii);
    }
    // Without rounded corners, emit only the sides that have thickness: two
    // concentric rectangles share collinear edges on 0-width sides, which Core
    // Animation's Metal rasterizer antialiases into a 1px seam across cells at
    // fractional scroll offsets.
    if tl <= 0.0 && tr <= 0.0 && br <= 0.0 && bl <= 0.0 {
        let path = CGMutablePath::new();
        let (x0, y0, w, h) = (
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        );
        let add_rect = |x: CGFloat, y: CGFloat, rw: CGFloat, rh: CGFloat| {
            if rw > 0.0 && rh > 0.0 {
                // SAFETY: `path` is a live mutable path and the transform is null.
                unsafe {
                    CGMutablePath::add_rect(
                        Some(&path),
                        std::ptr::null(),
                        CGRect::new(CGPoint::new(x, y), CGSize::new(rw, rh)),
                    );
                }
            }
        };
        add_rect(x0, y0, w, top);
        add_rect(x0, y0 + h - bottom, w, bottom);
        add_rect(x0, y0 + top, left, h - top - bottom);
        add_rect(x0 + w - right, y0 + top, right, h - top - bottom);
        return path;
    }
    // (horizontal, vertical) radii of each inner corner.
    let corner = |r: CGFloat, h: CGFloat, v: CGFloat| ((r - h).max(0.0), (r - v).max(0.0));
    let corners = [
        corner(tl, left, top),
        corner(tr, right, top),
        corner(br, right, bottom),
        corner(bl, left, bottom),
    ];
    // One open flat edge opposite rounded corners (e.g. a closing cell with
    // `border-x border-b rounded-b`, or a header with `border-x border-t rounded-t`):
    // join the outer clockwise U and the inner counterclockwise U into one
    // closed U-polygon so no segment crosses the open span.
    if let Some(open) = open_u_side(widths, [tl, tr, br, bl]) {
        let outer_corners = [tl, tr, br, bl].map(|r| (r, r));
        if let Some(path) =
            joined_u_path(rect, outer_corners, inner, corners, radii.continuous, open)
        {
            return path;
        }
    }
    let path = rounded(rect, radii);
    add_outline(&path, inner, corners, radii.continuous, false);
    path
}

/// Returns the index `0..4` (`top`, `right`, `bottom`, `left`) when that side
/// and its two corners are zero while the other three sides have positive width.
fn open_u_side(widths: [CGFloat; 4], radii: [CGFloat; 4]) -> Option<usize> {
    let [top, right, bottom, left] = widths;
    let [tl, tr, br, bl] = radii;
    let candidates = [
        (
            top <= 0.0 && tl <= 0.0 && tr <= 0.0,
            right > 0.0 && bottom > 0.0 && left > 0.0,
        ),
        (
            right <= 0.0 && tr <= 0.0 && br <= 0.0,
            bottom > 0.0 && left > 0.0 && top > 0.0,
        ),
        (
            bottom <= 0.0 && br <= 0.0 && bl <= 0.0,
            left > 0.0 && top > 0.0 && right > 0.0,
        ),
        (
            left <= 0.0 && bl <= 0.0 && tl <= 0.0,
            top > 0.0 && right > 0.0 && bottom > 0.0,
        ),
    ];
    candidates
        .iter()
        .position(|&(is_open, rest_closed)| is_open && rest_closed)
}

/// Joins the 3-sided outer CW contour and inner CCW contour around `open`
/// (`0` = top, `1` = right, `2` = bottom, `3` = left) into a single U-polygon.
fn joined_u_path(
    outer: CGRect,
    outer_corners: [(CGFloat, CGFloat); 4],
    inner: CGRect,
    inner_corners: [(CGFloat, CGFloat); 4],
    continuous: bool,
    open: usize,
) -> Option<CFRetained<CGMutablePath>> {
    let path = CGMutablePath::new();
    add_open_u(&path, outer, outer_corners, continuous, false, open, true)?;
    add_open_u(&path, inner, inner_corners, continuous, true, open, false)?;
    CGMutablePath::close_subpath(Some(&path));
    Some(path)
}

/// Appends the 3 closed sides of `rect` (omitting side `open`) to `path`,
/// starting with `move_to` (`first_move`) or `line_to`.
fn add_open_u(
    path: &CGMutablePath,
    rect: CGRect,
    corners: [(CGFloat, CGFloat); 4],
    continuous: bool,
    reverse: bool,
    open: usize,
    first_move: bool,
) -> Option<()> {
    use nsh_core::{
        Corners, Point, Points,
        geometry::{bounds, point, size},
        shape::Segment,
    };
    let pt = |v: CGFloat| Points(v as f32);
    let b = bounds(
        point(pt(rect.origin.x), pt(rect.origin.y)),
        size(pt(rect.size.width), pt(rect.size.height)),
    );
    let [tl, tr, br, bl] = corners.map(|(h, v)| size(pt(h), pt(v)));
    let mut raw = Vec::with_capacity(14);
    nsh_core::shape::rounded_rect(
        b,
        Corners {
            top_left: tl,
            top_right: tr,
            bottom_right: br,
            bottom_left: bl,
        },
        continuous,
        reverse,
        &mut |s| {
            if !matches!(s, Segment::Close) {
                raw.push(s);
            }
        },
    );
    let Segment::Move(first) = *raw.first()? else {
        return None;
    };
    raw[0] = Segment::Line(first);
    let end_of = |s: Segment| match s {
        Segment::Move(p) | Segment::Line(p) => p,
        Segment::Cubic([_, _, p]) => p,
        Segment::Close => first,
    };
    let (x0, y0) = (b.origin.x.0, b.origin.y.0);
    let (x1, y1) = (x0 + b.size.width.0, y0 + b.size.height.0);
    let (cw_enter, cw_leave) = match open {
        0 => ((x0, y0), (x1, y0)),
        1 => ((x1, y0), (x1, y1)),
        2 => ((x1, y1), (x0, y1)),
        _ => ((x0, y1), (x0, y0)),
    };
    let (enter, leave) = if reverse {
        (cw_leave, cw_enter)
    } else {
        (cw_enter, cw_leave)
    };
    let near = |p: Point<Points>, q: (f32, f32)| {
        (p.x.0 - q.0).abs() <= 1e-3 && (p.y.0 - q.1).abs() <= 1e-3
    };
    let n = raw.len();
    let cut = (0..n).find(|&i| {
        matches!(raw[i], Segment::Line(to) if near(to, leave) && near(end_of(raw[(i + n - 1) % n]), enter))
    })?;
    let cg = |p: Point<Points>| (p.x.0 as CGFloat, p.y.0 as CGFloat);
    let p = Some(path);
    let m = std::ptr::null();
    let start = cg(end_of(raw[cut]));
    // SAFETY: `path` is a live mutable path and the transform is null.
    unsafe {
        if first_move {
            CGMutablePath::move_to_point(p, m, start.0, start.1);
        } else {
            CGMutablePath::add_line_to_point(p, m, start.0, start.1);
        }
        for step in 1..n {
            match raw[(cut + step) % n] {
                Segment::Move(to) | Segment::Line(to) => {
                    let (x, y) = cg(to);
                    CGMutablePath::add_line_to_point(p, m, x, y);
                }
                Segment::Cubic([c1, c2, to]) => {
                    let ((a, b), (c, d), (x, y)) = (cg(c1), cg(c2), cg(to));
                    CGMutablePath::add_curve_to_point(p, m, a, b, c, d, x, y);
                }
                Segment::Close => {}
            }
        }
    }
    Some(())
}

/// A rectangle with the corners `radii` (circular or continuous).
pub(crate) fn rounded(rect: CGRect, radii: CornerRadii) -> CFRetained<CGMutablePath> {
    let path = CGMutablePath::new();
    add_rounded(&path, rect, radii, false);
    path
}

/// Adds a rectangle with the corners `radii` to `path`, counterclockwise
/// with `reverse` (a hole under the non-zero rule).
pub(crate) fn add_rounded(path: &CGMutablePath, rect: CGRect, radii: CornerRadii, reverse: bool) {
    let corners = radii.to_array().map(|r| (r.0 as CGFloat, r.0 as CGFloat));
    add_outline(path, rect, corners, radii.continuous, reverse);
}

/// Adds `nsh_core::shape::rounded_rect` to `path`.
fn add_outline(
    path: &CGMutablePath,
    rect: CGRect,
    corners: [(CGFloat, CGFloat); 4],
    continuous: bool,
    reverse: bool,
) {
    use nsh_core::{
        Corners, Point, Points,
        geometry::{bounds, point, size},
        shape::Segment,
    };
    let pt = |v: CGFloat| Points(v as f32);
    let rect = bounds(
        point(pt(rect.origin.x), pt(rect.origin.y)),
        size(pt(rect.size.width), pt(rect.size.height)),
    );
    let [tl, tr, br, bl] = corners.map(|(h, v)| size(pt(h), pt(v)));
    let corners = Corners {
        top_left: tl,
        top_right: tr,
        bottom_right: br,
        bottom_left: bl,
    };
    let cg = |p: Point<Points>| (p.x.0 as CGFloat, p.y.0 as CGFloat);
    let p = Some(path);
    let m = std::ptr::null();
    nsh_core::shape::rounded_rect(rect, corners, continuous, reverse, &mut |s| {
        // SAFETY: a valid mutable path and a null transform.
        unsafe {
            match s {
                Segment::Move(to) => {
                    let (x, y) = cg(to);
                    CGMutablePath::move_to_point(p, m, x, y)
                }
                Segment::Line(to) => {
                    let (x, y) = cg(to);
                    CGMutablePath::add_line_to_point(p, m, x, y)
                }
                Segment::Cubic([c1, c2, to]) => {
                    let ((a, b), (c, d), (x, y)) = (cg(c1), cg(c2), cg(to));
                    CGMutablePath::add_curve_to_point(p, m, a, b, c, d, x, y)
                }
                Segment::Close => CGMutablePath::close_subpath(p),
            }
        }
    });
}

/// The radius every corner has, if they all have the same.
///
/// Corners where only some are rounded (`maskedCorners`) are drawn as
/// shapes too: in-process renderings (`renderInContext:`, the scripts'
/// screenshots) ignore `maskedCorners` and round every corner.
pub(crate) fn shared(radii: &CornerRadii) -> Option<f32> {
    let [a, b, c, d] = radii.to_array();
    (a == b && b == c && c == d).then_some(a.0)
}

/// Sets the corners of a layer that draws them itself: `r` on each,
/// circular or continuous.
pub(crate) fn set_corners(layer: &CALayer, r: CGFloat, continuous: bool) {
    layer.setCornerRadius(r);
    // SAFETY: immutable Core Animation constants.
    layer.setCornerCurve(unsafe {
        if continuous {
            kCACornerCurveContinuous
        } else {
            kCACornerCurveCircular
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels(layer: &CALayer, w: usize, h: usize) -> Vec<u8> {
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGImageAlphaInfo,
        };
        let space = CGColorSpace::new_device_rgb().unwrap();
        // SAFETY: CoreGraphics owns the bitmap; the copied slice remains
        // within the allocated h rows of w RGBA pixels.
        unsafe {
            let context = CGBitmapContextCreate(
                std::ptr::null_mut(),
                w,
                h,
                8,
                w * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0,
            )
            .unwrap();
            layer.renderInContext(&context);
            std::slice::from_raw_parts(
                CGBitmapContextGetData(Some(&context)).cast::<u8>(),
                w * h * 4,
            )
            .to_vec()
        }
    }

    #[test]
    fn single_side_patterns_have_gaps_and_solid_restores_the_fill() {
        for side in 0..4 {
            for style in [BorderStyle::Dashed, BorderStyle::Dotted] {
                let (w, h) = if side % 2 == 0 { (120, 1) } else { (1, 120) };
                let rect = CGRect::new(CGPoint::ZERO, CGSize::new(w as CGFloat, h as CGFloat));
                let layer = CALayer::new();
                layer.setFrame(rect);
                let mut decor = Decor::default();
                let mut border = Borders::NONE;
                match side {
                    0 => border.widths.top = px(1.0),
                    1 => border.widths.right = px(1.0),
                    2 => border.widths.bottom = px(1.0),
                    _ => border.widths.left = px(1.0),
                }
                border.style = style;
                quiet(|| {
                    decor.set_ring(&layer, Some(&border), rect, CornerRadii::default(), false);
                    decor.set_border_colors(&layer, None, &border);
                });
                let rgba = pixels(&layer, w, h);
                let painted = rgba.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count();
                assert!(
                    painted > 0 && painted < 100,
                    "side {side}, {style:?}: {painted} painted pixels"
                );
                border.style = BorderStyle::Solid;
                quiet(|| {
                    decor.set_ring(&layer, Some(&border), rect, CornerRadii::default(), false);
                    decor.set_border_colors(&layer, None, &border);
                });
                assert!(
                    pixels(&layer, w, h)
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|p| p[3] == 255)
                );
            }
        }
    }

    #[test]
    fn rounded_unequal_sides_keep_their_patterns() {
        let rect = CGRect::new(CGPoint::ZERO, CGSize::new(120.0, 80.0));
        let layer = CALayer::new();
        layer.setFrame(rect);
        let mut decor = Decor::default();
        let mut border = Borders::NONE;
        border.widths = Edges {
            top: px(4.0),
            right: px(2.0),
            bottom: px(6.0),
            left: px(3.0),
        };
        for style in [BorderStyle::Dashed, BorderStyle::Dotted] {
            border.style = style;
            quiet(|| {
                decor.set_ring(
                    &layer,
                    Some(&border),
                    rect,
                    CornerRadii::all(px(16.0)),
                    false,
                );
                decor.set_border_colors(&layer, None, &border);
            });
            let rgba = pixels(&layer, 120, 80);
            for side in 0..4 {
                let painted = (20..60)
                    .filter(|&i| {
                        let (x, y) = match side {
                            0 => (i, 2),
                            1 => (118, i),
                            2 => (i, 77),
                            _ => (1, i),
                        };
                        rgba[(y * 120 + x) * 4 + 3] > 128
                    })
                    .count();
                assert!(
                    painted > 0 && painted < 40,
                    "side {side}, {style:?}: {painted}"
                );
            }
        }
    }

    #[test]
    fn clipping_leaves_the_mask_that_hides_the_children() {
        let container = CALayer::new();
        let hiding = CALayer::new();
        // SAFETY: an empty mask layer owned by the container.
        unsafe { container.setMask(Some(&hiding)) };
        let shape = CAShapeLayer::new();
        let shape: &CALayer = &shape;
        set_clip_mask(&container, Some(shape), true);
        set_clip_mask(&container, None, true);
        assert!(container.mask().is_some_and(|m| *m == *hiding));
        // Shown again: the decoration's own clip.
        set_clip_mask(&container, Some(shape), false);
        assert!(container.mask().is_some_and(|m| *m == *shape));
        set_clip_mask(&container, None, false);
        assert!(container.mask().is_none());
    }

    /// Collects every line/curve chord `(from, to)` of `path` (`CloseSubpath`
    /// closes back to the subpath's `MoveToPoint`).
    fn path_chords(path: &CGMutablePath) -> Vec<((f64, f64), (f64, f64))> {
        use objc2_core_graphics::{CGPath, CGPathElement, CGPathElementType};

        struct Walk {
            chords: Vec<((f64, f64), (f64, f64))>,
            start: (f64, f64),
            cur: (f64, f64),
        }

        unsafe extern "C-unwind" fn visit(
            info: *mut std::ffi::c_void,
            element: std::ptr::NonNull<CGPathElement>,
        ) {
            // SAFETY: `info` points to `walk` on the stack below, and CoreGraphics
            // passes a valid `CGPathElement` for the duration of this callback.
            let walk = unsafe { &mut *(info.cast::<Walk>()) };
            let el = unsafe { element.as_ref() };
            let pt = |i: usize| unsafe {
                let p = *el.points.as_ptr().add(i);
                (p.x, p.y)
            };
            match el.r#type {
                CGPathElementType::MoveToPoint => {
                    let p = pt(0);
                    walk.start = p;
                    walk.cur = p;
                }
                CGPathElementType::AddLineToPoint => {
                    let p = pt(0);
                    if (p.0 - walk.cur.0).abs() > 1e-6 || (p.1 - walk.cur.1).abs() > 1e-6 {
                        walk.chords.push((walk.cur, p));
                    }
                    walk.cur = p;
                }
                CGPathElementType::AddQuadCurveToPoint => {
                    let p = pt(1);
                    walk.chords.push((walk.cur, p));
                    walk.cur = p;
                }
                CGPathElementType::AddCurveToPoint => {
                    let p = pt(2);
                    walk.chords.push((walk.cur, p));
                    walk.cur = p;
                }
                CGPathElementType::CloseSubpath => {
                    if (walk.start.0 - walk.cur.0).abs() > 1e-6
                        || (walk.start.1 - walk.cur.1).abs() > 1e-6
                    {
                        walk.chords.push((walk.cur, walk.start));
                    }
                    walk.cur = walk.start;
                }
                _ => {}
            }
        }

        let mut walk = Walk {
            chords: Vec::new(),
            start: (0.0, 0.0),
            cur: (0.0, 0.0),
        };
        let cg_path: &CGPath = path;
        // SAFETY: `walk` outlives this synchronous walk.
        unsafe {
            CGPath::apply(
                Some(cg_path),
                std::ptr::from_mut(&mut walk).cast(),
                Some(visit),
            )
        };
        walk.chords
    }

    #[test]
    fn partial_square_borders_emit_no_segments_on_zero_width_sides() {
        let rect = CGRect::new(CGPoint::ZERO, CGSize::new(80.0, 32.0));
        // `border-x`: left = 1, right = 1, top = 0, bottom = 0.
        let ring = ring_path(rect, CornerRadii::default(), [0.0, 1.0, 0.0, 1.0]);
        let chords = path_chords(&ring);
        assert!(
            !chords.iter().any(|&(a, b)| {
                let on_top_or_bottom = (a.1 == 0.0 && b.1 == 0.0) || (a.1 == 32.0 && b.1 == 32.0);
                on_top_or_bottom && (a.0 - b.0).abs() > 1.0
            }),
            "0-width top/bottom sides must not emit span-wide collinear segments: {chords:?}"
        );
    }

    #[test]
    fn open_u_rounded_borders_emit_no_segments_across_the_open_side() {
        let rect = CGRect::new(CGPoint::ZERO, CGSize::new(100.0, 40.0));
        for continuous in [false, true] {
            let r = px(10.0);
            let cases = [
                // Open top (`border-x border-b rounded-b`).
                (
                    [0.0, 2.0, 2.0, 2.0],
                    CornerRadii {
                        top_left: px(0.0),
                        top_right: px(0.0),
                        bottom_right: r,
                        bottom_left: r,
                        continuous,
                    },
                    0usize,
                ),
                // Open right (`border-y border-l rounded-l`).
                (
                    [2.0, 0.0, 2.0, 2.0],
                    CornerRadii {
                        top_left: r,
                        top_right: px(0.0),
                        bottom_right: px(0.0),
                        bottom_left: r,
                        continuous,
                    },
                    1,
                ),
                // Open bottom (`border-x border-t rounded-t`).
                (
                    [2.0, 2.0, 0.0, 2.0],
                    CornerRadii {
                        top_left: r,
                        top_right: r,
                        bottom_right: px(0.0),
                        bottom_left: px(0.0),
                        continuous,
                    },
                    2,
                ),
                // Open left (`border-y border-r rounded-r`).
                (
                    [2.0, 2.0, 2.0, 0.0],
                    CornerRadii {
                        top_left: px(0.0),
                        top_right: r,
                        bottom_right: r,
                        bottom_left: px(0.0),
                        continuous,
                    },
                    3,
                ),
            ];
            for (widths, radii, open_side) in cases {
                let ring = ring_path(rect, radii, widths);
                let chords = path_chords(&ring);
                let crosses_open = chords.iter().any(|&(a, b)| match open_side {
                    0 => a.1 == 0.0 && b.1 == 0.0 && (a.0 - b.0).abs() > 2.5,
                    1 => a.0 == 100.0 && b.0 == 100.0 && (a.1 - b.1).abs() > 2.5,
                    2 => a.1 == 40.0 && b.1 == 40.0 && (a.0 - b.0).abs() > 2.5,
                    _ => a.0 == 0.0 && b.0 == 0.0 && (a.1 - b.1).abs() > 2.5,
                });
                assert!(
                    !crosses_open,
                    "open side {open_side} (continuous={continuous}) crossed by segment: {chords:?}"
                );

                // Verify the filled U-polygon paints the three closed sides and leaves the interior clear.
                let layer = CALayer::new();
                layer.setFrame(rect);
                let shape = CAShapeLayer::new();
                shape.setFrame(rect);
                // SAFETY: an immutable Core Animation constant.
                shape.setFillRule(unsafe { kCAFillRuleEvenOdd });
                shape.setFillColor(cg_color(Color(0x000000ff)).as_deref());
                shape.setPath(Some(&ring));
                layer.addSublayer(&shape);
                let rgba = pixels(&layer, 100, 40);
                // Center of the box is clear.
                assert_eq!(rgba[(20 * 100 + 50) * 4 + 3], 0);
                // `CGBitmapContext` is unflipped: `CG` `y = 0` is buffer row `h - 1`.
                let (open_pt, closed_pt) = match open_side {
                    0 => ((50, 39), (50, 0)),
                    1 => ((99, 20), (0, 20)),
                    2 => ((50, 0), (50, 39)),
                    _ => ((0, 20), (99, 20)),
                };
                assert_eq!(
                    rgba[(open_pt.1 * 100 + open_pt.0) * 4 + 3],
                    0,
                    "open side {open_side} midpoint should be transparent"
                );
                assert_eq!(
                    rgba[(closed_pt.1 * 100 + closed_pt.0) * 4 + 3],
                    255,
                    "closed side opposite {open_side} midpoint should be opaque"
                );
            }
        }
    }

    /// A state with `widths` (top, right, bottom, left) of one translucent
    /// color.
    fn ruled(widths: [f32; 4]) -> ViewState {
        let mut s = ViewState::new(1, ViewKind::View);
        let b = &mut s.style_box_mut().borders;
        let [top, right, bottom, left] = widths.map(px);
        b.widths = Edges {
            top,
            right,
            bottom,
            left,
        };
        b.colors = [Color(0x22c55e80); 4];
        s
    }

    #[test]
    fn a_box_draws_a_plain_border_as_the_view_does() {
        let (w, h) = (20usize, 12usize);
        for widths in [
            [0.0, 0.0, 1.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [2.0, 0.0, 3.0, 0.0],
            [0.0, 1.0, 0.0, 4.0],
            [8.0, 0.0, 9.0, 0.0],
        ] {
            let s = ruled(widths);
            assert!(boxable(&s), "{widths:?}");
            let host = || {
                let l = CALayer::new();
                l.setAnchorPoint(CGPoint::ZERO);
                l.setBounds(CGRect::new(
                    CGPoint::ZERO,
                    CGSize::new(w as CGFloat, h as CGFloat),
                ));
                l
            };
            let (a, b) = (host(), host());
            let mut sides = BoxSides::default();
            sides.show(box_border(&s), &a, w as f32, h as f32);
            let mut d = Decor::default();
            let borders = s.borders();
            d.set_ring(&b, Some(&borders), b.bounds(), CornerRadii::default(), true);
            d.set_border_colors(&b, None, &borders);
            let (shown, expected) = (pixels(&a, w, h), pixels(&b, w, h));
            assert!(expected.iter().any(|&c| c != 0), "{widths:?}: a border");
            assert!(
                shown
                    .iter()
                    .zip(&expected)
                    .all(|(x, y)| x.abs_diff(*y) <= 1),
                "{widths:?}: the same border"
            );
            sides.show(None, &a, w as f32, h as f32);
            assert!(pixels(&a, w, h).iter().all(|&c| c == 0), "taken out");
        }
    }

    #[test]
    fn only_plain_borders_go_in_a_box() {
        let row = [0.0, 0.0, 1.0, 0.0];
        let not = |what: &str, change: &dyn Fn(&mut ViewStyle)| {
            let mut s = ruled(row);
            change(s.style_box_mut());
            assert!(!boxable(&s), "{what}");
        };
        not("dashed", &|s| s.borders.style = BorderStyle::Dashed);
        not("round corners", &|s| s.border_radius = px(4.0));
        not("two colors", &|s| {
            s.borders.widths.top = px(1.0);
            s.borders.colors[0] = Color(0xff0000ff);
        });
        not("sides that meet", &|s| s.borders.widths.left = px(1.0));
        // A side that draws nothing has no say.
        let mut s = ruled(row);
        s.style_box_mut().borders.colors[0] = Color(0xff0000ff);
        assert!(boxable(&s));
    }
}
