//! Effects beyond classic view styles, as Core Animation layers of a view:
//! layered and inset box shadows, gradient backgrounds, outlines, a
//! brightness veil and backdrop blur.
//!
//! Bottom to top, as CSS stacks them: outer shadows, the backdrop blur, the
//! background color (moved to a fill layer above the blur: `decor`),
//! gradients, inset shadows, the children, then the outline and the veil.
//!
//! CSS draws a box shadow only outside the box, so outer shadow layers are
//! masked to everything but the box: they can sit above the view's own
//! background (sublayers always draw over a layer's contents) without
//! covering it, and work with transparent backgrounds.

use std::cell::Cell;

use nsh_core::{
    BackdropMaterial, BorderStyle, BoxShadow, ClipPath, Color, CornerRadii, Filter, GlassEffect,
    Gradient, GradientKind, GradientSize, TransitionProps, ViewStyle,
    canvas::FillRule,
    geometry::{Points, px},
};
use objc2::{
    DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGMutablePath;
use objc2_foundation::{NSArray, NSNumber, NSObjectProtocol, NSString, ns_string};
use objc2_quartz_core::{
    CAGradientLayer, CALayer, CAShapeLayer, CAShapeLayerFillRule, kCAFillRuleEvenOdd,
    kCAFillRuleNonZero, kCAGradientLayerAxial, kCAGradientLayerConic, kCAGradientLayerRadial,
    kCALineCapButt, kCALineCapRound,
};
use objc2_ui_kit::{
    UIBlurEffect, UIBlurEffectStyle, UIColor, UIView, UIViewAnimating, UIViewAnimationCurve,
    UIViewPropertyAnimator, UIVisualEffect, UIVisualEffectView,
};

use crate::decor::{Kind, cg_color, inset, rounded};

/// Shadows sit below the background and the children.
const SHADOW_Z: CGFloat = -2048.0;
/// Backdrop blurs sit below the background.
const BACKDROP_Z: CGFloat = -1024.0 - 0.5;
/// Gradients sit above the background color, below borders.
const GRADIENT_Z: CGFloat = -1024.0 + 0.25;
/// Inset shadows sit above backgrounds, below borders.
const INSET_Z: CGFloat = -1024.0 + 0.5;
/// Outlines and the brightness veil are above everything.
const OUTLINE_Z: CGFloat = 2048.0;
const VEIL_Z: CGFloat = 2049.0;

/// `clip`'s outline in a box of `size`, as a path
/// ([`ClipPath::outline`]: the same segments for two shapes that
/// interpolate, so Core Animation does between them).
fn clip_outline(clip: &ClipPath, size: CGSize) -> CFRetained<CGMutablePath> {
    use nsh_core::{Point, shape::Segment};
    let path = CGMutablePath::new();
    let cg = |p: Point<Points>| (p.x.0 as CGFloat, p.y.0 as CGFloat);
    let (p, m) = (Some(&*path), std::ptr::null());
    let size = nsh_core::geometry::size(px(size.width as f32), px(size.height as f32));
    clip.outline(size, &mut |s| {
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
    path
}

/// `clip`'s fill rule as Core Animation's.
fn clip_fill_rule(clip: &ClipPath) -> &'static CAShapeLayerFillRule {
    // SAFETY: reading Core Animation's constants.
    unsafe {
        match clip.fill_rule() {
            FillRule::NonZero => kCAFillRuleNonZero,
            FillRule::EvenOdd => kCAFillRuleEvenOdd,
        }
    }
}

/// The effect layers of one view.
#[derive(Default)]
pub(crate) struct Visual {
    shadows: Vec<Retained<CALayer>>,
    /// The holder clipped to the padding box, and one shape per layer.
    insets: Option<(Retained<CALayer>, Vec<Retained<CAShapeLayer>>)>,
    gradients: Vec<Retained<CAGradientLayer>>,
    outline: Option<Retained<CAShapeLayer>>,
    veil: Option<Retained<CALayer>>,
    backdrop: Option<Backdrop>,
    /// `maskImage`'s layer, held so it is not rebuilt every frame.
    mask_image: Option<Retained<CAGradientLayer>>,
    /// `clipPath`'s shape layer, and the shape it shows.
    clip: Option<Retained<CAShapeLayer>>,
    clip_shape: Option<ClipPath>,
}

/// What a backdrop draws: the blur's radius, which material draws it,
/// whether that material takes the dark variant, the glass that takes the
/// blur's place where UIKit has it, that glass's tint, and whether it reacts
/// to touches.
#[derive(Clone, Copy, PartialEq)]
struct BackdropSpec {
    radius: f32,
    material: BackdropMaterial,
    dark: bool,
    glass: GlassEffect,
    container_spacing: f32,
    overflow_hidden: bool,
    /// The glass tint: `Some` (even transparent) where one was asked for,
    /// `None` for the system's own.
    tint: Option<Color>,
    /// Whether the effect holds the view's children
    /// ([`hosts_glass`]).
    interactive: bool,
    /// The view is masked: a [`PlainBlur`].
    plain: bool,
}

impl BackdropSpec {
    fn clips_to_bounds(&self, radius: f32) -> bool {
        self.container_spacing <= 0.0 || self.overflow_hidden || radius > 0.0
    }

    /// Tint and clipping update on the existing effect view.
    fn same_effect(&self, other: &Self) -> bool {
        self.radius == other.radius
            && self.material == other.material
            && self.dark == other.dark
            && self.glass == other.glass
            && self.container_spacing == other.container_spacing
            && self.interactive == other.interactive
            && self.plain == other.plain
    }
}

/// Raw (unclamped) and size-fitted corner radii passed to [`Visual::set_backdrop`].
#[derive(Clone, Copy)]
struct BackdropCorners {
    raw: CornerRadii,
    fitted: CornerRadii,
}

/// Corner shape applied to a `UIGlassEffect` view via iOS 26's `UICornerConfiguration`.
#[derive(Clone, Copy, PartialEq, Debug)]
enum GlassCornerKey {
    /// Capsule shape (`rounded-full`): scales automatically with the view's bounds.
    Capsule,
    /// Uniform corner radius across all four corners (`<= 0` for sharp corners).
    Uniform(f32),
    /// Independent per-corner radii `[top_left, top_right, bottom_right, bottom_left]`.
    Independent([f32; 4]),
}

impl GlassCornerKey {
    fn from_radii(raw: CornerRadii, fitted: CornerRadii) -> Self {
        let [rtl, rtr, rbr, rbl] = raw.to_array().map(|r| r.0);
        if rtl == rtr && rtr == rbr && rbr == rbl {
            if rtl >= 9000.0 {
                return Self::Capsule;
            }
            return Self::Uniform(rtl.max(0.0));
        }
        Self::Independent(fitted.to_array().map(|r| r.0.max(0.0)))
    }
}

struct Backdrop {
    view: Retained<UIVisualEffectView>,
    /// Holds the blur at a fraction of the material's strength. Glass is
    /// drawn at its own, so glass keeps no animator.
    animator: Option<Retained<UIViewPropertyAnimator>>,
    spec: BackdropSpec,
    /// Whether `view` draws a `UIGlassEffect` (iOS 26+).
    is_glass: bool,
    /// The last corner configuration applied to a glass `view`.
    glass_corners: Option<GlassCornerKey>,
    /// The size and radii the effect view's mask view was made for, while
    /// it has one (corners of unequal radii).
    mask: Option<(CGSize, CornerRadii)>,
}

impl Drop for Backdrop {
    fn drop(&mut self) {
        // A paused animator must be stopped before it is released.
        if let Some(animator) = &self.animator {
            animator.stopAnimation(true);
        }
        self.view.removeFromSuperview();
    }
}

/// The `UIBlurEffectStyle` of a material, in the light or dark variant.
fn blur_style(material: BackdropMaterial, dark: bool) -> UIBlurEffectStyle {
    match (material, dark) {
        (BackdropMaterial::UltraThin, false) => UIBlurEffectStyle::SystemUltraThinMaterialLight,
        (BackdropMaterial::UltraThin, true) => UIBlurEffectStyle::SystemUltraThinMaterialDark,
        (BackdropMaterial::Thin, false) => UIBlurEffectStyle::SystemThinMaterialLight,
        (BackdropMaterial::Thin, true) => UIBlurEffectStyle::SystemThinMaterialDark,
        (BackdropMaterial::Regular, false) => UIBlurEffectStyle::SystemMaterialLight,
        (BackdropMaterial::Regular, true) => UIBlurEffectStyle::SystemMaterialDark,
        (BackdropMaterial::Thick, false) => UIBlurEffectStyle::SystemThickMaterialLight,
        (BackdropMaterial::Thick, true) => UIBlurEffectStyle::SystemThickMaterialDark,
        (BackdropMaterial::Chrome, false) => UIBlurEffectStyle::SystemChromeMaterialLight,
        (BackdropMaterial::Chrome, true) => UIBlurEffectStyle::SystemChromeMaterialDark,
    }
}

/// A `UIGlassEffect` of `style`, reacting to touches when `interactive`, or
/// `None` where UIKit has no such class (before iOS 26) or no glass was
/// asked for.
///
/// The class is looked up at runtime, the way `input.rs` looks up
/// `UIKeyCommand`, rather than bound by `extern_class!`: that binds a
/// class by its link-time symbol, which a system without the class fails
/// to resolve when the app launches, and Rust cannot weakly link one yet
/// (rust-lang/rust#29603).
fn glass_effect(style: GlassEffect, interactive: bool) -> Option<Retained<UIVisualEffect>> {
    let raw: isize = match style {
        GlassEffect::None => return None,
        // UIGlassEffectStyle, whose cases are regular and clear.
        GlassEffect::Regular => 0,
        GlassEffect::Clear => 1,
    };
    let class = AnyClass::get(c"UIGlassEffect")?;
    // SAFETY: UIGlassEffect's documented factory, on the class just found,
    // which answers a UIVisualEffect. The caller holds a MainThreadMarker.
    let effect: Retained<UIVisualEffect> = unsafe { msg_send![class, effectWithStyle: raw] };
    if interactive && effect.respondsToSelector(objc2::sel!(setInteractive:)) {
        // SAFETY: UIGlassEffect's `interactive`, a BOOL, on the effect just
        // made (it answers the setter).
        let _: () = unsafe { msg_send![&effect, setInteractive: true] };
    }
    Some(effect)
}

/// Whether UIKit draws Liquid Glass (iOS 26 and later).
pub(crate) fn has_glass() -> bool {
    AnyClass::get(c"UIGlassEffect").is_some()
}

/// UIKit requires both interactive glass targets and grouped glass descendants
/// to live inside the corresponding effect's content view.
pub(crate) fn hosts_glass(style: &ViewStyle) -> bool {
    hosts_glass_with(style, has_glass)
}

fn hosts_glass_with(style: &ViewStyle, available: impl FnOnce() -> bool) -> bool {
    if style.glass_container_spacing.0 > 0.0 {
        return AnyClass::get(c"UIGlassContainerEffect").is_some();
    }
    style.glass_interactive && style.glass_effect != GlassEffect::None && available()
}

/// Sets a glass `effect`'s tint, or clears it (`None`: the system's own),
/// and says whether the effect takes a tint at all. Only `UIGlassEffect`
/// does; the blur that stands in for glass before iOS 26 does not.
///
/// A transparent tint is a tint, not the absence of one, so only `None`
/// sends `nil`. The tint is a `UIColor` of the style's sRGB components.
fn set_glass_tint(effect: &UIVisualEffect, tint: Option<Color>) -> bool {
    let Some(class) = AnyClass::get(c"UIGlassEffect") else {
        return false;
    };
    if !effect.isKindOfClass(class) {
        return false;
    }
    let color = tint.map(|c| {
        let (r, g, b, a) = c.to_f64();
        UIColor::colorWithRed_green_blue_alpha(r, g, b, a)
    });
    // SAFETY: UIGlassEffect's `tintColor` is a `UIColor` (nil for the
    // system's own), on the main thread.
    let _: () = unsafe { msg_send![effect, setTintColor: color.as_deref()] };
    true
}

/// Writes `tint` to the glass effect a view draws, if it draws glass: a
/// `UIVisualEffectView`'s effect is copied when set, so the tinted copy goes
/// back on the same view (the view and its glass stay; only the tint
/// changes).
fn update_glass_tint(view: &UIVisualEffectView, tint: Option<Color>) {
    let Some(effect) = view.effect() else {
        return;
    };
    if set_glass_tint(&effect, tint) {
        view.setEffect(Some(&effect));
    }
}

/// Shapes a `UIGlassEffect` view through iOS 26's `UIView.cornerConfiguration`
/// (`UICornerConfiguration`), or returns `false` where UIKit has no such API.
///
/// `UIGlassEffect` derives its corner geometry from `cornerConfiguration`
/// whenever UIKit re-lays out the glass (for instance, after an interactive
/// touch or dismissing a `MenuButton` inside `contentView`) and resets
/// `layer.cornerRadius` back to it. Setting `cornerConfiguration` keeps rounded
/// glass views intact across those transitions and handles unequal corners
/// without a `maskView`.
fn set_glass_corners(view: &UIVisualEffectView, key: GlassCornerKey) -> bool {
    if !view.respondsToSelector(objc2::sel!(setCornerConfiguration:)) {
        return false;
    }
    let (Some(cfg_class), Some(rad_class)) = (
        AnyClass::get(c"UICornerConfiguration"),
        AnyClass::get(c"UICornerRadius"),
    ) else {
        return false;
    };
    let fixed = |r: f32| -> Option<Retained<AnyObject>> {
        if r <= 0.0 {
            return None;
        }
        // SAFETY: `UICornerRadius`'s documented `+fixedRadius:` factory, on the
        // main thread.
        Some(unsafe { msg_send![rad_class, fixedRadius: r as CGFloat] })
    };
    // SAFETY: `UICornerConfiguration`'s documented class factories, on the main
    // thread.
    let config: Retained<AnyObject> = unsafe {
        match key {
            GlassCornerKey::Capsule => msg_send![cfg_class, capsuleConfiguration],
            GlassCornerKey::Uniform(r) if r > 0.0 => {
                msg_send![cfg_class, capsuleConfigurationWithMaximumRadius: r as CGFloat]
            }
            GlassCornerKey::Uniform(_) => {
                let zero: Retained<AnyObject> = msg_send![rad_class, fixedRadius: 0.0 as CGFloat];
                msg_send![cfg_class, configurationWithUniformRadius: &*zero]
            }
            GlassCornerKey::Independent([tl, tr, br, bl]) => {
                let (tl, tr, bl, br) = (fixed(tl), fixed(tr), fixed(bl), fixed(br));
                msg_send![
                    cfg_class,
                    configurationWithTopLeftRadius: tl.as_deref(),
                    topRightRadius: tr.as_deref(),
                    bottomLeftRadius: bl.as_deref(),
                    bottomRightRadius: br.as_deref()
                ]
            }
        }
    };
    // SAFETY: `UIView.cornerConfiguration` (checked via `respondsToSelector:`
    // above) takes a non-null `UICornerConfiguration *`, on the main thread.
    unsafe {
        let _: () = msg_send![view, setCornerConfiguration: &*config];
    }
    true
}

define_class!(
    /// A masked `backdropFilter`: what a progressive blur stacks. UIKit's
    /// materials tint, and layers of them held at a fraction add those tints
    /// up; this view's backdrop layer blurs by the view's radius and draws
    /// nothing else, as CSS.
    ///
    /// UIKit gives no way to say that, so it edits the layers the material
    /// is made of, each time UIKit may have made them again, through public
    /// `CALayer` API (`filters`, key-value coding). Where they are not what
    /// this expects the view stays the plain material.
    #[unsafe(super(UIVisualEffectView, UIView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<f32>]
    #[name = "NshPlainBlur"]
    struct PlainBlur;

    impl PlainBlur {
        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            // SAFETY: UIView's `layoutSubviews`, on the main thread.
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            self.strip();
        }

        #[unsafe(method(didMoveToWindow))]
        fn did_move_to_window(&self) {
            // SAFETY: UIView's `didMoveToWindow`, on the main thread.
            let _: () = unsafe { msg_send![super(self), didMoveToWindow] };
            self.strip();
        }
    }
);

impl PlainBlur {
    fn new(radius: f32, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Cell::new(radius));
        let none: Option<&UIVisualEffect> = None;
        // SAFETY: UIVisualEffectView's `initWithEffect:`, on an allocated view.
        unsafe { msg_send![super(this), initWithEffect: none] }
    }

    fn strip(&self) {
        strip_material(&self.layer(), self.ivars().get());
    }
}

/// Leaves of a material's layers nothing but the blur of `radius`: the
/// backdrop layer's Gaussian blur alone, its fill and tints hidden.
fn strip_material(layer: &CALayer, radius: f32) {
    // SAFETY: reading the sublayers on the main thread, which is all this does.
    let Some(subs) = (unsafe { layer.sublayers() }) else {
        return;
    };
    for sub in subs.iter() {
        let backdrop = sub
            .class()
            .name()
            .to_str()
            .is_ok_and(|n| n.contains("Backdrop"));
        if backdrop {
            let gaussian = ns_string!("gaussianBlur");
            // A backdrop layer's `filters` are `CAFilter`s, which have a name.
            let kept: Vec<Retained<AnyObject>> = sub
                .filters()
                .map(|f| f.to_vec())
                .unwrap_or_default()
                .into_iter()
                .filter(|f| {
                    // SAFETY: `CAFilter`'s `name`, an `NSString`.
                    let name: Option<Retained<NSString>> = unsafe { msg_send![&**f, name] };
                    name.is_some_and(|n| &*n == gaussian)
                })
                .collect();
            if kept.is_empty() {
                continue;
            }
            // SAFETY: those filters, back on their layer, then their radius
            // by the key path Core Animation documents for named filters.
            unsafe {
                sub.setFilters(Some(&NSArray::from_retained_slice(&kept)));
                let value = NSNumber::new_f32(radius);
                let _: () = msg_send![
                    &*sub,
                    setValue: &*value,
                    forKeyPath: ns_string!("filters.gaussianBlur.inputRadius")
                ];
            }
        } else if unsafe { sub.sublayers() }.is_some_and(|l| l.count() > 0) {
            strip_material(&sub, radius);
        } else {
            sub.setHidden(true);
        }
    }
}

/// Holds `target`'s blur at `spec.radius`'s fraction of its material's
/// strength: UIKit gives no way to set it outright.
fn blur_animator(
    target: Retained<UIVisualEffectView>,
    spec: BackdropSpec,
    mtm: MainThreadMarker,
) -> Retained<UIViewPropertyAnimator> {
    let style = blur_style(spec.material, spec.dark);
    let block = block2::RcBlock::new(move || {
        let blur = UIBlurEffect::effectWithStyle(style, mtm);
        target.setEffect(Some(&blur));
    });
    let animator = UIViewPropertyAnimator::initWithDuration_curve_animations(
        UIViewPropertyAnimator::alloc(mtm),
        1.0,
        UIViewAnimationCurve::Linear,
        Some(&block),
    );
    animator.setPausesOnCompletion(true);
    // The material blurs by about 30 points at full strength.
    animator.setFractionComplete((spec.radius / 30.0).clamp(0.05, 1.0) as CGFloat);
    animator
}

/// Whether `style` draws a backdrop: a blur, or glass where UIKit has it.
pub(crate) fn has_backdrop(style: &ViewStyle) -> bool {
    (style.glass_effect != GlassEffect::None && has_glass())
        || style.effects.as_ref().is_some_and(|e| {
            e.backdrop_filters
                .iter()
                .any(|f| matches!(*f, Filter::Blur(r) if r.0 > 0.0))
        })
}

/// Whether `style` has effects that draw outside the box (they need an
/// unclipped layer, so clipping moves to a content view).
pub(crate) fn draws_outside(style: &ViewStyle) -> bool {
    style.outline.is_visible()
        || style
            .effects
            .as_ref()
            .is_some_and(|e| e.box_shadows.iter().any(|s| !s.inset && s.is_visible()))
}

/// The view's drop shadow filter, if any (it follows the content's shape):
/// one is drawn, the widest of the chain's (the last of equals).
pub(crate) fn drop_shadow(style: &ViewStyle) -> Option<(f32, f32, f32, Color)> {
    style
        .effects
        .as_ref()?
        .filters
        .iter()
        .filter_map(|f| match *f {
            Filter::DropShadow {
                offset_x,
                offset_y,
                blur,
                color,
            } => Some((offset_x.0, offset_y.0, blur.0, color)),
            _ => None,
        })
        .max_by(|a, b| a.2.total_cmp(&b.2))
}

/// `filter: brightness()` factor (`1`: none), for the brightness veil.
pub(crate) fn filter_brightness(style: &ViewStyle) -> f32 {
    style.effects.as_ref().map_or(1.0, |e| {
        e.filters
            .iter()
            .map(|f| match *f {
                Filter::Brightness(b) => b,
                _ => 1.0,
            })
            .product::<f32>()
    })
}

pub(crate) fn ensure_parent(layer: &CALayer, sub: &CALayer) {
    if sub.superlayer().as_ref().map(Retained::as_ptr) != Some(std::ptr::from_ref(layer)) {
        layer.addSublayer(sub);
    }
}

/// The opacity factor of the view's filters (`opacity()`).
pub(crate) fn filter_opacity(style: &ViewStyle) -> f32 {
    style.effects.as_ref().map_or(1.0, |e| {
        e.filters
            .iter()
            .map(|f| match *f {
                Filter::Opacity(o) => o,
                _ => 1.0,
            })
            .product()
    })
}

impl Visual {
    pub(crate) fn transition_keys(
        &self,
        visit: &mut impl FnMut(u8, &CALayer, &[&'static NSString]),
    ) {
        use TransitionProps as P;
        let shadow_keys = [
            ns_string!("shadowPath"),
            ns_string!("shadowColor"),
            ns_string!("shadowOpacity"),
            ns_string!("shadowOffset"),
            ns_string!("shadowRadius"),
        ];
        for shadow in &self.shadows {
            visit(P::SHADOW, shadow, &shadow_keys);
            if let Some(mask) = shadow.mask() {
                visit(P::SHADOW, &mask, &[ns_string!("path")]);
            }
        }
        if let Some((_, shadows)) = &self.insets {
            for shadow in shadows {
                visit(P::SHADOW, shadow, &shadow_keys);
            }
        }
        let gradient_keys = [
            ns_string!("colors"),
            ns_string!("locations"),
            ns_string!("startPoint"),
            ns_string!("endPoint"),
        ];
        for gradient in &self.gradients {
            visit(P::COLORS, gradient, &gradient_keys);
            visit(P::SHAPE, gradient, &[ns_string!("cornerRadius")]);
        }
        if let Some(mask) = &self.mask_image {
            visit(P::MASK, mask, &gradient_keys);
        }
        if let Some(clip) = &self.clip {
            visit(P::CLIP_PATH, clip, &[ns_string!("path")]);
        }
        if let Some(veil) = &self.veil {
            visit(P::FILTER, veil, &[ns_string!("opacity")]);
        }
    }

    /// The backdrop blur's view: a subview of the view itself, below its
    /// background, which stays there when the children move into a view of
    /// their own.
    pub(crate) fn backdrop_view(&self) -> Option<&UIView> {
        self.backdrop.as_ref().map(|b| &**b.view)
    }

    /// Shapes the effect layers of `view` (its own `layer`, or the content
    /// view's when it clips its children) after `style`. `glass` is the view
    /// that holds the children inside interactive glass
    /// ([`hosts_glass`]): the paint behind the children goes there too.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply(
        &mut self,
        view: &UIView,
        glass: Option<&UIView>,
        style: &ViewStyle,
        local: CGRect,
        radii: CornerRadii,
        back: Option<&CALayer>,
        front: Option<&CALayer>,
        kind: Kind,
        mtm: MainThreadMarker,
    ) {
        let layer = view.layer();
        let paint = glass.map_or_else(|| layer.clone(), |g| g.layer());
        // On a scroll view, viewport-fixed overlays replace the scrolling
        // `paint` / `layer` for the layers they hold (see `Decor`).
        let back_paint: &CALayer = back.unwrap_or(&paint);
        let front_layer: &CALayer = front.unwrap_or(&layer);
        let effects = style.effects.as_deref();
        let shadows = effects.map_or(&[][..], |e| &e.box_shadows[..]);
        let outer: Vec<&BoxShadow> = shadows
            .iter()
            .filter(|s| !s.inset && s.is_visible())
            .collect();
        let inner: Vec<&BoxShadow> = shadows
            .iter()
            .filter(|s| s.inset && s.is_visible())
            .collect();
        self.set_shadows(&layer, &outer, local, radii);
        // Text draws in the layer's own contents, below every sublayer:
        // effects inside the box would cover it.
        let text = kind == Kind::Text;
        let inner: &[&BoxShadow] = if text { &[] } else { &inner };
        let border = style.borders.uniform().map_or(0.0, |(w, _)| w.0);
        self.set_insets(back_paint, inner, local, radii, border);
        // `backgroundClip: "text"`: the gradients paint inside the text's
        // glyphs (`text_view.rs`), not over the box.
        let gradients = if text || effects.is_some_and(|e| e.background_clip_text) {
            &[][..]
        } else {
            effects.map_or(&[][..], |e| &e.background_images[..])
        };
        self.set_gradients(back_paint, gradients, local, radii);
        self.set_outline(front_layer, style, local, radii);
        let brightness = filter_brightness(style);
        self.set_veil(front_layer, brightness, local, radii);
        let blur = effects.map_or(0.0, |e| {
            e.backdrop_filters
                .iter()
                .map(|f| match *f {
                    Filter::Blur(r) => r.0,
                    _ => 0.0,
                })
                .sum::<f32>()
        });
        // The material's own tint follows the view's background (CSS only
        // blurs; the background color tints): light unless it is dark.
        let (r, g, b, a) = style.background_color.to_f64();
        let dark = a > 0.0 && 0.2126 * r + 0.7152 * g + 0.0722 * b < 0.5;
        let spec = BackdropSpec {
            radius: blur,
            material: style.backdrop_material,
            dark,
            glass: style.glass_effect,
            container_spacing: if glass.is_some() {
                style.glass_container_spacing.0
            } else {
                0.0
            },
            overflow_hidden: style.overflow_hidden,
            tint: style.glass_tint_color,
            interactive: glass.is_some(),
            plain: effects.is_some_and(|e| !e.mask_images.is_empty()),
        };
        self.set_backdrop(
            view,
            glass,
            spec,
            local,
            BackdropCorners {
                raw: style.radii(),
                fitted: radii,
            },
            mtm,
        );
        // Last: the masks cover everything above, the backdrop's view
        // included.
        self.set_masks(
            view,
            &layer,
            effects.map_or(&[][..], |e| &e.mask_images[..]),
            style.clip_path(),
            local,
            kind == Kind::Scroll,
        );
    }

    fn set_shadows(
        &mut self,
        layer: &CALayer,
        shadows: &[&BoxShadow],
        local: CGRect,
        radii: CornerRadii,
    ) {
        resize(&mut self.shadows, shadows.len(), layer, || {
            let l = CALayer::new();
            l.setZPosition(SHADOW_Z);
            l
        });
        let box_path = rounded(local, radii);
        // CSS order is top first; later sublayers draw on top.
        for (l, s) in self.shadows.iter().zip(shadows.iter().rev()) {
            let spread = s.spread.0 as CGFloat;
            let shape = grow(local, spread);
            l.setFrame(local);
            l.setShadowPath(Some(&rounded(shape, grown(radii, s.spread))));
            l.setShadowColor(cg_color(Color(s.color.0 | 0xff)).as_deref());
            l.setShadowOpacity((s.color.0 & 0xff) as f32 / 255.0);
            l.setShadowOffset(CGSize::new(
                s.offset_x.0 as CGFloat,
                s.offset_y.0 as CGFloat,
            ));
            // CSS blur is twice the Gaussian's deviation; Core Animation's
            // radius is close to the deviation.
            l.setShadowRadius(s.blur.0 as CGFloat / 2.0);
            // Everything but the box.
            let reach = (s.offset_x.0.abs().max(s.offset_y.0.abs())
                + s.spread.0.abs()
                + s.blur.0 * 2.0
                + 4.0) as CGFloat;
            let mask = mask_layer(l);
            let around = grow(local, reach);
            let path = CGMutablePath::new();
            // SAFETY: valid mutable paths, a null transform.
            unsafe {
                CGMutablePath::add_rect(Some(&path), std::ptr::null(), around);
                CGMutablePath::add_path(Some(&path), std::ptr::null(), Some(&box_path));
            }
            mask.setFrame(local);
            mask.setPath(Some(&path));
        }
    }

    fn set_insets(
        &mut self,
        layer: &CALayer,
        shadows: &[&BoxShadow],
        local: CGRect,
        radii: CornerRadii,
        border: f32,
    ) {
        if shadows.is_empty() {
            if let Some((h, _)) = self.insets.take() {
                h.removeFromSuperlayer();
            }
            return;
        }
        let (holder, shapes) = self.insets.get_or_insert_with(|| {
            let h = CALayer::new();
            h.setZPosition(INSET_Z);
            (h, Vec::new())
        });
        ensure_parent(layer, holder);
        // Inside the padding box.
        let padding = inset(local, border as CGFloat);
        let inner_radii = radii.inset(px(border));
        holder.setFrame(local);
        let mask = mask_layer(holder);
        mask.setFrame(local);
        mask.setPath(Some(&rounded(padding, inner_radii)));
        resize(shapes, shadows.len(), holder, CAShapeLayer::new);
        for (l, s) in shapes.iter().zip(shadows.iter().rev()) {
            let reach = (s.offset_x.0.abs().max(s.offset_y.0.abs())
                + s.spread.0.abs()
                + s.blur.0 * 2.0
                + 4.0) as CGFloat;
            // The frame around the shifted, shrunk inner shape casts its
            // shadow inwards (non-zero winding: the hole runs backwards).
            let hole = offset(
                grow(padding, -(s.spread.0 as CGFloat)),
                s.offset_x.0,
                s.offset_y.0,
            );
            let path = CGMutablePath::new();
            // SAFETY: valid mutable paths, a null transform.
            unsafe {
                CGMutablePath::add_rect(Some(&path), std::ptr::null(), grow(local, reach));
            }
            add_reversed(&path, hole, grown(inner_radii, -s.spread));
            l.setFrame(local);
            l.setShadowPath(Some(&path));
            l.setShadowColor(cg_color(Color(s.color.0 | 0xff)).as_deref());
            l.setShadowOpacity((s.color.0 & 0xff) as f32 / 255.0);
            l.setShadowOffset(CGSize::ZERO);
            l.setShadowRadius(s.blur.0 as CGFloat / 2.0);
        }
    }

    fn set_gradients(
        &mut self,
        layer: &CALayer,
        gradients: &[Gradient],
        local: CGRect,
        radii: CornerRadii,
    ) {
        resize(&mut self.gradients, gradients.len(), layer, || {
            let g = CAGradientLayer::new();
            g.setZPosition(GRADIENT_Z);
            g
        });
        let shared = radii.shared().map(|r| r.0);
        // CSS order is top first.
        for (g, gradient) in self.gradients.iter().zip(gradients.iter().rev()) {
            ensure_parent(layer, g);
            g.setFrame(local);
            match shared {
                Some(r) => {
                    crate::decor::set_corners(
                        g,
                        r as CGFloat,
                        crate::decor::corner_mask(&radii),
                        radii.continuous,
                    );
                    g.setMasksToBounds(true);
                    // SAFETY: clearing the mask.
                    unsafe { g.setMask(None) };
                }
                None => {
                    g.setCornerRadius(0.0);
                    g.setMasksToBounds(false);
                    let mask = mask_layer(g);
                    mask.setFrame(local);
                    mask.setPath(Some(&rounded(local, radii)));
                }
            }
            shape_gradient(g, gradient, local.size);
        }
    }

    fn set_outline(
        &mut self,
        layer: &CALayer,
        style: &ViewStyle,
        local: CGRect,
        radii: CornerRadii,
    ) {
        let o = style.outline;
        if !o.is_visible() {
            if let Some(l) = self.outline.take() {
                l.removeFromSuperlayer();
            }
            return;
        }
        let l = self.outline.get_or_insert_with(|| {
            let l = CAShapeLayer::new();
            l.setZPosition(OUTLINE_Z);
            l.setFillColor(None);
            l
        });
        ensure_parent(layer, l);
        // Centered on a line `offset` outside the border box; the corners
        // follow the border radius outwards.
        let d = o.offset + o.width / 2.0;
        let radii = if radii.is_zero() {
            radii
        } else {
            grown(radii, d)
        };
        l.setFrame(local);
        l.setPath(Some(&rounded(grow(local, d.0 as CGFloat), radii)));
        l.setLineWidth(o.width.0 as CGFloat);
        l.setStrokeColor(cg_color(o.color).as_deref());
        let w = o.width.0 as f64;
        let pattern: Option<Retained<NSArray<NSNumber>>> = match o.style {
            BorderStyle::Solid => None,
            BorderStyle::Dashed => Some(NSArray::from_retained_slice(&[
                NSNumber::new_f64(w * 3.0),
                NSNumber::new_f64(w * 3.0),
            ])),
            BorderStyle::Dotted => Some(NSArray::from_retained_slice(&[
                NSNumber::new_f64(0.0),
                NSNumber::new_f64(w * 2.0),
            ])),
        };
        l.setLineDashPattern(pattern.as_deref());
        // SAFETY: immutable Core Animation constants.
        l.setLineCap(unsafe {
            if o.style == BorderStyle::Dotted {
                kCALineCapRound
            } else {
                kCALineCapButt
            }
        });
    }

    /// `brightness()` below 1: a black veil over the view (exact for opaque
    /// content). Brighter values are not drawn on iOS.
    fn set_veil(&mut self, layer: &CALayer, brightness: f32, local: CGRect, radii: CornerRadii) {
        if brightness >= 1.0 {
            if let Some(v) = self.veil.take() {
                v.removeFromSuperlayer();
            }
            return;
        }
        let v = self.veil.get_or_insert_with(|| {
            let v = CALayer::new();
            v.setZPosition(VEIL_Z);
            v.setBackgroundColor(cg_color(Color::BLACK).as_deref());
            v
        });
        ensure_parent(layer, v);
        v.setFrame(local);
        v.setOpacity((1.0 - brightness.max(0.0)).min(1.0));
        let mask = mask_layer(v);
        mask.setFrame(local);
        mask.setPath(Some(&rounded(local, radii)));
    }

    /// `clip-path` and `mask-image`, on the view's own layer, so they cover
    /// the content, the background, the shadows, the backdrop's view and the
    /// children alike. The clip path's shape masks the layer, and the
    /// gradient masks that shape (a mask's own mask applies to it); either
    /// alone masks the layer. A clip path that changes while a transition
    /// names it animates its path from the one on screen; to or from none, or
    /// another kind of shape, it changes at once, as in CSS.
    ///
    /// `mask-image`: a gradient whose alpha decides how much of the view is
    /// drawn. CSS composites several mask layers; this draws the topmost
    /// one, which is what a fade along one edge needs.
    fn set_masks(
        &mut self,
        view: &UIView,
        layer: &CALayer,
        masks: &[Gradient],
        clip: Option<&ClipPath>,
        local: CGRect,
        scroll: bool,
    ) {
        // Only a mask of ours is taken off: the decoration may have masked
        // the layer to its corners in the same pass.
        let ours = layer.mask().is_some_and(|m| {
            let m: &CALayer = &m;
            self.clip.as_deref().is_some_and(|c| std::ptr::eq(m, &**c))
                || self
                    .mask_image
                    .as_deref()
                    .is_some_and(|g| std::ptr::eq(m, &**g))
        });
        let gradient = match masks.first() {
            Some(mask) => {
                let g = self
                    .mask_image
                    .get_or_insert_with(|| new_mask(CAGradientLayer::new(), scroll));
                if scroll {
                    // Inside the clip the gradient is local to it.
                    let frame = if clip.is_some() {
                        local
                    } else {
                        layer.bounds()
                    };
                    crate::decor::quiet_frame(g, frame);
                } else {
                    g.setFrame(local);
                }
                shape_gradient(g, mask, local.size);
                Some(g.clone())
            }
            None => self.mask_image.take().and(None),
        };
        let shape = match clip {
            Some(clip) => {
                // Core Animation cannot animate between paths of different
                // segments.
                let animates = self
                    .clip_shape
                    .as_ref()
                    .is_some_and(|c| c.interpolates(clip));
                let s = self
                    .clip
                    .get_or_insert_with(|| new_mask(CAShapeLayer::new(), scroll))
                    .clone();
                crate::decor::quiet_frame(&s, if scroll { layer.bounds() } else { local });
                let path = clip_outline(clip, local.size);
                s.setFillRule(clip_fill_rule(clip));
                if !animates {
                    s.removeAnimationForKey(ns_string!("path"));
                }
                s.setPath(Some(&path));
                self.clip_shape = Some(clip.clone());
                Some(s)
            }
            None => {
                self.clip_shape = None;
                self.clip.take().and(None)
            }
        };
        let top: Option<&CALayer> = match (&shape, &gradient) {
            (Some(shape), gradient) => {
                // SAFETY: the shape owns the gradient as its mask, which has
                // no superlayer of its own.
                unsafe { shape.setMask(gradient.as_deref().map(|g| &**g)) };
                Some(shape)
            }
            (None, Some(gradient)) => Some(gradient),
            (None, None) => None,
        };
        if top.is_some() || ours {
            // SAFETY: the layer owns the mask, which has no superlayer of
            // its own (or none).
            unsafe { layer.setMask(top) };
        }
        if scroll {
            crate::native_view::set_scroll_mask(view, top);
        }
    }

    /// `backdrop-filter: blur()`: a system blur behind the content, its
    /// material from `backdropMaterial` and its strength set by holding a
    /// property animator at a fraction; or, for `glassEffect`, a glass
    /// material in the blur's place. Interactive glass holds `glass`, the
    /// view with the children, in its content view.
    fn set_backdrop(
        &mut self,
        view: &UIView,
        glass: Option<&UIView>,
        spec: BackdropSpec,
        local: CGRect,
        corners: BackdropCorners,
        mtm: MainThreadMarker,
    ) {
        // A blur needs a radius to draw; glass draws without one.
        if spec.radius <= 0.0 && spec.glass == GlassEffect::None && spec.container_spacing <= 0.0 {
            self.backdrop = None;
            return;
        }
        if self
            .backdrop
            .as_ref()
            .is_none_or(|b| !b.spec.same_effect(&spec))
        {
            // The children stay in the window while the old effect view
            // goes: leaving it would take a focused input's keyboard down.
            if let Some(glass) = glass
                && self.backdrop.is_some()
            {
                view.addSubview(glass);
            }
            self.backdrop = None;
            // Glass wherever UIKit has it. Where it does not (before iOS
            // 26), the view falls back to its blur, and one that asked for
            // glass alone draws nothing.
            let effect = if spec.container_spacing > 0.0 {
                let class = AnyClass::get(c"UIGlassContainerEffect")
                    .expect("hosts_glass checked UIKit availability");
                // SAFETY: UIKit's UIVisualEffect subclass, created on the main
                // thread; its spacing property takes a CGFloat.
                unsafe {
                    let effect: Retained<UIVisualEffect> = msg_send![class, new];
                    let _: () = msg_send![&effect, setSpacing: spec.container_spacing as CGFloat];
                    Some(effect)
                }
            } else {
                glass_effect(spec.glass, spec.interactive)
            };
            if effect.is_none() && spec.radius <= 0.0 {
                return;
            }
            let is_glass = effect.is_some();
            let plain = effect.is_none() && spec.plain;
            let effect_view = if plain {
                Retained::into_super(PlainBlur::new(spec.radius, mtm))
            } else {
                UIVisualEffectView::initWithEffect(UIVisualEffectView::alloc(mtm), None)
            };
            effect_view.setUserInteractionEnabled(false);
            let animator = match effect {
                Some(glass) => {
                    set_glass_tint(&glass, spec.tint);
                    effect_view.setEffect(Some(&glass));
                    None
                }
                None if plain => {
                    let blur =
                        UIBlurEffect::effectWithStyle(blur_style(spec.material, spec.dark), mtm);
                    effect_view.setEffect(Some(&blur));
                    None
                }
                None => Some(blur_animator(effect_view.clone(), spec, mtm)),
            };
            view.insertSubview_atIndex(&effect_view, 0);
            // Below the background's fill layer and every effect, which are
            // sublayers of the same layer. Interactive glass holds that
            // paint with the children, and draws its material in a layer
            // beside the one `layer()` answers once in a window (UIKit's own
            // stack of the two): a position there would put the children
            // under the material.
            if !spec.interactive {
                effect_view.layer().setZPosition(BACKDROP_Z);
            }
            self.backdrop = Some(Backdrop {
                view: effect_view,
                animator,
                spec,
                is_glass,
                glass_corners: None,
                mask: None,
            });
        }
        if let Some(b) = &mut self.backdrop {
            b.view.setFrame(local);
            // Touches reach the children inside interactive glass, which
            // reacts to them; other effect views leave them to the view.
            b.view.setUserInteractionEnabled(glass.is_some());
            if let Some(glass) = glass {
                let content = b.view.contentView();
                if glass.superview().as_deref() != Some(&*content) {
                    content.addSubview(glass);
                }
                glass.setFrame(local);
            }
            if b.spec.tint != spec.tint {
                update_glass_tint(&b.view, spec.tint);
            }
            b.spec = spec;
            let radii = corners.fitted;
            let radius = radii.shared().map(|r| r.0);
            let overflow = radius.is_some_and(|r| !spec.clips_to_bounds(r));
            if glass.is_some()
                && let Some(native) = view.downcast_ref::<crate::native_view::NshView>()
            {
                native.set_glass_overflow(overflow);
            }
            if b.is_glass {
                let key = if overflow {
                    GlassCornerKey::Uniform(0.0)
                } else {
                    GlassCornerKey::from_radii(corners.raw, corners.fitted)
                };
                if b.glass_corners != Some(key) && set_glass_corners(&b.view, key) {
                    if b.mask.take().is_some() {
                        b.view.setMaskView(None);
                    }
                    b.glass_corners = Some(key);
                }
                if b.glass_corners.is_some() {
                    b.view.setClipsToBounds(!overflow);
                }
            }
            if b.glass_corners.is_none() {
                let layer = b.view.layer();
                match radius {
                    Some(r) => {
                        // A shape the corners draw: the mask of another shape
                        // goes.
                        if b.mask.take().is_some() {
                            b.view.setMaskView(None);
                        }
                        crate::decor::set_corners(
                            &layer,
                            r as CGFloat,
                            crate::decor::corner_mask(&radii),
                            radii.continuous,
                        );
                        b.view.setClipsToBounds(!overflow);
                    }
                    None => {
                        b.view.setClipsToBounds(false);
                        layer.setCornerRadius(0.0);
                        // Through `maskView`, the only mask an effect view
                        // supports: one on its layer (or a superview's) makes
                        // the system leave the backdrop out. UIKit copies the
                        // mask view when it is set, so a mask view changed
                        // afterwards does not reshape the effect: a new size or
                        // shape takes a new mask view, made whole before it is
                        // set.
                        let shape = (local.size, radii);
                        if b.mask != Some(shape) {
                            let bounds = CGRect::new(CGPoint::new(0.0, 0.0), local.size);
                            let mask = UIView::initWithFrame(UIView::alloc(mtm), bounds);
                            mask.setBackgroundColor(Some(&UIColor::blackColor()));
                            mask.setUserInteractionEnabled(false);
                            let path = CAShapeLayer::new();
                            path.setPath(Some(&rounded(bounds, radii)));
                            // SAFETY: a fresh mask layer owned by the mask view,
                            // which is no effect view.
                            unsafe { mask.layer().setMask(Some(&path)) };
                            b.view.setMaskView(None);
                            b.view.setMaskView(Some(&mask));
                            b.mask = Some(shape);
                        }
                    }
                }
            }
        }
    }
}

/// Keeps `layers` at `n`, adding new ones from `make` to `parent`.
fn resize<L: AsRef<CALayer>>(
    layers: &mut Vec<Retained<L>>,
    n: usize,
    parent: &CALayer,
    make: impl Fn() -> Retained<L>,
) {
    while layers.len() > n {
        if let Some(l) = layers.pop() {
            l.as_ref().removeFromSuperlayer();
        }
    }
    while layers.len() < n {
        let l = make();
        parent.addSublayer(l.as_ref());
        layers.push(l);
    }
}

/// A scroll mask's top-left anchor keeps a resize from changing position:
/// `Decor::apply_along` animates its size without overriding the scroll.
fn new_mask<L: AsRef<CALayer>>(mask: Retained<L>, scroll: bool) -> Retained<L> {
    if scroll {
        mask.as_ref().setAnchorPoint(CGPoint::ZERO);
    }
    mask
}

/// The even-odd shape mask of `layer` (created on first use).
fn mask_layer(layer: &CALayer) -> Retained<CAShapeLayer> {
    // SAFETY: masks of effect layers are always shape layers owned here.
    if let Some(m) = layer.mask()
        && let Ok(m) = m.downcast::<CAShapeLayer>()
    {
        return m;
    }
    let m = CAShapeLayer::new();
    // SAFETY: an immutable Core Animation constant.
    m.setFillRule(unsafe { kCAFillRuleEvenOdd });
    // SAFETY: a fresh mask layer, owned by `layer`.
    unsafe { layer.setMask(Some(&m)) };
    m
}

fn grow(rect: CGRect, d: CGFloat) -> CGRect {
    CGRect::new(
        CGPoint::new(rect.origin.x - d, rect.origin.y - d),
        CGSize::new(
            (rect.size.width + 2.0 * d).max(0.0),
            (rect.size.height + 2.0 * d).max(0.0),
        ),
    )
}

fn offset(rect: CGRect, x: f32, y: f32) -> CGRect {
    CGRect::new(
        CGPoint::new(rect.origin.x + x as CGFloat, rect.origin.y + y as CGFloat),
        rect.size,
    )
}

/// Radii grown by `d` (shrunk when negative), corners without a radius
/// staying square.
fn grown(radii: CornerRadii, d: Points) -> CornerRadii {
    let g = |r: Points| {
        if r > Points::ZERO {
            (r + d).max(Points::ZERO)
        } else {
            Points::ZERO
        }
    };
    CornerRadii {
        top_left: g(radii.top_left),
        top_right: g(radii.top_right),
        bottom_right: g(radii.bottom_right),
        bottom_left: g(radii.bottom_left),
        ..radii
    }
}

/// Adds a rounded rectangle to `path` counterclockwise (a hole under the
/// non-zero rule of shadow paths).
fn add_reversed(path: &CFRetained<CGMutablePath>, rect: CGRect, radii: CornerRadii) {
    crate::decor::add_rounded(path, rect, radii, true);
}

/// Configures `g` to draw `gradient` over a `size` box.
fn shape_gradient(g: &CAGradientLayer, gradient: &Gradient, size: CGSize) {
    let (w, h) = (size.width.max(1.0), size.height.max(1.0));
    // How far along the gradient line the layer's `0..1` reaches: the
    // line, but a repeating radial gradient's rings past the ending shape
    // to the farthest corner (Core Animation repeats nothing).
    let reach = shape_gradient_geometry(g, gradient, w, h);
    let stops = gradient.unrolled_stops(
        nsh_core::Size::new(nsh_core::Points(w as f32), nsh_core::Points(h as f32)),
        nsh_core::geometry::Percentage(reach as f32),
    );
    // A transparent stop takes its neighbor's hue (as CSS's premultiplied
    // mixing does), so fades to transparent do not darken.
    let colors: Vec<Retained<objc2::runtime::AnyObject>> = (0..stops.len())
        .map(|i| {
            let c = stops[i].0;
            let c = if c.is_transparent() {
                let neighbor = stops[i + 1..]
                    .iter()
                    .chain(stops[..i].iter().rev())
                    .map(|(n, _)| *n)
                    .find(|n| !n.is_transparent());
                neighbor.map_or(c, |n| Color(n.0 & 0xffff_ff00))
            } else {
                c
            };
            let color = crate::text::cg_color(c);
            // SAFETY: a CGColor, which `colors` takes; CF objects are
            // Objective-C objects.
            unsafe {
                Retained::from_raw(CFRetained::into_raw(color).as_ptr().cast()).expect("color")
            }
        })
        .collect();
    let locations: Vec<Retained<NSNumber>> = stops
        .iter()
        .map(|(_, p)| NSNumber::new_f64(p.0 as f64))
        .collect();
    // SAFETY: an array of CGColors, as `colors` documents.
    unsafe { g.setColors(Some(&NSArray::from_retained_slice(&colors))) };
    g.setLocations(Some(&NSArray::from_retained_slice(&locations)));
}

/// Sets `g`'s type and its start and end points for `gradient` over a
/// `w` × `h` box; how far along the gradient line its end point is.
fn shape_gradient_geometry(
    g: &CAGradientLayer,
    gradient: &Gradient,
    w: CGFloat,
    h: CGFloat,
) -> CGFloat {
    match gradient.kind {
        GradientKind::Radial {
            circle,
            size: extent,
            x,
            y,
        } => {
            // SAFETY: an immutable Core Animation constant.
            g.setType(unsafe { kCAGradientLayerRadial });
            let (cx, cy) = (x.0 as CGFloat * w, y.0 as CGFloat * h);
            let (dx, dy) = match extent {
                GradientSize::ClosestSide => (cx.min(w - cx), cy.min(h - cy)),
                GradientSize::FarthestSide => (cx.max(w - cx), cy.max(h - cy)),
                GradientSize::ClosestCorner => {
                    let (a, b) = (cx.min(w - cx), cy.min(h - cy));
                    (a * std::f64::consts::SQRT_2, b * std::f64::consts::SQRT_2)
                }
                GradientSize::FarthestCorner => {
                    let (a, b) = (cx.max(w - cx), cy.max(h - cy));
                    (a * std::f64::consts::SQRT_2, b * std::f64::consts::SQRT_2)
                }
            };
            let (rx, ry) = if circle {
                let r = match extent {
                    GradientSize::ClosestSide => dx.min(dy),
                    GradientSize::FarthestSide => dx.max(dy),
                    _ => {
                        let (a, b) = (dx / std::f64::consts::SQRT_2, dy / std::f64::consts::SQRT_2);
                        (a * a + b * b).sqrt()
                    }
                };
                (r, r)
            } else {
                (dx, dy)
            };
            // The farthest corner, in radii of the ending shape.
            let reach = if gradient.repeating && rx > 0.0 && ry > 0.0 {
                (cx.max(w - cx) / rx).hypot(cy.max(h - cy) / ry).max(1.0)
            } else {
                1.0
            };
            g.setStartPoint(CGPoint::new(cx / w, cy / h));
            g.setEndPoint(CGPoint::new((cx + rx * reach) / w, (cy + ry * reach) / h));
            reach
        }
        GradientKind::Conic { from, x, y } => {
            // SAFETY: an immutable Core Animation constant.
            g.setType(unsafe { kCAGradientLayerConic });
            let (x, y) = (x.0 as CGFloat, y.0 as CGFloat);
            g.setStartPoint(CGPoint::new(x, y));
            // Core Animation starts at the end point's direction, clockwise
            // from the right; CSS starts up.
            let a = from.0 as f64 - std::f64::consts::FRAC_PI_2;
            g.setEndPoint(CGPoint::new(x + a.cos() / 2.0, y + a.sin() / 2.0));
            1.0
        }
        kind => {
            // SAFETY: an immutable Core Animation constant.
            g.setType(unsafe { kCAGradientLayerAxial });
            let box_size =
                nsh_core::Size::new(nsh_core::Points(w as f32), nsh_core::Points(h as f32));
            let angle = kind
                .linear_angle(box_size)
                .unwrap_or(nsh_core::geometry::deg(180.0));
            // CSS: the gradient line through the center at `angle` (0 up,
            // clockwise), long enough that corners get the end colors.
            let (s, c) = (angle.0 as f64).sin_cos();
            let len = (w * s).abs() + (h * c).abs();
            let (dx, dy) = (s * len / 2.0, -c * len / 2.0);
            let (cx, cy) = (w / 2.0, h / 2.0);
            g.setStartPoint(CGPoint::new((cx - dx) / w, (cy - dy) / h));
            g.setEndPoint(CGPoint::new((cx + dx) / w, (cy + dy) / h));
            1.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backdrop(glass: GlassEffect, tint: Option<Color>) -> BackdropSpec {
        BackdropSpec {
            radius: 12.0,
            material: BackdropMaterial::Regular,
            dark: false,
            glass,
            container_spacing: 0.0,
            overflow_hidden: false,
            tint,
            interactive: false,
            plain: false,
        }
    }

    #[test]
    fn rectangular_glass_container_follows_overflow_without_rebuilding() {
        let visible = BackdropSpec {
            radius: 0.0,
            interactive: true,
            container_spacing: 16.0,
            ..backdrop(GlassEffect::None, None)
        };
        let hidden = BackdropSpec {
            overflow_hidden: true,
            ..visible
        };
        assert!(visible.same_effect(&hidden));
        assert!(hidden.clips_to_bounds(0.0));
        assert!(!visible.clips_to_bounds(0.0));
        assert!(visible.clips_to_bounds(12.0));
        assert!(backdrop(GlassEffect::Regular, None).clips_to_bounds(0.0));
    }

    /// A tint is written to the effect view that is already there: with
    /// everything else equal, only the tint differs.
    #[test]
    fn a_tint_change_keeps_the_effect_view() {
        let plain = backdrop(GlassEffect::Regular, None);
        let tinted = backdrop(GlassEffect::Regular, Some(Color::rgba(255, 0, 0, 255)));
        assert!(plain.same_effect(&tinted));
    }

    /// A change the effect view cannot take in place still rebuilds it.
    #[test]
    fn a_different_effect_rebuilds_the_view() {
        let base = backdrop(GlassEffect::Regular, Some(Color::BLACK));
        assert!(!base.same_effect(&backdrop(GlassEffect::Clear, Some(Color::BLACK))));
        let mut other = base;
        other.radius = 8.0;
        assert!(!base.same_effect(&other));
        other = base;
        other.material = BackdropMaterial::Thin;
        assert!(!base.same_effect(&other));
        other = base;
        other.dark = true;
        assert!(!base.same_effect(&other));
        other = base;
        other.plain = true;
        assert!(!base.same_effect(&other));
        other = base;
        other.interactive = true;
        assert!(!base.same_effect(&other));
    }

    /// Only interactive glass where UIKit draws glass holds the children;
    /// other views never ask whether UIKit has glass.
    #[test]
    fn interactive_glass_hosts_the_children_where_uikit_has_glass() {
        let glass = |effect, interactive| ViewStyle {
            glass_effect: effect,
            glass_interactive: interactive,
            ..ViewStyle::default()
        };
        let unasked = || -> bool { panic!("asked whether UIKit has glass") };
        let (yes, no) = (|| true, || false);
        let (regular, clear) = (GlassEffect::Regular, GlassEffect::Clear);
        assert!(!hosts_glass_with(&ViewStyle::default(), unasked));
        assert!(!hosts_glass_with(&glass(regular, false), unasked));
        assert!(!hosts_glass_with(&glass(GlassEffect::None, true), unasked));
        assert!(hosts_glass_with(&glass(regular, true), yes));
        assert!(hosts_glass_with(&glass(clear, true), yes));
        // Before iOS 26 the blur stands in: nothing to hold the children.
        assert!(!hosts_glass_with(&glass(regular, true), no));
    }

    #[test]
    fn glass_corner_key_maps_capsule_uniform_and_independent_radii() {
        let uniform = |r: f32| CornerRadii {
            top_left: px(r),
            top_right: px(r),
            bottom_right: px(r),
            bottom_left: px(r),
            continuous: true,
        };
        assert_eq!(
            GlassCornerKey::from_radii(uniform(9999.0), uniform(22.0)),
            GlassCornerKey::Capsule
        );
        assert_eq!(
            GlassCornerKey::from_radii(uniform(999.0), uniform(22.0)),
            GlassCornerKey::Uniform(999.0)
        );
        assert_eq!(
            GlassCornerKey::from_radii(uniform(16.0), uniform(16.0)),
            GlassCornerKey::Uniform(16.0)
        );
        assert_eq!(
            GlassCornerKey::from_radii(uniform(0.0), uniform(0.0)),
            GlassCornerKey::Uniform(0.0)
        );
        let mixed = CornerRadii {
            top_left: px(14.0),
            top_right: px(14.0),
            bottom_right: px(0.0),
            bottom_left: px(0.0),
            continuous: true,
        };
        assert_eq!(
            GlassCornerKey::from_radii(mixed, mixed),
            GlassCornerKey::Independent([14.0, 14.0, 0.0, 0.0])
        );
    }

    /// `UIVisualEffectView` carrying `UIGlassEffect` takes its corners through
    /// `UIView.cornerConfiguration` on iOS 26+, so layout passes and UIKit
    /// glass/menu transitions never reset rounded capsules to sharp corners,
    /// and unequal corners resolve natively without a `maskView`.
    #[test]
    fn glass_backdrop_applies_corner_configuration_across_shapes_and_resizes() {
        if !has_glass() {
            return;
        }
        // SAFETY: the views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let effective = |view: &UIView, corner: usize| -> f64 {
            // SAFETY: `UIView.effectiveRadiusForCorner:` takes a `UIRectCorner`
            // bitmask and returns `CGFloat` (iOS 26+).
            unsafe { msg_send![view, effectiveRadiusForCorner: corner] }
        };
        const TL: usize = 1 << 0;
        const TR: usize = 1 << 1;
        const BL: usize = 1 << 2;
        const BR: usize = 1 << 3;
        let corners_of = |view: &UIView| -> [f64; 4] {
            [
                effective(view, TL),
                effective(view, TR),
                effective(view, BR),
                effective(view, BL),
            ]
        };

        let host = UIView::new(mtm);
        host.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(200.0, 44.0)));
        let mut decor = crate::decor::Decor::default();
        let make_style = |radii: [f32; 4], interactive: bool| ViewStyle {
            glass_effect: GlassEffect::Regular,
            glass_interactive: interactive,
            corner_radius: nsh_core::Corners {
                top_left: Some(px(radii[0])),
                top_right: Some(px(radii[1])),
                bottom_right: Some(px(radii[2])),
                bottom_left: Some(px(radii[3])),
            },
            ..ViewStyle::default()
        };

        let backdrop_of = |host: &UIView| -> Retained<UIVisualEffectView> {
            host.subviews()
                .iter()
                .find_map(|v| v.downcast::<UIVisualEffectView>().ok())
                .expect("glass backdrop UIVisualEffectView")
        };

        // 1. Interactive capsule (`rounded-full` = 9999) resolves to half the
        //    short side, tracks resizes, and survives `layer.cornerRadius = 0`
        //    followed by a UIKit layout pass.
        let capsule = make_style([9999.0; 4], true);
        decor.apply(&host, Kind::View, &capsule, Color::TRANSPARENT, mtm);
        let backdrop = backdrop_of(&host);
        backdrop.layoutIfNeeded();
        assert_eq!(corners_of(&backdrop), [22.0, 22.0, 22.0, 22.0]);
        assert!(backdrop.maskView().is_none());

        // Simulate UIKit resetting `layer.cornerRadius` during a menu/glass
        // transition and re-laying out the effect view.
        backdrop.layer().setCornerRadius(0.0);
        backdrop.setNeedsLayout();
        backdrop.layoutIfNeeded();
        assert_eq!(corners_of(&backdrop), [22.0, 22.0, 22.0, 22.0]);

        // Resize the capsule: `capsuleConfiguration` scales automatically.
        host.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(200.0, 60.0)));
        decor.apply(&host, Kind::View, &capsule, Color::TRANSPARENT, mtm);
        let backdrop = backdrop_of(&host);
        backdrop.layoutIfNeeded();
        assert_eq!(corners_of(&backdrop), [30.0, 30.0, 30.0, 30.0]);

        // 2. Uniform fixed radius clamps to half the short side when shrunk.
        let uniform = make_style([16.0; 4], true);
        decor.apply(&host, Kind::View, &uniform, Color::TRANSPARENT, mtm);
        let backdrop = backdrop_of(&host);
        backdrop.layoutIfNeeded();
        assert_eq!(corners_of(&backdrop), [16.0, 16.0, 16.0, 16.0]);

        host.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(200.0, 20.0)));
        decor.apply(&host, Kind::View, &uniform, Color::TRANSPARENT, mtm);
        let backdrop = backdrop_of(&host);
        backdrop.layoutIfNeeded();
        assert_eq!(corners_of(&backdrop), [10.0, 10.0, 10.0, 10.0]);

        // 3. Independent per-corner radii resolve natively without a `maskView`.
        host.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(200.0, 44.0)));
        let mixed = make_style([20.0, 12.0, 8.0, 0.0], false);
        decor.apply(&host, Kind::View, &mixed, Color::TRANSPARENT, mtm);
        let backdrop = backdrop_of(&host);
        backdrop.layoutIfNeeded();
        assert_eq!(corners_of(&backdrop), [20.0, 12.0, 8.0, 0.0]);
        assert!(backdrop.maskView().is_none());

        // 4. Updating glass tint keeps the same `UIVisualEffectView` and
        //    preserves `cornerConfiguration`.
        let mut tinted = make_style([9999.0; 4], true);
        tinted.glass_tint_color = Some(Color::rgba(0, 122, 255, 64));
        decor.apply(&host, Kind::View, &capsule, Color::TRANSPARENT, mtm);
        let before_ptr = Retained::as_ptr(&backdrop_of(&host));
        decor.apply(&host, Kind::View, &tinted, Color::TRANSPARENT, mtm);
        let after = backdrop_of(&host);
        assert_eq!(Retained::as_ptr(&after), before_ptr);
        after.layoutIfNeeded();
        assert_eq!(corners_of(&after), [22.0, 22.0, 22.0, 22.0]);

        // 5. Rebuilding the effect view (switching glass style or toggling
        //    `interactive`) re-applies `cornerConfiguration` on the new view.
        let mut clear_static = make_style([14.0; 4], false);
        clear_static.glass_effect = GlassEffect::Clear;
        decor.apply(&host, Kind::View, &clear_static, Color::TRANSPARENT, mtm);
        let rebuilt = backdrop_of(&host);
        assert_ne!(Retained::as_ptr(&rebuilt), before_ptr);
        rebuilt.layoutIfNeeded();
        assert_eq!(corners_of(&rebuilt), [14.0, 14.0, 14.0, 14.0]);

        // 6. Independent corners clamp cleanly when the view shrinks (UIKit
        //    clamps each corner's effective radius to half the short side).
        let tall_top = make_style([30.0, 30.0, 0.0, 0.0], false);
        host.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(200.0, 20.0)));
        decor.apply(&host, Kind::View, &tall_top, Color::TRANSPARENT, mtm);
        let backdrop = backdrop_of(&host);
        backdrop.layoutIfNeeded();
        assert_eq!(corners_of(&backdrop), [10.0, 10.0, 0.0, 0.0]);
        assert!(backdrop.maskView().is_none());

        // 7. Zero radius resets back to sharp corners.
        let sharp = make_style([0.0; 4], false);
        decor.apply(&host, Kind::View, &sharp, Color::TRANSPARENT, mtm);
        let backdrop = backdrop_of(&host);
        backdrop.layoutIfNeeded();
        assert_eq!(corners_of(&backdrop), [0.0, 0.0, 0.0, 0.0]);

        // 8. Glass container transitioning between rounded, zero-radius overflow=visible,
        //    and zero-radius overflow=hidden clears UICornerConfiguration and updates clipping.
        let make_container = |r: f32, overflow_hidden: bool| ViewStyle {
            glass_container_spacing: px(16.0),
            overflow_hidden,
            corner_radius: nsh_core::Corners {
                top_left: Some(px(r)),
                top_right: Some(px(r)),
                bottom_right: Some(px(r)),
                bottom_left: Some(px(r)),
            },
            ..ViewStyle::default()
        };
        let mut cdecor = crate::decor::Decor::default();
        let chost = UIView::new(mtm);
        chost.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(200.0, 44.0)));
        cdecor.apply(
            &chost,
            Kind::View,
            &make_container(12.0, true),
            Color::TRANSPARENT,
            mtm,
        );
        let cb = backdrop_of(&chost);
        cb.layoutIfNeeded();
        assert_eq!(corners_of(&cb), [12.0, 12.0, 12.0, 12.0]);
        assert!(cb.clipsToBounds());

        cdecor.apply(
            &chost,
            Kind::View,
            &make_container(0.0, false),
            Color::TRANSPARENT,
            mtm,
        );
        let cb = backdrop_of(&chost);
        cb.layoutIfNeeded();
        assert_eq!(corners_of(&cb), [0.0, 0.0, 0.0, 0.0]);
        assert!(!cb.clipsToBounds());

        cdecor.apply(
            &chost,
            Kind::View,
            &make_container(0.0, true),
            Color::TRANSPARENT,
            mtm,
        );
        let cb = backdrop_of(&chost);
        cb.layoutIfNeeded();
        assert_eq!(corners_of(&cb), [0.0, 0.0, 0.0, 0.0]);
        assert!(cb.clipsToBounds());

        cdecor.apply(
            &chost,
            Kind::View,
            &make_container(0.0, false),
            Color::TRANSPARENT,
            mtm,
        );
        let cb = backdrop_of(&chost);
        cb.layoutIfNeeded();
        assert!(!cb.clipsToBounds());

        cdecor.apply(
            &chost,
            Kind::View,
            &make_container(12.0, true),
            Color::TRANSPARENT,
            mtm,
        );
        let cb = backdrop_of(&chost);
        cb.layoutIfNeeded();
        assert_eq!(corners_of(&cb), [12.0, 12.0, 12.0, 12.0]);
        assert!(cb.clipsToBounds());
    }

    /// Plain `backdropFilter: blur(...)` views (without `UIGlassEffect`) keep
    /// the existing `CALayer` / `maskView` corner path.
    #[test]
    fn blur_backdrop_without_glass_keeps_layer_and_mask_view_corners() {
        // SAFETY: the views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let host = UIView::new(mtm);
        host.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(120.0, 40.0)));
        let mut decor = crate::decor::Decor::default();
        let make_blur = |radii: [f32; 4]| ViewStyle {
            effects: Some(std::sync::Arc::new(nsh_core::Effects {
                backdrop_filters: vec![Filter::Blur(px(12.0))],
                ..nsh_core::Effects::default()
            })),
            corner_radius: nsh_core::Corners {
                top_left: Some(px(radii[0])),
                top_right: Some(px(radii[1])),
                bottom_right: Some(px(radii[2])),
                bottom_left: Some(px(radii[3])),
            },
            ..ViewStyle::default()
        };
        let backdrop_of = |host: &UIView| -> Retained<UIVisualEffectView> {
            host.subviews()
                .iter()
                .find_map(|v| v.downcast::<UIVisualEffectView>().ok())
                .expect("blur backdrop UIVisualEffectView")
        };

        decor.apply(
            &host,
            Kind::View,
            &make_blur([12.0; 4]),
            Color::TRANSPARENT,
            mtm,
        );
        let backdrop = backdrop_of(&host);
        assert_eq!(backdrop.layer().cornerRadius(), 12.0);
        assert!(backdrop.clipsToBounds());
        assert!(backdrop.maskView().is_none());

        decor.apply(
            &host,
            Kind::View,
            &make_blur([12.0, 12.0, 0.0, 0.0]),
            Color::TRANSPARENT,
            mtm,
        );
        let backdrop = backdrop_of(&host);
        assert_eq!(backdrop.layer().cornerRadius(), 12.0);
        assert!(backdrop.clipsToBounds());
        assert!(backdrop.maskView().is_none());

        decor.apply(
            &host,
            Kind::View,
            &make_blur([16.0, 8.0, 4.0, 0.0]),
            Color::TRANSPARENT,
            mtm,
        );
        let backdrop = backdrop_of(&host);
        assert_eq!(backdrop.layer().cornerRadius(), 0.0);
        assert!(!backdrop.clipsToBounds());
        assert!(backdrop.maskView().is_some());
    }
}
