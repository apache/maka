//! Effects beyond classic view styles, as Core Animation layers of a view:
//! layered and inset box shadows, gradient backgrounds, outlines, a
//! brightness veil below 1 under an opaque background and the color matrix
//! otherwise, `mixBlendMode` and a backdrop (an `NSVisualEffectView`
//! blurring what the window shows behind the view: Core Animation's
//! `backgroundFilters` do nothing in AppKit windows): its material from
//! `macos={{ backdrop }}`, or core's popover material; or, for
//! `glassEffect` on macOS 26 and later, an `NSGlassEffectView` (tinted by
//! `glassTintColor`), both looked up at run time.
//!
//! CSS draws a box shadow only outside the box. Under an opaque background
//! (a fill layer, or a gradient, which draw above them) outer shadow layers
//! are plain `shadowPath` casters; otherwise they are masked to everything
//! but the box, so that they can sit above the view's own background
//! (sublayers always draw over a layer's contents) without covering it.
//! Masks are what the window server pays for on every frame the view moves:
//! a scroll of the gallery's Lists (a shadow on every card) was composited
//! at ~60 of 120 Hz with them. Inset shadows are clipped by their holder's
//! rounded bounds for the same reason, masked only for differing corners.
//! The window server also blurs a shadow again whenever its path changes: a
//! blurred inset shadow whose box changes size is drawn once into a picture
//! that stretches instead ([`InsetCaster`]).
//! In-process renderings (`shot`) do not show unmasked outer shadows.

use std::cell::Cell;

use nsh_core::{
    BlendMode, BorderStyle, BoxShadow, ClipPath, Color, CornerRadii, Filter, GlassEffect, Gradient,
    GradientKind, GradientSize, MacOsBackdrop, MacOsBackdropBlending, MacOsBackdropMaterial,
    MacOsBackdropState, ViewStyle,
    canvas::FillRule,
    geometry::{Points, px},
};
use objc2::{
    DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject},
};
use objc2_app_kit::{
    NSColor, NSResponder, NSUserInterfaceItemIdentification as _, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindowOrderingMode,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGImage, CGMutablePath};
use objc2_foundation::{
    NSArray, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSString, ns_string,
};
use objc2_quartz_core::{
    CAGradientLayer, CALayer, CAShapeLayer, CAShapeLayerFillRule, kCAFillRuleEvenOdd,
    kCAFillRuleNonZero, kCAGradientLayerAxial, kCAGradientLayerConic, kCAGradientLayerRadial,
    kCALineCapButt, kCALineCapRound,
};

use crate::{
    decor::{cg_color, inset, rounded},
    view::{Container, NshView, ViewState},
};

/// Backdrop blurs sit below the background.
const BACKDROP_Z: CGFloat = -1024.0 - 0.5;
/// Shadows sit below the background and the children.
const SHADOW_Z: CGFloat = -2048.0;
/// Gradients sit above the background color, below borders.
const GRADIENT_Z: CGFloat = -1024.0 + 0.25;
/// Inset shadows sit above backgrounds, below borders.
const INSET_Z: CGFloat = -1024.0 + 0.5;
/// Outlines and the brightness veil are above everything.
const OUTLINE_Z: CGFloat = 2048.0;
const VEIL_Z: CGFloat = 2049.0;

/// `mixBlendMode` as a Core Animation compositing filter name: `None` for
/// `normal`, which clears any filter.
fn blend_name(mode: BlendMode) -> Option<&'static NSString> {
    Some(match mode {
        BlendMode::Normal => return None,
        BlendMode::Multiply => ns_string!("multiplyBlendMode"),
        BlendMode::Screen => ns_string!("screenBlendMode"),
        BlendMode::Overlay => ns_string!("overlayBlendMode"),
        BlendMode::Darken => ns_string!("darkenBlendMode"),
        BlendMode::Lighten => ns_string!("lightenBlendMode"),
        BlendMode::ColorDodge => ns_string!("colorDodgeBlendMode"),
        BlendMode::ColorBurn => ns_string!("colorBurnBlendMode"),
        BlendMode::HardLight => ns_string!("hardLightBlendMode"),
        BlendMode::SoftLight => ns_string!("softLightBlendMode"),
        BlendMode::Difference => ns_string!("differenceBlendMode"),
        BlendMode::Exclusion => ns_string!("exclusionBlendMode"),
        BlendMode::Hue => ns_string!("hueBlendMode"),
        BlendMode::Saturation => ns_string!("saturationBlendMode"),
        BlendMode::Color => ns_string!("colorBlendMode"),
        BlendMode::Luminosity => ns_string!("luminosityBlendMode"),
        BlendMode::PlusDarker => ns_string!("plusD"),
        BlendMode::PlusLighter => ns_string!("plusL"),
    })
}

/// Applies `mixBlendMode` to `layer`, the layer that draws the view whole.
///
/// A view's content layer (text, canvases), its fill layers and the
/// container its clipped children live in are all its own layer's
/// sublayers, so the filter composites the view as one with what is behind
/// it (as the iOS backend's does). A view that gains or loses a container
/// keeps the filter where it was: the view's layer stays the outermost.
/// `normal` removes the filter.
pub(crate) fn set_blend(layer: &CALayer, mode: BlendMode) {
    let name: Option<&NSString> = blend_name(mode);
    // SAFETY: Core Animation takes filter names (strings) here.
    unsafe { layer.setCompositingFilter(name.map(|n| n.as_ref())) };
}

/// The effect layers of one view.
#[derive(Default)]
pub(crate) struct Visual {
    /// The holder masked to all but the box, and one caster per shadow.
    shadows: Option<(Retained<CALayer>, Vec<Retained<CAShapeLayer>>)>,
    /// The holder clipped to the padding box, and one caster per shadow.
    insets: Option<(Retained<CALayer>, Vec<InsetCaster>)>,
    gradients: Vec<Retained<CAGradientLayer>>,
    outline: Option<Retained<CAShapeLayer>>,
    /// The black veil `brightness()` below 1 draws.
    veil: Option<Retained<CALayer>>,
    /// The `brightness()` the layer's color matrix last drew.
    brightness: Option<f32>,
    /// The radius the layer's `CIGaussianBlur` last drew.
    foreground_blur: Option<Points>,
    backdrop: Option<Backdrop>,
    /// `maskImage`'s layer, held so it is not rebuilt every frame.
    mask_image: Option<Retained<CAGradientLayer>>,
    /// `clipPath`'s shape layer.
    clip: Option<Retained<CAShapeLayer>>,
}

/// Draws one inset shadow.
///
/// The window server blurs a shadow again each time its path changes, so a
/// box that changes size every frame (a split being dragged) paid for a blur
/// of its whole area each time. Away from the corners an inset shadow only
/// repeats along its edges: once the box changes size under the same shadow,
/// one picture of the corners draws it at every size, its middle stretched
/// (`contentsCenter`). A box that keeps its size, or a shadow that animates,
/// never needs the picture and casts as before.
struct InsetCaster {
    /// Casts the shadow from its path, or holds `slice`.
    layer: Retained<CAShapeLayer>,
    /// The stretching picture, while it draws the shadow.
    slice: Option<Retained<CALayer>>,
    /// What the last pass drew, and the padding box's size then.
    last: Option<(InsetShape, CGSize)>,
}

impl AsRef<CALayer> for InsetCaster {
    fn as_ref(&self) -> &CALayer {
        &self.layer
    }
}

/// All an inset shadow's look depends on but the box's size.
#[derive(Clone, Copy, PartialEq)]
struct InsetShape {
    shadow: BoxShadow,
    radii: CornerRadii,
}

/// What draws a view's backdrop.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BackdropKind {
    /// `NSGlassEffectView`, where AppKit has it (macOS 26 and later).
    Glass,
    /// A glass surface that clips and hosts the element content.
    ClippedGlass,
    /// `NSVisualEffectView`: an explicit macOS material, or a blur the
    /// material tints.
    Material,
    /// `PlainBlur`: a masked `backdropFilter` blur at its own radius.
    Plain,
}

/// What a backdrop draws, and what was set on its view last: only changes
/// are written, so a frame that re-applies the same style allocates
/// nothing.
struct Backdrop {
    /// The view in the view tree: the effect view, or the host of a glass
    /// view (which never takes input).
    view: Retained<NSView>,
    kind: BackdropKind,
    /// The glass view inside `view` (glass only).
    glass: Option<Retained<NSView>>,
    /// The glass style `glass` was given.
    glass_style: GlassEffect,
    /// The tint `glass` was given.
    tint: Option<Color>,
    /// Whether `glass` currently has `effectIsInteractive` enabled.
    interactive: bool,
    /// The size `glass` was given: the box's, or larger while the box's
    /// frame animates ([`glass_size`]).
    glass_size: CGSize,
    /// The material, blending and state `view` was given (material only).
    material: MacOsBackdrop,
    /// The frame, corners and bounds clipping last applied to the host:
    /// writing the same frame or corner radius again is not free, since
    /// `NSGlassEffectView` lays its SwiftUI content out again for each.
    shape: Option<(CGRect, CornerRadii, bool)>,
}

define_class!(
    /// A masked `backdropFilter`: what a progressive blur stacks. AppKit's
    /// materials blur by a radius of their own and tint, so layers of them
    /// differ in nothing but darken what is behind; this view's backdrop
    /// layer blurs by the view's radius and draws nothing else, as CSS.
    ///
    /// AppKit gives no way to say that, so it edits the layers the material
    /// is made of, each time AppKit may have made them again, through
    /// public `CALayer` API (`filters`, key-value coding). Where they are
    /// not what this expects the view stays the plain material.
    #[unsafe(super(NSVisualEffectView, NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<f32>]
    #[name = "NshPlainBlur"]
    struct PlainBlur;

    impl PlainBlur {
        #[unsafe(method(layout))]
        fn layout(&self) {
            // SAFETY: NSView's `layout`, on the main thread.
            let _: () = unsafe { msg_send![super(self), layout] };
            self.strip();
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            // SAFETY: NSView's `updateLayer`, on the main thread.
            let _: () = unsafe { msg_send![super(self), updateLayer] };
            self.strip();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            // SAFETY: NSView's method of that name, on the main thread.
            let _: () = unsafe { msg_send![super(self), viewDidChangeEffectiveAppearance] };
            self.strip();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            // SAFETY: NSView's method of that name, on the main thread.
            let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
            self.strip();
        }

        /// The blur is decoration: the app's views above it take the event
        /// (the root picks the view itself, `crate::input`).
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> Option<Retained<NSView>> {
            None
        }
    }
);

impl PlainBlur {
    fn new(frame: CGRect, radius: f32, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Cell::new(radius));
        // SAFETY: NSView's `initWithFrame:`, on an allocated view.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    /// Blurs by `radius` from now on.
    fn set_radius(&self, radius: f32) {
        self.ivars().set(radius);
        self.strip();
    }

    fn strip(&self) {
        if let Some(layer) = self.layer() {
            strip_material(&layer, self.ivars().get());
        }
    }
}

define_class!(
    /// An `NSVisualEffectView` — a native material, or the blur it tints —
    /// that never takes input: the app's views above it take the event (the
    /// root picks the view itself, `crate::input`).
    #[unsafe(super(NSVisualEffectView, NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshMaterialBackdrop"]
    struct MaterialBackdrop;

    impl MaterialBackdrop {
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> Option<Retained<NSView>> {
            None
        }
    }
);

impl MaterialBackdrop {
    fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSView's `initWithFrame:`, on an allocated view.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

/// Ivars of [`GlassBackdrop`].
struct GlassBackdropIvars {
    content: Option<Retained<Container>>,
    interactive: Cell<bool>,
}

define_class!(
    /// Clips the possibly oversized glass at the current animated box.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = GlassBackdropIvars]
    #[name = "NshGlassBackdrop"]
    struct GlassBackdrop;

    unsafe impl NSObjectProtocol for GlassBackdrop {}

    impl GlassBackdrop {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            // The content uses NSH's top-left coordinates, including while
            // the native glass is taller than its animated host.
            self.ivars().content.is_some()
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            self.ivars().content.as_ref().and_then(|content| {
                // SAFETY: NSView's hit test on the main thread.
                let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
                let interactive = self.ivars().interactive.get();
                hit.filter(|v| {
                    v.isDescendantOf(content)
                        && (interactive || v.downcast_ref::<Container>().is_none())
                })
            })
        }
    }
);

impl GlassBackdrop {
    fn new(
        frame: CGRect,
        content: Option<Retained<Container>>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(GlassBackdropIvars {
            content,
            interactive: Cell::new(false),
        });
        // SAFETY: NSView's designated initializer on the main thread.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn set_interactive(&self, interactive: bool) {
        self.ivars().interactive.set(interactive);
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

impl Drop for Backdrop {
    fn drop(&mut self) {
        self.view.removeFromSuperview();
    }
}

/// Identifies backdrop views among a view's subviews.
const BACKDROP_ID: &str = "nsh.backdrop";

/// Whether `view` is a backdrop blur or glass (nsh's, not a hosted native
/// view).
pub(crate) fn is_backdrop(view: &NSView) -> bool {
    view.identifier()
        .is_some_and(|id| id.to_string() == BACKDROP_ID)
}

/// Whether `style` draws something behind the view: an explicit macOS
/// backdrop, glass where AppKit has it, or a `backdropFilter` blur.
pub(crate) fn has_backdrop(style: &ViewStyle) -> bool {
    style.macos_backdrop.is_some()
        || (style.glass_effect != GlassEffect::None && glass_class().is_some())
        || style.effects.as_ref().is_some_and(|e| {
            e.backdrop_filters
                .iter()
                .any(|f| matches!(*f, Filter::Blur(r) if r.0 > 0.0))
        })
}

/// What draws a view's backdrop: `macos={{ backdrop }}` wins (an
/// `NSVisualEffectView` of that material, blending and state, with or
/// without a blur filter), then glass where AppKit has it (macOS 26), then
/// the `backdropFilter` blur (a [`PlainBlur`] when a mask is over it).
///
/// `glass_available` says whether this Mac has `NSGlassEffectView`: the
/// class is looked up at run time, so an older macOS keeps the blur, as
/// before.
fn backdrop_kind(
    style: &ViewStyle,
    radius: f32,
    masked: bool,
    glass_available: bool,
) -> Option<BackdropKind> {
    if style.macos_backdrop.is_some() {
        return Some(BackdropKind::Material);
    }
    if style.glass_effect != GlassEffect::None && glass_available {
        return Some(BackdropKind::Glass);
    }
    if radius > 0.0 {
        return Some(if masked {
            BackdropKind::Plain
        } else {
            BackdropKind::Material
        });
    }
    None
}

/// An `NSVisualEffectMaterial` for a material of `macos={{ backdrop }}`.
fn visual_effect_material(material: MacOsBackdropMaterial) -> NSVisualEffectMaterial {
    match material {
        MacOsBackdropMaterial::Titlebar => NSVisualEffectMaterial::Titlebar,
        MacOsBackdropMaterial::Selection => NSVisualEffectMaterial::Selection,
        MacOsBackdropMaterial::Menu => NSVisualEffectMaterial::Menu,
        MacOsBackdropMaterial::Popover => NSVisualEffectMaterial::Popover,
        MacOsBackdropMaterial::Sidebar => NSVisualEffectMaterial::Sidebar,
        MacOsBackdropMaterial::HeaderView => NSVisualEffectMaterial::HeaderView,
        MacOsBackdropMaterial::Sheet => NSVisualEffectMaterial::Sheet,
        MacOsBackdropMaterial::WindowBackground => NSVisualEffectMaterial::WindowBackground,
        MacOsBackdropMaterial::HudWindow => NSVisualEffectMaterial::HUDWindow,
        MacOsBackdropMaterial::FullScreenUI => NSVisualEffectMaterial::FullScreenUI,
        MacOsBackdropMaterial::ToolTip => NSVisualEffectMaterial::ToolTip,
        MacOsBackdropMaterial::ContentBackground => NSVisualEffectMaterial::ContentBackground,
        MacOsBackdropMaterial::UnderWindowBackground => {
            NSVisualEffectMaterial::UnderWindowBackground
        }
        MacOsBackdropMaterial::UnderPageBackground => NSVisualEffectMaterial::UnderPageBackground,
    }
}

/// An `NSVisualEffectBlendingMode` for a blending of `macos={{ backdrop }}`.
fn visual_effect_blending(blending: MacOsBackdropBlending) -> NSVisualEffectBlendingMode {
    match blending {
        MacOsBackdropBlending::WithinWindow => NSVisualEffectBlendingMode::WithinWindow,
        MacOsBackdropBlending::BehindWindow => NSVisualEffectBlendingMode::BehindWindow,
    }
}

/// An `NSVisualEffectState` for a state of `macos={{ backdrop }}`.
fn visual_effect_state(state: MacOsBackdropState) -> NSVisualEffectState {
    match state {
        MacOsBackdropState::FollowsWindowActiveState => {
            NSVisualEffectState::FollowsWindowActiveState
        }
        MacOsBackdropState::Active => NSVisualEffectState::Active,
        MacOsBackdropState::Inactive => NSVisualEffectState::Inactive,
    }
}

/// AppKit's glass view, which macOS 26 brought.
///
/// Looked up at runtime, as `nsh-platform-ios` looks up `UIGlassEffect`:
/// binding it by its link-time symbol would keep the app from launching
/// on an earlier macOS (Rust cannot link a class weakly yet,
/// rust-lang/rust#29603).
fn glass_class() -> Option<&'static AnyClass> {
    AnyClass::get(c"NSGlassEffectView")
}

/// Whether AppKit's `NSGlassEffectView` exposes `effectIsInteractive`
/// (macOS 27 and later). Cached once per process.
pub(crate) fn glass_interactive_supported() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        glass_class().is_some_and(|class| {
            // SAFETY: `instancesRespondToSelector:` is an NSObject class method
            // returning BOOL on a valid runtime class.
            unsafe {
                msg_send![
                    class,
                    instancesRespondToSelector: objc2::sel!(setEffectIsInteractive:)
                ]
            }
        })
    })
}

fn uses_glass_content_with(
    has_glass: bool,
    clips: bool,
    interactive: bool,
    supported: impl FnOnce() -> bool,
) -> bool {
    has_glass && (clips || (interactive && supported()))
}

/// Whether a glass view mounts its content inside `NSGlassEffectView.contentView`:
/// clipped views always do, and interactive glass does where AppKit supports
/// `effectIsInteractive` (macOS 27+) so presses hit inside the glass.
///
/// Short-circuits on `glass_effect == None` / `macos_backdrop.is_some()` and
/// `!glass_interactive` so ordinary views never query Objective-C runtime
/// classes or selectors.
pub(crate) fn uses_glass_content(state: &ViewState) -> bool {
    let style = state.style();
    uses_glass_content_with(
        style.glass_effect != GlassEffect::None && style.macos_backdrop.is_none(),
        state.clips(),
        style.glass_interactive,
        glass_interactive_supported,
    )
}

/// A glass view of `style` at `frame`, where AppKit has one.
fn new_glass(style: GlassEffect, frame: CGRect) -> Option<Retained<NSView>> {
    if style == GlassEffect::None {
        return None;
    }
    let class = glass_class()?;
    // SAFETY: the class found is NSGlassEffectView, an NSView subclass:
    // `alloc` and NSView's `initWithFrame:` make one. Called on the main
    // thread with the view it decorates.
    let view: Retained<NSView> = unsafe {
        let allocated: Allocated<NSView> = msg_send![class, alloc];
        msg_send![allocated, initWithFrame: frame]
    };
    set_glass_style(&view, style);
    Some(view)
}

/// Sets a glass view's style: regular or clear.
fn set_glass_style(view: &NSView, style: GlassEffect) {
    // NSGlassEffectViewStyle: regular, clear.
    let raw: isize = match style {
        GlassEffect::None => return,
        GlassEffect::Regular => 0,
        GlassEffect::Clear => 1,
    };
    // SAFETY: NSGlassEffectView's `setStyle:`, an NSInteger style, on the
    // main thread (`backdrop_kind` only chose glass where the class is).
    let _: () = unsafe { msg_send![view, setStyle: raw] };
}

/// Sets a glass view's tint, or clears it (`None`) where the class has the
/// setter (macOS 26's).
fn set_glass_tint(view: &NSView, tint: Option<Color>) {
    if !view.respondsToSelector(objc2::sel!(setTintColor:)) {
        return;
    }
    let color = tint.map(|c| {
        let (r, g, b, a) = c.to_f64();
        NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
    });
    // SAFETY: NSGlassEffectView's `tintColor` is an NSColor (`nil` for the
    // class's own tint), on the main thread.
    let _: () = unsafe { msg_send![view, setTintColor: color.as_deref()] };
}

/// Whether a view draws an opaque background over its whole box: the
/// background color at full alpha, or (where the view draws gradient
/// backgrounds, unlike text) a gradient whose every stop is opaque. A
/// brightness veil would darken nothing that shows through such a
/// background; a transparent or partly transparent one keeps the color
/// matrix, so empty areas stay transparent as CSS keeps them.
pub(crate) fn opaque_background(background: Color, style: &ViewStyle, text: bool) -> bool {
    let opaque = |color: Color| color.0 & 0xff == 0xff;
    opaque(background)
        || (!text
            && style.effects.as_ref().is_some_and(|e| {
                !e.background_clip_text
                    && e.background_images
                        .iter()
                        .any(|g| g.stops.iter().all(|stop| opaque(stop.color)))
            }))
}

/// The `brightness()` a view's layer draws. An image bakes its filters into
/// its pixels (`image.rs`), so its layer draws none.
fn layer_brightness(style: &ViewStyle, kind: crate::decor::Kind) -> f32 {
    if kind == crate::decor::Kind::Image {
        return 1.0;
    }
    style.effects.as_ref().map_or(1.0, |e| {
        e.filters
            .iter()
            .map(|f| match *f {
                Filter::Brightness(b) => b,
                _ => 1.0,
            })
            .product()
    })
}

/// Whether `brightness()` draws as the Core Image color matrix: always
/// above 1, and below 1 unless the view's background is opaque, where the
/// veil is exact and in-process pictures, which ignore layer filters, draw
/// it too. Exactly 1 draws nothing.
fn brightness_matrix(brightness: f32, opaque: bool) -> bool {
    brightness > 1.0 || (brightness < 1.0 && !opaque)
}

/// Sets a glass view's interactivity (`effectIsInteractive`, macOS 27+).
/// Returns whether interactive glass is now active on `view`.
fn set_glass_interactive(view: &NSView, interactive: bool) -> bool {
    if !view.respondsToSelector(objc2::sel!(setEffectIsInteractive:)) {
        return false;
    }
    // SAFETY: NSGlassEffectView's `setEffectIsInteractive:` takes a BOOL on
    // the main thread (guarded by `respondsToSelector:` above).
    let _: () =
        unsafe { msg_send![view, setEffectIsInteractive: objc2::runtime::Bool::new(interactive)] };
    interactive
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

/// Whether `style` has a visible outer box shadow.
pub(crate) fn has_outer_shadow(style: &ViewStyle) -> bool {
    style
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

/// `clip`'s outline in a box of `size`, as a path
/// ([`ClipPath::outline`]).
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

impl Visual {
    /// The flipped NSH content container, only for glass with hosted children.
    pub(crate) fn glass_content(&self) -> Option<&NSView> {
        let backdrop = self.backdrop.as_ref()?;
        if backdrop.kind != BackdropKind::ClippedGlass {
            return None;
        }
        Some(
            backdrop
                .view
                .downcast_ref::<GlassBackdrop>()?
                .ivars()
                .content
                .as_deref()?,
        )
    }

    /// The flipped NSH content container when this view hosts active
    /// interactive Liquid Glass (macOS 27+).
    pub(crate) fn interactive_glass_content(&self) -> Option<&NSView> {
        let backdrop = self.backdrop.as_ref()?;
        if backdrop.kind != BackdropKind::ClippedGlass || !backdrop.interactive {
            return None;
        }
        Some(
            backdrop
                .view
                .downcast_ref::<GlassBackdrop>()?
                .ivars()
                .content
                .as_deref()?,
        )
    }

    /// It holds no layer, as a new one.
    pub(crate) fn is_empty(&self) -> bool {
        let Self {
            shadows,
            insets,
            gradients,
            outline,
            veil,
            brightness,
            foreground_blur,
            backdrop,
            mask_image,
            clip,
        } = self;
        shadows.is_none()
            && insets.is_none()
            && gradients.is_empty()
            && outline.is_none()
            && veil.is_none()
            && brightness.is_none()
            && foreground_blur.is_none()
            && backdrop.is_none()
            && mask_image.is_none()
            && clip.is_none()
    }

    /// Shapes the effect layers of `view` (in its own `layer`) after
    /// `style`; `filled`: an opaque fill layer covers the box; `opaque`:
    /// the view's own background covers the whole box, so a brightness veil
    /// hides nothing; `corner`: the decoration's corner mask when it is on
    /// `layer` (see [`Self::set_masks`]); `heading`: the size a running
    /// layout animation takes the box to.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply(
        &mut self,
        view: &NshView,
        layer: &CALayer,
        state: &ViewState,
        local: CGRect,
        radii: CornerRadii,
        kind: crate::decor::Kind,
        filled: bool,
        opaque: bool,
        corner: Option<&CALayer>,
        heading: Option<CGSize>,
    ) {
        let style = state.style();
        let text = kind == crate::decor::Kind::Text;
        let effects = style.effects.as_deref();
        // `backgroundClip: "text"`: the gradients paint inside the text's
        // glyphs (`text::paint`), not over the box.
        let box_gradients = !text && !effects.is_some_and(|e| e.background_clip_text);
        self.set_foreground_blur(Some(view), layer, style, kind);
        let shadows = effects.map_or(&[][..], |e| &e.box_shadows[..]);
        let outer: Vec<&BoxShadow> = shadows
            .iter()
            .filter(|s| !s.inset && s.is_visible())
            .collect();
        let inner: Vec<&BoxShadow> = shadows
            .iter()
            .filter(|s| s.inset && s.is_visible())
            .collect();
        // An opaque fill or gradient (both above the shadows) hides the box.
        // (Text views draw no gradient layers.)
        let covered = filled
            || box_gradients
                && effects.is_some_and(|e| {
                    e.background_images
                        .iter()
                        .any(|g| g.stops.iter().all(|s| s.color.0 & 0xff == 0xff))
                });
        self.set_shadows(layer, &outer, local, radii, covered);
        // Text draws in the layer's own contents, below every sublayer:
        // effects inside the box would cover it.
        let inner: &[&BoxShadow] = if text { &[] } else { &inner };
        let border = style.borders.uniform().map_or(0.0, |(w, _)| w.0);
        let glass_layer = view.glass_layer();
        let paint = glass_layer.as_deref().unwrap_or(layer);
        self.set_insets(paint, inner, local, radii, border);
        let gradients = if box_gradients {
            effects.map_or(&[][..], |e| &e.background_images[..])
        } else {
            &[][..]
        };
        self.set_gradients(paint, gradients, local, radii);
        self.set_outline(layer, style, local, radii);
        let brightness = layer_brightness(style, kind);
        // AppKit applies a layer's Core Image filters only when its view
        // asks it to, before they are attached; a view that never had
        // brightness keeps the default.
        if brightness_matrix(brightness, opaque) && !view.ns().layerUsesCoreImageFilters() {
            view.ns().setLayerUsesCoreImageFilters(true);
        }
        self.set_brightness(layer, brightness, opaque);
        self.set_veil(layer, brightness, opaque, local, radii);
        // The blur and the brightness matrix share the layer's filter list;
        // the view needs Core Image filters while either is on it.
        let filters = self.brightness.is_some() || self.foreground_blur.is_some();
        if view.ns().layerUsesCoreImageFilters() != filters {
            view.ns().setLayerUsesCoreImageFilters(filters);
        }
        let blur = effects.map_or(0.0, |e| {
            e.backdrop_filters
                .iter()
                .map(|f| match *f {
                    Filter::Blur(r) => r.0,
                    _ => 0.0,
                })
                .sum::<f32>()
        });
        let masked = effects.is_some_and(|e| !e.mask_images.is_empty());
        let mut backdrop = backdrop_kind(style, blur, masked, glass_class().is_some());
        if backdrop == Some(BackdropKind::Glass) && uses_glass_content(state) {
            backdrop = Some(BackdropKind::ClippedGlass);
        }
        self.set_backdrop(view, style, blur, backdrop, local, radii, heading);
        // Last: the masks cover everything above, the backdrop's view
        // included.
        self.set_masks(
            layer,
            effects.map_or(&[][..], |e| &e.mask_images[..]),
            style.clip_path(),
            local,
            corner,
        );
    }

    /// `clip-path` and `mask-image`, on the view's own layer, so they cover
    /// the content, the background, the shadows, the backdrop's view and the
    /// children alike. The clip path's shape masks the layer, and the
    /// gradient masks that shape (a mask's own mask applies to it); either
    /// alone masks the layer.
    ///
    /// `mask-image`: a gradient whose alpha decides how much of the view is
    /// drawn. CSS composites several mask layers; this draws the topmost one,
    /// which is what a fade along one edge needs (as on iOS).
    ///
    /// `corner` is the decoration's mask for corners of different radii when
    /// it is on `layer` itself (no container clips the children). A layer has
    /// one mask, so the clip path or gradient masks that shape instead
    /// (a mask's own mask applies to it): the layer keeps its corners and
    /// the effect masks on top.
    fn set_masks(
        &mut self,
        layer: &CALayer,
        masks: &[Gradient],
        clip: Option<&ClipPath>,
        local: CGRect,
        corner: Option<&CALayer>,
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
                let g = self.mask_image.get_or_insert_with(CAGradientLayer::new);
                g.setFrame(local);
                shape_gradient(g, mask, local.size);
                Some(g.clone())
            }
            None => self.mask_image.take().and(None),
        };
        let shape = match clip {
            Some(clip) => {
                let s = self.clip.get_or_insert_with(CAShapeLayer::new);
                s.setFrame(local);
                s.setPath(Some(&clip_outline(clip, local.size)));
                s.setFillRule(clip_fill_rule(clip));
                Some(s.clone())
            }
            None => self.clip.take().and(None),
        };
        let top: Option<&CALayer> = match (&shape, &gradient) {
            (Some(shape), _) => Some(shape),
            (None, Some(gradient)) => Some(gradient),
            (None, None) => None,
        };
        let inner = gradient
            .as_deref()
            .map(|g| &**g)
            .filter(|_| shape.is_some());
        if let Some(corner) = corner {
            // A gradient is the mask of one layer at a time: when the
            // corner shape holds it (or a clip shape that goes), it leaves
            // before it becomes the clip shape's. Only what changed is
            // touched; the decoration set the corner shape on the layer in
            // this pass.
            if !is_mask(corner, top) {
                // SAFETY: clearing the decoration's corner shape's mask.
                unsafe { corner.setMask(None) };
            }
            if let Some(shape) = &shape
                && !is_mask(shape, inner)
            {
                // SAFETY: the shape owns the gradient as its mask, which
                // has no superlayer of its own.
                unsafe { shape.setMask(inner) };
            }
            if !is_mask(corner, top) {
                // SAFETY: the corner shape owns `top`, which is ours and
                // has no superlayer.
                unsafe { corner.setMask(top) };
            }
            return;
        }
        if let Some(shape) = &shape {
            // SAFETY: the shape owns the gradient as its mask, which has no
            // superlayer of its own.
            unsafe { shape.setMask(inner) };
        }
        if top.is_some() || ours {
            // SAFETY: the layer owns the mask, which has no superlayer of
            // its own (or none).
            unsafe { layer.setMask(top) };
        }
    }

    fn set_shadows(
        &mut self,
        layer: &CALayer,
        shadows: &[&BoxShadow],
        local: CGRect,
        radii: CornerRadii,
        covered: bool,
    ) {
        if shadows.is_empty() {
            if let Some((h, _)) = self.shadows.take() {
                h.removeFromSuperlayer();
            }
            return;
        }
        let (holder, casters) = self.shadows.get_or_insert_with(|| {
            let h = CALayer::new();
            h.setZPosition(SHADOW_Z);
            layer.addSublayer(&h);
            (h, Vec::new())
        });
        // Everything but the box, as far as the farthest shadow reaches.
        let reach = shadows
            .iter()
            .map(|s| {
                s.offset_x.0.abs().max(s.offset_y.0.abs()) + s.spread.0.abs() + s.blur.0 * 2.0 + 4.0
            })
            .fold(0.0, f32::max) as CGFloat;
        let around = grow(local, reach);
        holder.setFrame(local);
        if covered {
            // SAFETY: clearing the mask.
            unsafe { holder.setMask(None) };
        } else {
            let mask = mask_layer(holder);
            let path = CGMutablePath::new();
            // SAFETY: valid mutable paths, a null transform.
            unsafe {
                CGMutablePath::add_rect(Some(&path), std::ptr::null(), around);
                CGMutablePath::add_path(
                    Some(&path),
                    std::ptr::null(),
                    Some(&rounded(local, radii)),
                );
            }
            // The mask covers all it lets through: in-process renderings
            // (`renderInContext:`) cut masks off at their bounds.
            mask.setFrame(around);
            mask.setBounds(around);
            mask.setPath(Some(&path));
        }
        resize(casters, shadows.len(), holder, CAShapeLayer::new);
        // The box, which the mask hides, a point in from its edge: the mask's
        // edge is antialiased, and along the rounded corners its partly
        // covered pixels showed the opaque stand-in as a dark arc.
        let content = rounded(grow(local, -1.0), grown(radii, px(-1.0)));
        // CSS order is top first; later sublayers draw on top.
        for (l, s) in casters.iter().zip(shadows.iter().rev()) {
            let shape = grow(local, s.spread.0 as CGFloat);
            l.setFrame(local);
            let path = rounded(shape, grown(radii, s.spread));
            cast(l, &path, &content, s, s.offset_x.0, s.offset_y.0);
            if covered {
                // Nothing to hide the stand-in content: the shadow only.
                l.setFillColor(None);
            }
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
        let (holder, casters) = self.insets.get_or_insert_with(|| {
            let h = CALayer::new();
            h.setZPosition(INSET_Z);
            layer.addSublayer(&h);
            (h, Vec::new())
        });
        // Inside the padding box.
        let padding = inset(local, border as CGFloat);
        let inner_radii = radii.inset(px(border));
        match crate::decor::shared(&inner_radii) {
            Some(r) => {
                // Rounded bounds clip at no cost per frame (a mask has one):
                // the holder is the padding box, its sublayers keep the
                // view's coordinates.
                // SAFETY: clearing the mask.
                unsafe { holder.setMask(None) };
                holder.setFrame(padding);
                holder.setBounds(padding);
                crate::decor::set_corners(holder, r as CGFloat, inner_radii.continuous);
                holder.setMasksToBounds(true);
            }
            None => {
                holder.setCornerRadius(0.0);
                holder.setMasksToBounds(false);
                holder.setFrame(local);
                let mask = mask_layer(holder);
                mask.setFrame(local);
                mask.setPath(Some(&rounded(padding, inner_radii)));
            }
        }
        resize(casters, shadows.len(), holder, InsetCaster::new);
        // A frame around the box, which the mask hides.
        let content = CGMutablePath::new();
        // SAFETY: valid mutable paths, a null transform.
        unsafe {
            CGMutablePath::add_rect(Some(&content), std::ptr::null(), grow(local, 8.0));
            CGMutablePath::add_rect(Some(&content), std::ptr::null(), local);
        }
        for (caster, s) in casters.iter_mut().zip(shadows.iter().rev()) {
            caster.layer.setFrame(local);
            let shape = InsetShape {
                shadow: **s,
                radii: inner_radii,
            };
            if caster.stretch(shape, padding) {
                continue;
            }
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
            cast(&caster.layer, &path, &content, s, 0.0, 0.0);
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
        let shared = crate::decor::shared(&radii);
        // CSS order is top first.
        for (g, gradient) in self.gradients.iter().zip(gradients.iter().rev()) {
            g.setFrame(local);
            match shared {
                Some(r) => {
                    crate::decor::set_corners(g, r as CGFloat, radii.continuous);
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
            layer.addSublayer(&l);
            l
        });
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

    /// Attaches the layer's Core Image filters: the foreground blur and the
    /// brightness matrix, whichever this `Visual` draws. Both are made anew:
    /// changing the inputs of a filter a layer holds is undefined, and the
    /// blur's radius may have changed on the layer since.
    fn sync_filters(&self, layer: &CALayer) {
        let mut filters: Vec<_> = self
            .foreground_blur
            .and_then(Self::blur_filter)
            .into_iter()
            .collect();
        if let Some(brightness) = self.brightness {
            match Self::brightness_filters(brightness) {
                Some(brightness) => filters.extend(brightness),
                None => log::error!("cannot make Core Image filters: brightness is not drawn"),
            }
        }
        let filters = (!filters.is_empty()).then(|| NSArray::from_retained_slice(&filters));
        // SAFETY: this Visual is the sole owner of the view layer's Core
        // Image filter list.
        unsafe { layer.setFilters(filters.as_deref()) };
    }

    /// Filters the already decoded layer tree; no image requests or bitmap baking.
    fn set_foreground_blur(
        &mut self,
        view: Option<&NSView>,
        layer: &CALayer,
        style: &ViewStyle,
        kind: crate::decor::Kind,
    ) {
        // Image owns its baked blur-before-color pipeline.
        let radius = if kind == crate::decor::Kind::Image {
            Points::ZERO
        } else {
            style
                .effects
                .as_deref()
                .map_or(Points::ZERO, |e| nsh_core::blur_radius(&e.filters))
        };
        if radius <= Points::ZERO {
            if self.foreground_blur.take().is_some() {
                self.sync_filters(layer);
            }
            return;
        }
        match self.foreground_blur.replace(radius) {
            Some(old) if old == radius => {}
            Some(_) => {
                // SAFETY: the named filter's documented numeric inputRadius.
                let _: () = unsafe {
                    msg_send![layer,
                        setValue: &*NSNumber::new_f64(radius.0 as f64),
                        forKeyPath: ns_string!("filters.nshForegroundBlur.inputRadius")]
                };
            }
            None => {
                if let Some(view) = view {
                    // Layer-backed NSViews require opting into Core Image
                    // filters before attaching CIFilters to `layer.filters`.
                    view.setLayerUsesCoreImageFilters(true);
                }
                self.sync_filters(layer);
            }
        }
    }

    /// The named `CIGaussianBlur` of `radius`; the layer supplies inputImage
    /// from its composited content.
    fn blur_filter(radius: Points) -> Option<Retained<AnyObject>> {
        let class = AnyClass::get(c"CIFilter")?;
        // SAFETY: QuartzCore registers Core Image's CIFilter class; CIFilter's
        // documented factory and inputRadius KVC take NSString and NSNumber.
        unsafe {
            let filter: Option<Retained<AnyObject>> =
                msg_send![class, filterWithName: ns_string!("CIGaussianBlur")];
            let filter = filter?;
            let _: () = msg_send![&*filter, setName: ns_string!("nshForegroundBlur")];
            let _: () = msg_send![&*filter,
                setValue: &*NSNumber::new_f64(radius.0 as f64),
                forKey: ns_string!("inputRadius")];
            Some(filter)
        }
    }

    /// `brightness()` as CSS multiplies it: a Core Image color matrix on the
    /// view's layer scales each color channel by `brightness` and leaves
    /// alpha alone. Black stays black at any factor, unlike a veil, which
    /// lifts it to grey above 1 and lowers contrast. Above 1 it always
    /// draws the matrix, and below 1 when the background is transparent or
    /// partly transparent, so empty areas stay clear; below 1 on an opaque
    /// background [`Self::set_veil`] draws instead.
    fn set_brightness(&mut self, layer: &CALayer, brightness: f32, opaque: bool) {
        let brightness = brightness_matrix(brightness, opaque).then_some(brightness);
        if self.brightness != brightness {
            self.brightness = brightness;
            self.sync_filters(layer);
        }
    }

    /// `brightness()` below 1 on an opaque background: a black veil over the
    /// view (exact where nothing beneath shows through). A transparent
    /// background keeps the color matrix instead, so its empty areas stay
    /// transparent as CSS keeps them.
    fn set_veil(
        &mut self,
        layer: &CALayer,
        brightness: f32,
        opaque: bool,
        local: CGRect,
        radii: CornerRadii,
    ) {
        if !(brightness < 1.0 && opaque) {
            if let Some(v) = self.veil.take() {
                v.removeFromSuperlayer();
            }
            return;
        }
        let v = self.veil.get_or_insert_with(|| {
            let v = CALayer::new();
            v.setZPosition(VEIL_Z);
            v.setBackgroundColor(cg_color(Color::BLACK).as_deref());
            layer.addSublayer(&v);
            v
        });
        v.setFrame(local);
        v.setOpacity((1.0 - brightness.max(0.0)).min(1.0));
        let mask = mask_layer(v);
        mask.setFrame(local);
        mask.setPath(Some(&rounded(local, radii)));
    }

    /// The filters that draw `brightness`: the `CIColorMatrix` named
    /// `nshBrightness` scaling RGB by it (`CIColorControls` adds a bias
    /// instead, leaving black grey as a veil does), between tone curves.
    /// Core Animation runs layer filters in Core Image's linear working
    /// space, where scaling is not CSS's: on a window, 50% grey at 2 drew
    /// 176, not 255, and at 1.25 drew 142, not 160. The curves make the
    /// matrix scale sRGB-encoded values, as CSS does (both then drew
    /// exactly, opaque or half transparent).
    fn brightness_filters(brightness: f32) -> Option<[Retained<AnyObject>; 3]> {
        let filter_class = AnyClass::get(c"CIFilter")?;
        let vector_class = AnyClass::get(c"CIVector")?;
        // SAFETY: Core Image's class methods and key-value setters; the
        // filters and the vectors are the objects they return.
        unsafe {
            let named = |name: &NSString| -> Option<Retained<AnyObject>> {
                msg_send![filter_class, filterWithName: name]
            };
            let to_srgb = named(ns_string!("CILinearToSRGBToneCurve"))?;
            let to_linear = named(ns_string!("CISRGBToneCurveToLinear"))?;
            let filter = named(ns_string!("CIColorMatrix"))?;
            let _: () = msg_send![&*filter, setName: ns_string!("nshBrightness")];
            let vector = |x: f64, y: f64, z: f64, w: f64| -> Retained<AnyObject> {
                msg_send![vector_class, vectorWithX: x, Y: y, Z: z, W: w]
            };
            let scale = brightness as f64;
            let zero = vector(0.0, 0.0, 0.0, 0.0);
            let alpha = vector(0.0, 0.0, 0.0, 1.0);
            let set = |value: &AnyObject, key: &NSString| {
                let _: () = msg_send![&*filter, setValue: value, forKey: key];
            };
            set(&vector(scale, 0.0, 0.0, 0.0), ns_string!("inputRVector"));
            set(&vector(0.0, scale, 0.0, 0.0), ns_string!("inputGVector"));
            set(&vector(0.0, 0.0, scale, 0.0), ns_string!("inputBVector"));
            set(&alpha, ns_string!("inputAVector"));
            set(&zero, ns_string!("inputBiasVector"));
            Some([to_srgb, filter, to_linear])
        }
    }

    /// Draws what the view asked behind it below everything the view draws
    /// (the view's background moves to a fill layer above it: `decor`):
    /// `macos={{ backdrop }}`'s material on an `NSVisualEffectView`, glass
    /// where AppKit has it (macOS 26), or the `backdropFilter` blur (AppKit
    /// chooses its radius, not `radius`; a masked blur is a [`PlainBlur`]).
    ///
    /// The view is reused while the kind of backdrop stays the same, so a
    /// material, blending, state, glass style or tint that changes is
    /// written to it (only changes are), and switching between glass, a
    /// material and a blur drops the old native view instead of leaving it
    /// stale behind the new one.
    #[allow(clippy::too_many_arguments)]
    fn set_backdrop(
        &mut self,
        view: &NshView,
        style: &ViewStyle,
        radius: f32,
        kind: Option<BackdropKind>,
        local: CGRect,
        radii: CornerRadii,
        heading: Option<CGSize>,
    ) {
        if self.backdrop.as_ref().is_some_and(|b| Some(b.kind) != kind) {
            self.backdrop = None;
        }
        let Some(kind) = kind else {
            return;
        };
        if self.backdrop.is_none() {
            // Where AppKit has the glass class, its factory answers
            // (`backdrop_kind` asked).
            let Some(backdrop) = new_backdrop(kind, style, radius, view, local) else {
                return;
            };
            self.backdrop = Some(backdrop);
        }
        let b = self.backdrop.as_mut().expect("just inserted");
        let shared_radius = crate::decor::shared(&radii);
        if b.shape.is_none_or(|(frame, _, _)| frame != local) {
            b.view.setFrame(local);
        }
        match kind {
            BackdropKind::Plain => {
                if let Some(blur) = b.view.downcast_ref::<PlainBlur>() {
                    blur.set_radius(radius);
                }
            }
            BackdropKind::Material => {
                let material = style.macos_backdrop.unwrap_or_default();
                if b.material != material {
                    if let Some(v) = b.view.downcast_ref::<NSVisualEffectView>() {
                        v.setBlendingMode(visual_effect_blending(material.blending));
                        v.setState(visual_effect_state(material.state));
                        v.setMaterial(visual_effect_material(material.material));
                    }
                    b.material = material;
                }
            }
            BackdropKind::Glass | BackdropKind::ClippedGlass => {
                if let Some(glass) = &b.glass {
                    if b.glass_style != style.glass_effect {
                        set_glass_style(glass, style.glass_effect);
                        b.glass_style = style.glass_effect;
                    }
                    if b.tint != style.glass_tint_color {
                        set_glass_tint(glass, style.glass_tint_color);
                        b.tint = style.glass_tint_color;
                    }
                    let want_interactive = kind == BackdropKind::ClippedGlass
                        && style.glass_interactive
                        && glass_interactive_supported();
                    if b.interactive != want_interactive {
                        b.interactive = set_glass_interactive(glass, want_interactive);
                        if let Some(host) = b.view.downcast_ref::<GlassBackdrop>() {
                            host.set_interactive(b.interactive);
                        }
                    }
                    // The glass lays its SwiftUI content out again for every
                    // size it is given, which made up most of a layout
                    // animation's frame where one resized on each (Noop's
                    // composer beside its sidebar). While the box's frame
                    // animates, the glass takes the larger of where the box
                    // is and where it is heading, once, and the host's
                    // rounded clip below shows the box as it moves; the
                    // animation's last frame gives it the box's size.
                    let size = glass_size(local.size, b.glass_size, heading);
                    if size != b.glass_size {
                        glass.setFrame(CGRect::new(CGPoint::ZERO, size));
                        b.glass_size = size;
                    }
                    // The glass draws its own rounded shape.
                    if b.shape.is_none_or(|(_, old, _)| old != radii) {
                        let r = shared_radius.unwrap_or(0.0) as CGFloat;
                        // SAFETY: NSGlassEffectView's `setCornerRadius:`, a
                        // CGFloat, on the main thread.
                        let _: () = unsafe { msg_send![&**glass, setCornerRadius: r] };
                    }
                }
            }
        }
        // Native glass clips its content and swells beyond its resting frame on a press.
        // The host still crops an oversized glass during layout animation and masks asymmetric corners below.
        let clip_bounds = shared_radius.is_some()
            && (!b.interactive || heading.is_some() || b.glass_size != local.size);
        let shape = (local, radii, clip_bounds);
        if b.shape == Some(shape) {
            return;
        }
        let Some(layer) = b.view.layer() else {
            return;
        };
        b.shape = Some(shape);
        // Below the background's fill layer and every effect.
        layer.setZPosition(BACKDROP_Z);
        match shared_radius {
            Some(r) => {
                crate::decor::set_corners(&layer, r as CGFloat, radii.continuous);
                layer.setMasksToBounds(clip_bounds);
                // SAFETY: clearing the mask.
                unsafe { layer.setMask(None) };
            }
            None => {
                layer.setMasksToBounds(false);
                let mask = mask_layer(&layer);
                mask.setFrame(local);
                // rounded() places the top corners at minY. For the unflipped
                // glass host, minY is the visual bottom.
                let mut mask_radii = radii;
                if kind == BackdropKind::Glass {
                    std::mem::swap(&mut mask_radii.top_left, &mut mask_radii.bottom_left);
                    std::mem::swap(&mut mask_radii.top_right, &mut mask_radii.bottom_right);
                }
                mask.setPath(Some(&rounded(local, mask_radii)));
            }
        }
    }
}

/// The native view a backdrop of `kind` starts as: its first subview, below
/// the view's own layers.
fn new_backdrop(
    kind: BackdropKind,
    style: &ViewStyle,
    radius: f32,
    view: &NshView,
    local: CGRect,
) -> Option<Backdrop> {
    let backdrop = match kind {
        BackdropKind::Material => {
            let material = style.macos_backdrop.unwrap_or_default();
            let v = MaterialBackdrop::new(local, view.mtm());
            v.setBlendingMode(visual_effect_blending(material.blending));
            v.setState(visual_effect_state(material.state));
            v.setMaterial(visual_effect_material(material.material));
            Backdrop {
                view: Retained::into_super(Retained::into_super(v)),
                kind,
                glass: None,
                glass_style: GlassEffect::None,
                tint: None,
                interactive: false,
                glass_size: CGSize::ZERO,
                material,
                shape: None,
            }
        }
        BackdropKind::Plain => {
            let material = MacOsBackdrop::default();
            let v = PlainBlur::new(local, radius, view.mtm());
            v.setBlendingMode(visual_effect_blending(material.blending));
            v.setState(visual_effect_state(material.state));
            v.setMaterial(visual_effect_material(material.material));
            Backdrop {
                view: Retained::into_super(Retained::into_super(v)),
                kind,
                glass: None,
                glass_style: GlassEffect::None,
                tint: None,
                interactive: false,
                glass_size: CGSize::ZERO,
                material,
                shape: None,
            }
        }
        BackdropKind::Glass | BackdropKind::ClippedGlass => {
            // Sized by `set_backdrop`, not by its host's autoresizing.
            let glass = new_glass(style.glass_effect, CGRect::new(CGPoint::ZERO, local.size))?;
            let content = (kind == BackdropKind::ClippedGlass).then(|| {
                let content = Container::new_glass_content(view.mtm(), local);
                content.setWantsLayer(true);
                // SAFETY: new_glass returned an NSGlassEffectView. AppKit clips
                // contentView in the render server even when its own flags are off.
                let _: () = unsafe { msg_send![&*glass, setContentView: &*content] };
                content
            });
            let host = GlassBackdrop::new(local, content, view.mtm());
            host.setAutoresizesSubviews(false);
            host.addSubview(&glass);
            Backdrop {
                view: Retained::into_super(host),
                kind,
                glass: Some(glass),
                glass_style: style.glass_effect,
                tint: None,
                interactive: false,
                glass_size: local.size,
                material: MacOsBackdrop::default(),
                shape: None,
            }
        }
    };
    // Its own layer now, to order and clip it below.
    backdrop.view.setWantsLayer(true);
    backdrop
        .view
        .setIdentifier(Some(ns_string!("nsh.backdrop")));
    view.ns()
        .addSubview_positioned_relativeTo(&backdrop.view, NSWindowOrderingMode::Below, None);
    Some(backdrop)
}

/// The size a glass view takes in a box of `size`: the box's own, or, while
/// the box's frame animates towards `heading`, the largest of that, the
/// box's and the size `given` the glass already, so that it changes size
/// (and lays its content out again) once as the animation starts and once
/// as it ends instead of on every frame.
fn glass_size(size: CGSize, given: CGSize, heading: Option<CGSize>) -> CGSize {
    match heading {
        None => size,
        Some(to) => CGSize::new(
            size.width.max(to.width).max(given.width),
            size.height.max(to.height).max(given.height),
        ),
    }
}

/// Makes `l` cast `s`'s shadow of `path`, moved by `(x, y)`.
///
/// Core Animation needs no content for a shadow path, but in-process
/// renderings (`renderInContext:`) ignore the path and shadow the content
/// (and skip layers without any): `l` draws `content` (even-odd), which its
/// holder's mask hides, so those show a shadow of about the right shape.
fn cast(
    l: &CAShapeLayer,
    path: &CGMutablePath,
    content: &CGMutablePath,
    s: &BoxShadow,
    x: f32,
    y: f32,
) {
    l.setPath(Some(content));
    // SAFETY: an immutable Core Animation constant.
    l.setFillRule(unsafe { kCAFillRuleEvenOdd });
    l.setFillColor(cg_color(Color(s.color.0 | 0xff)).as_deref());
    l.setShadowPath(Some(path));
    l.setShadowColor(cg_color(Color(s.color.0 | 0xff)).as_deref());
    l.setShadowOpacity((s.color.0 & 0xff) as f32 / 255.0);
    l.setShadowOffset(CGSize::new(x as CGFloat, y as CGFloat));
    // CSS blur is twice the Gaussian's deviation; Core Animation's radius
    // is close to the deviation.
    l.setShadowRadius(s.blur.0 as CGFloat / 2.0);
}

impl InsetCaster {
    fn new() -> Self {
        Self {
            layer: CAShapeLayer::new(),
            slice: None,
            last: None,
        }
    }

    /// Draws `shape` in the box `padding` as a stretched picture, if the box
    /// changes size under it. Returns whether it did; else the caller casts
    /// the shadow.
    fn stretch(&mut self, shape: InsetShape, padding: CGRect) -> bool {
        let same = self
            .last
            .replace((shape, padding.size))
            .is_some_and(|(last, size)| {
                last == shape && (self.slice.is_some() || size != padding.size)
            });
        let edge = shape.edge();
        let fits = padding.size.width.min(padding.size.height) >= 2.0 * edge + SLICE_MIDDLE;
        if !(same && fits && shape.shadow.blur > Points::ZERO && edge <= SLICE_EDGE_MAX) {
            if let Some(slice) = self.slice.take() {
                slice.removeFromSuperlayer();
            }
            return false;
        }
        if self.slice.is_none() {
            let Some(picture) = shape.picture() else {
                return false;
            };
            let slice = CALayer::new();
            // SAFETY: a CGImage is valid layer contents.
            unsafe { slice.setContents(Some(picture.as_ref())) };
            slice.setContentsScale(SLICE_SCALE);
            let side = 2.0 * edge + SLICE_MIDDLE;
            slice.setContentsCenter(CGRect::new(
                CGPoint::new(edge / side, edge / side),
                CGSize::new(SLICE_MIDDLE / side, SLICE_MIDDLE / side),
            ));
            slice.setOpacity((shape.shadow.color.0 & 0xff) as f32 / 255.0);
            self.layer.setPath(None);
            self.layer.setShadowPath(None);
            self.layer.setShadowOpacity(0.0);
            self.layer.addSublayer(&slice);
            self.slice = Some(slice);
        }
        if let Some(slice) = &self.slice {
            slice.setFrame(padding);
        }
        true
    }
}

/// The scale of an inset shadow's picture: a Retina display's, which a
/// display of a lower scale draws as well, so it outlives a move between
/// displays.
const SLICE_SCALE: CGFloat = 2.0;
/// The stretched middle of the picture, in points.
const SLICE_MIDDLE: CGFloat = 2.0;
/// The widest edge a picture is made for, in points: about 650 KB.
const SLICE_EDGE_MAX: CGFloat = 100.0;

impl InsetShape {
    /// How far from the box's edges the shadow still differs from its middle
    /// or from the rest of its edge, in whole points: the corners, and where
    /// the blur (three deviations, CSS's blur being two) fades out.
    fn edge(&self) -> CGFloat {
        let s = &self.shadow;
        let corner = self
            .radii
            .to_array()
            .iter()
            .fold(0.0, |m: f32, r| m.max(r.0));
        // A continuous corner starts up to 1.53 radii from its end.
        let corner = if self.radii.continuous {
            corner * 1.6
        } else {
            corner
        };
        let edge =
            corner + s.spread.0.abs() + s.offset_x.0.abs().max(s.offset_y.0.abs()) + s.blur.0 * 1.5;
        edge.ceil() as CGFloat + 1.0
    }

    /// The shadow in the smallest box that has its four corners and a middle
    /// to stretch, opaque where it is solid (the layer has the opacity).
    fn picture(&self) -> Option<CFRetained<CGImage>> {
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext,
            CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
        };
        let s = &self.shadow;
        let side = 2.0 * self.edge() + SLICE_MIDDLE;
        let pixels = (side * SLICE_SCALE) as usize;
        let bounds = CGRect::new(CGPoint::ZERO, CGSize::new(side, side));
        let color = cg_color(Color(s.color.0 | 0xff));
        let hole = offset(
            grow(bounds, -(s.spread.0 as CGFloat)),
            s.offset_x.0,
            s.offset_y.0,
        );
        let path = CGMutablePath::new();
        // The frame is drawn past the picture and only its shadow falls in
        // it: the frame itself would cover the shadow's soft edge.
        let away = 4.0 * side;
        // SAFETY: a constant of CoreGraphics.
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
        // SAFETY: CoreGraphics allocates the pixels (null data) of a context
        // of these dimensions; valid mutable paths, a null transform.
        unsafe {
            CGMutablePath::add_rect(Some(&path), std::ptr::null(), grow(bounds, side));
            add_reversed(&path, hole, grown(self.radii, -s.spread));
            let cx = CGBitmapContextCreate(
                std::ptr::null_mut(),
                pixels,
                pixels,
                8,
                0,
                Some(&space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )?;
            // Points, y down, as the layer's.
            CGContext::translate_ctm(Some(&cx), 0.0, pixels as CGFloat);
            CGContext::scale_ctm(Some(&cx), SLICE_SCALE, -SLICE_SCALE);
            CGContext::translate_ctm(Some(&cx), -away, 0.0);
            // Core Graphics takes both in pixels, whatever the transform; its
            // blur is twice the deviation, as CSS's.
            CGContext::set_shadow_with_color(
                Some(&cx),
                CGSize::new(away * SLICE_SCALE, 0.0),
                s.blur.0 as CGFloat * SLICE_SCALE,
                color.as_deref(),
            );
            CGContext::set_fill_color_with_color(Some(&cx), color.as_deref());
            CGContext::add_path(Some(&cx), Some(&path));
            CGContext::fill_path(Some(&cx));
            CGBitmapContextCreateImage(Some(&cx))
        }
    }
}

/// Keeps `layers` at `n`, adding new ones from `make` to `parent`.
fn resize<L: AsRef<CALayer>>(
    layers: &mut Vec<L>,
    n: usize,
    parent: &CALayer,
    make: impl Fn() -> L,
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

/// Whether `layer`'s mask is `want` (or both are none).
fn is_mask(layer: &CALayer, want: Option<&CALayer>) -> bool {
    match (layer.mask(), want) {
        (None, None) => true,
        (Some(m), Some(w)) => std::ptr::eq(&*m, w),
        _ => false,
    }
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
            // Transparent stops too: `cg_color` gives none for them.
            let (r, g, b, a) = c.to_f64();
            let color = objc2_core_graphics::CGColor::new_srgb(r, g, b, a);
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
    use std::sync::Arc;

    use super::*;

    /// A blurred inset shadow casts from its path until its box changes size
    /// under it; then one picture stretches, at every later size. A changed
    /// shadow, a box too small for the corners and a shadow without a blur
    /// cast again.
    #[test]
    fn a_resized_blurred_inset_shadow_stretches_one_picture() {
        let shadow = BoxShadow {
            offset_y: px(2.0),
            blur: px(8.0),
            color: Color(0x0000_0080),
            inset: true,
            ..BoxShadow::default()
        };
        let layer = CALayer::new();
        let mut visual = Visual::default();
        let mut draw = |shadow: &BoxShadow, w: CGFloat, h: CGFloat| {
            let local = CGRect::new(CGPoint::ZERO, CGSize::new(w, h));
            visual.set_insets(&layer, &[shadow], local, CornerRadii::all(px(12.0)), 1.0);
            let caster = &visual.insets.as_ref().unwrap().1[0];
            assert_eq!(caster.slice.is_some(), caster.layer.shadowPath().is_none());
            assert_eq!(sublayer_count(&caster.layer), caster.slice.iter().count());
            caster.slice.clone()
        };
        assert!(draw(&shadow, 300.0, 200.0).is_none());
        assert!(draw(&shadow, 300.0, 200.0).is_none(), "the same size");
        let first = draw(&shadow, 310.0, 200.0).expect("a picture once resized");
        assert_eq!(first.opacity(), 128.0 / 255.0);
        // The padding box, inside the border.
        assert_eq!(first.frame().size, CGSize::new(308.0, 198.0));
        let next = draw(&shadow, 320.0, 240.0).unwrap();
        assert!(std::ptr::eq(&*first, &*next), "the same picture");
        assert_eq!(next.frame().size, CGSize::new(318.0, 238.0));
        assert!(draw(&shadow, 320.0, 30.0).is_none(), "too small");

        let wider = BoxShadow {
            blur: px(9.0),
            ..shadow
        };
        assert!(draw(&wider, 320.0, 240.0).is_none(), "another shadow");
        assert!(draw(&wider, 330.0, 240.0).is_some());
        let sharp = BoxShadow {
            blur: Points::ZERO,
            ..shadow
        };
        assert!(draw(&sharp, 330.0, 240.0).is_none());
        assert!(draw(&sharp, 340.0, 240.0).is_none(), "nothing to blur");
    }

    /// The picture is the shadow alone: half covered at a straight edge (the
    /// middle of the blur), clear in its middle, the same along the part
    /// that stretches, and the right way up.
    #[test]
    fn an_inset_shadows_picture_fades_from_its_edges() {
        use objc2_core_graphics::{CGDataProvider, CGImage};
        let alpha = |offset_y: f32| {
            let shape = InsetShape {
                shadow: BoxShadow {
                    offset_y: px(offset_y),
                    blur: px(8.0),
                    color: Color(0xff00_0040),
                    inset: true,
                    ..BoxShadow::default()
                },
                radii: CornerRadii::all(px(12.0)),
            };
            let image = shape.picture().unwrap();
            let side = CGImage::width(Some(&image));
            assert_eq!(
                side,
                ((2.0 * shape.edge() + SLICE_MIDDLE) * SLICE_SCALE) as usize
            );
            let row = CGImage::bytes_per_row(Some(&image));
            let data = CGDataProvider::data(CGImage::data_provider(Some(&image)).as_deref())
                .unwrap()
                .to_vec();
            (side, move |x: usize, y: usize| data[y * row + x * 4 + 3])
        };
        let (side, at) = alpha(0.0);
        let mid = side / 2;
        for edge in [at(mid, 0), at(mid, side - 1), at(0, mid), at(side - 1, mid)] {
            assert!((110..=128).contains(&edge), "{edge}");
        }
        assert_eq!(at(mid, mid), 0);
        assert!(at(8, 8) > at(8, mid), "the corner is darker");
        for y in 0..side {
            assert_eq!(at(mid - 2, y), at(mid + 1, y), "row {y}");
        }
        // Moved down, it is darker at the top.
        let (side, at) = alpha(4.0);
        assert!(at(side / 2, 0) > 200 && at(side / 2, side - 1) < 50);
    }

    /// How many sublayers `layer` has.
    fn sublayer_count(layer: &CALayer) -> usize {
        // SAFETY: reading the layer's sublayers, which this test owns.
        unsafe { layer.sublayers() }.map_or(0, |s| s.count())
    }

    #[test]
    fn foreground_blur_updates_and_removes_the_layer_filter() {
        let style = |filter: &str| {
            let mut style = nsh_core::Style::default();
            style
                .set("filter", nsh_core::StyleValue::Str(filter))
                .unwrap();
            style.view
        };
        let layer = CALayer::new();
        let mut visual = Visual::default();
        visual.set_foreground_blur(None, &layer, &style("blur(18px)"), crate::decor::Kind::View);
        assert_eq!(layer.filters().map(|f| f.count()), Some(1));
        assert!(!visual.is_empty());
        for (filter, expected) in [("blur(9px)", 9.0), ("blur(3px) blur(5px)", 8.0)] {
            visual.set_foreground_blur(None, &layer, &style(filter), crate::decor::Kind::View);
            // SAFETY: this named CIFilter's documented numeric inputRadius.
            let radius: Retained<NSNumber> = unsafe {
                msg_send![&layer, valueForKeyPath: ns_string!("filters.nshForegroundBlur.inputRadius")]
            };
            assert_eq!(radius.doubleValue(), expected, "{filter}");
        }
        visual.set_foreground_blur(None, &layer, &style("none"), crate::decor::Kind::View);
        assert!(layer.filters().is_none());
        assert!(visual.is_empty());
        visual.set_foreground_blur(
            None,
            &layer,
            &style("blur(18px) brightness(2)"),
            crate::decor::Kind::Image,
        );
        assert!(layer.filters().is_none());
        assert!(visual.is_empty());
    }

    /// `brightness()` above 1 is a Core Image color matrix between tone
    /// curves (it scales sRGB-encoded values, as CSS does): every RGB
    /// channel is scaled, alpha is untouched (so black stays black), and
    /// exactly 1 leaves no filter. The layer carries it without a window.
    #[test]
    fn brightness_is_a_core_image_color_matrix() {
        let layer = CALayer::new();
        let mut visual = Visual::default();

        let matrix = |layer: &CALayer| {
            let filters = layer.filters().expect("a filter");
            // SAFETY: the filters in the layer's array are CIFilters.
            let names: Vec<String> = filters
                .iter()
                .map(|f| unsafe { msg_send![&*f, name] })
                .map(|name: Retained<NSString>| name.to_string())
                .collect();
            assert_eq!(
                names,
                [
                    "CILinearToSRGBToneCurve",
                    "nshBrightness",
                    "CISRGBToneCurveToLinear"
                ]
            );
            let filter = filters.objectAtIndex(1);
            let row = |key: &NSString| -> [f64; 4] {
                // SAFETY: CIFilter's value for the vector keys is a CIVector.
                let v: Retained<AnyObject> = unsafe { msg_send![&*filter, valueForKey: key] };
                unsafe {
                    [
                        msg_send![&*v, X],
                        msg_send![&*v, Y],
                        msg_send![&*v, Z],
                        msg_send![&*v, W],
                    ]
                }
            };
            [
                row(ns_string!("inputRVector")),
                row(ns_string!("inputGVector")),
                row(ns_string!("inputBVector")),
                row(ns_string!("inputAVector")),
                row(ns_string!("inputBiasVector")),
            ]
        };
        let scaled = |s: f64| {
            [
                [s, 0.0, 0.0, 0.0],
                [0.0, s, 0.0, 0.0],
                [0.0, 0.0, s, 0.0],
                [0.0, 0.0, 0.0, 1.0],
                [0.0; 4],
            ]
        };

        visual.set_brightness(&layer, 2.0, true);
        assert_eq!(matrix(&layer), scaled(2.0));
        assert_eq!(visual.brightness, Some(2.0));
        // What the matrix does to two colors CSS's brightness(2) multiplies:
        // black stays black, and 50% grey clips to white.
        let m = matrix(&layer);
        let output = |c: f64| (m[0][0] * c + m[4][0]).clamp(0.0, 1.0);
        assert_eq!(output(0.0), 0.0, "black stays black");
        assert_eq!(output(0.5), 1.0, "50% grey clips to white");

        // Above 1 the filter is replaced, then exactly 1 removes it.
        visual.set_brightness(&layer, 1.5, true);
        assert_eq!(matrix(&layer), scaled(1.5));
        visual.set_brightness(&layer, 1.0, true);
        assert!(layer.filters().is_none(), "exactly 1 leaves no filter");
        assert_eq!(visual.brightness, None);
    }

    /// Blur and brightness share the layer's filter list: changing one keeps
    /// the other as it was last drawn, and removing one leaves the other.
    #[test]
    fn blur_and_brightness_share_the_layer_filters() {
        let style = |filter: &str| {
            let mut style = nsh_core::Style::default();
            style
                .set("filter", nsh_core::StyleValue::Str(filter))
                .unwrap();
            style.view
        };
        let layer = CALayer::new();
        let mut visual = Visual::default();
        let count = || layer.filters().map_or(0, |f| f.count());
        let blur = |visual: &mut Visual, filter: &str| {
            visual.set_foreground_blur(None, &layer, &style(filter), crate::decor::Kind::View);
        };
        let radius = || {
            // SAFETY: this named CIFilter's documented numeric inputRadius.
            let radius: Retained<NSNumber> = unsafe {
                msg_send![&layer, valueForKeyPath: ns_string!("filters.nshForegroundBlur.inputRadius")]
            };
            radius.doubleValue()
        };

        blur(&mut visual, "blur(18px)");
        visual.set_brightness(&layer, 2.0, true);
        assert_eq!((count(), radius()), (4, 18.0));
        blur(&mut visual, "blur(9px)");
        visual.set_brightness(&layer, 1.5, true);
        assert_eq!((count(), radius()), (4, 9.0), "the radius drawn last");
        visual.set_brightness(&layer, 1.0, true);
        assert_eq!((count(), radius()), (1, 9.0));
        visual.set_brightness(&layer, 2.0, true);
        blur(&mut visual, "none");
        assert_eq!(count(), 3, "the matrix stays");
        visual.set_brightness(&layer, 1.0, true);
        assert!(layer.filters().is_none());
        assert!(visual.is_empty());
    }

    /// An image bakes `brightness()` into its pixels; its layer must not
    /// draw it a second time.
    #[test]
    fn an_image_layer_draws_no_brightness() {
        let mut style = nsh_core::Style::default();
        style
            .set("filter", nsh_core::StyleValue::Str("brightness(1.5)"))
            .unwrap();
        assert_eq!(layer_brightness(&style.view, crate::decor::Kind::View), 1.5);
        assert_eq!(
            layer_brightness(&style.view, crate::decor::Kind::Image),
            1.0
        );
    }

    /// `brightness()` below 1 on an opaque background is the black sublayer
    /// veil main drew: opacity `1 - brightness`, and no Core Image filter.
    #[test]
    fn brightness_below_one_on_an_opaque_background_is_the_veil() {
        let layer = CALayer::new();
        let mut visual = Visual::default();
        let local = CGRect::new(CGPoint::ZERO, CGSize::new(80.0, 40.0));
        let radii = CornerRadii::all(px(6.0));

        visual.set_veil(&layer, 0.5, true, local, radii);
        let veil = visual.veil.as_ref().expect("a veil");
        assert_eq!(veil.opacity(), 0.5);
        assert_eq!(veil.frame(), local);
        assert!(veil.superlayer().is_some());
        assert!(layer.filters().is_none(), "no filter below 1");
        assert_eq!(sublayer_count(&layer), 1);

        visual.set_veil(&layer, 1.0, true, local, radii);
        assert!(visual.veil.is_none());
        assert_eq!(sublayer_count(&layer), 0, "the veil left the layer");
    }

    /// Crossing 1 in either direction removes the other mechanism: below 1
    /// on an opaque background only the veil, above 1 only the filter, at
    /// exactly 1 neither.
    #[test]
    fn brightness_crossings_keep_one_mechanism() {
        let layer = CALayer::new();
        let mut visual = Visual::default();
        let local = CGRect::new(CGPoint::ZERO, CGSize::new(80.0, 40.0));
        let radii = CornerRadii::all(px(6.0));
        let draw = |visual: &mut Visual, brightness: f32| {
            visual.set_brightness(&layer, brightness, true);
            visual.set_veil(&layer, brightness, true, local, radii);
        };
        let veil = |visual: &Visual| visual.veil.as_ref().map(|v| v.opacity());
        let has_filter = || layer.filters().is_some();

        draw(&mut visual, 0.5);
        assert_eq!(veil(&visual), Some(0.5));
        assert!(!has_filter());

        draw(&mut visual, 2.0);
        assert_eq!(veil(&visual), None);
        assert!(has_filter());
        assert_eq!(sublayer_count(&layer), 0, "the veil left the layer");

        draw(&mut visual, 0.5);
        assert_eq!(veil(&visual), Some(0.5));
        assert!(!has_filter());

        draw(&mut visual, 1.0);
        assert_eq!(veil(&visual), None);
        assert!(!has_filter());

        draw(&mut visual, 2.0);
        draw(&mut visual, 1.0);
        assert_eq!(veil(&visual), None);
        assert!(!has_filter());

        draw(&mut visual, 0.5);
        assert_eq!(veil(&visual), Some(0.5));
        assert!(!has_filter());

        draw(&mut visual, 2.0);
        assert_eq!(veil(&visual), None);
        assert!(has_filter());

        draw(&mut visual, 1.0);
        assert_eq!(veil(&visual), None);
        assert!(!has_filter());
    }

    /// Below 1 a transparent or partly transparent background keeps the
    /// color matrix, so empty areas stay clear; only an opaque one draws
    /// the veil. A background that changes between the two at the same
    /// brightness switches mechanism.
    #[test]
    fn brightness_below_one_veils_only_an_opaque_background() {
        let layer = CALayer::new();
        let mut visual = Visual::default();
        let local = CGRect::new(CGPoint::ZERO, CGSize::new(80.0, 40.0));
        let radii = CornerRadii::all(px(6.0));
        let draw = |visual: &mut Visual, brightness: f32, opaque: bool| {
            visual.set_brightness(&layer, brightness, opaque);
            visual.set_veil(&layer, brightness, opaque, local, radii);
        };
        let veil = |visual: &Visual| visual.veil.as_ref().map(|v| v.opacity());
        let has_filter = || layer.filters().is_some();

        draw(&mut visual, 0.5, false);
        assert_eq!(veil(&visual), None, "a transparent background: no veil");
        assert!(has_filter(), "a transparent background: the color matrix");
        assert_eq!(sublayer_count(&layer), 0);

        draw(&mut visual, 0.5, true);
        assert_eq!(veil(&visual), Some(0.5), "an opaque background: the veil");
        assert!(!has_filter(), "the matrix left the layer");
        assert_eq!(sublayer_count(&layer), 1);

        // The same brightness, the background transparent again.
        draw(&mut visual, 0.5, false);
        assert_eq!(veil(&visual), None);
        assert!(has_filter());
        assert_eq!(sublayer_count(&layer), 0, "the veil left the layer");

        // Exactly 1 draws neither, opaque or not.
        draw(&mut visual, 1.0, false);
        assert_eq!(veil(&visual), None);
        assert!(!has_filter());
        draw(&mut visual, 1.0, true);
        assert_eq!(veil(&visual), None);
        assert!(!has_filter());
    }

    /// The veil needs an opaque background: a background color at full
    /// alpha, or a gradient (which a view, unlike text, draws) whose every
    /// stop is opaque.
    #[test]
    fn only_a_fully_opaque_background_allows_the_veil() {
        let gradient = |alphas: &[u8]| Gradient {
            kind: GradientKind::LinearCorner {
                right: false,
                bottom: true,
            },
            stops: alphas
                .iter()
                .map(|&a| nsh_core::ColorStop {
                    color: Color::rgba(0, 0, 0, a),
                    position: None,
                })
                .collect(),
            repeating: false,
        };
        let with_gradients = |gradients: Vec<Gradient>| ViewStyle {
            effects: Some(Arc::new(nsh_core::Effects {
                background_images: gradients,
                ..nsh_core::Effects::default()
            })),
            ..ViewStyle::default()
        };
        let none = ViewStyle::default();
        assert!(!opaque_background(Color::TRANSPARENT, &none, false));
        assert!(opaque_background(Color::BLACK, &none, false));
        assert!(!opaque_background(Color::rgba(0, 0, 0, 254), &none, false));

        assert!(opaque_background(
            Color::TRANSPARENT,
            &with_gradients(vec![gradient(&[255, 255])]),
            false
        ));
        assert!(!opaque_background(
            Color::TRANSPARENT,
            &with_gradients(vec![gradient(&[255, 0])]),
            false
        ));
        assert!(
            !opaque_background(
                Color::TRANSPARENT,
                &with_gradients(vec![gradient(&[255, 255])]),
                true
            ),
            "text draws no gradient background"
        );
        assert!(opaque_background(
            Color::BLACK,
            &with_gradients(vec![gradient(&[255, 0])]),
            false
        ));
    }

    /// A glass keeps the box's size, except while the box's frame animates:
    /// then it takes the largest size of the animation at once and keeps it
    /// until the last frame.
    #[test]
    fn glass_sizes_once_per_layout_animation() {
        let size = |w, h| CGSize::new(w, h);
        assert_eq!(
            glass_size(size(300.0, 40.0), size(280.0, 40.0), None),
            size(300.0, 40.0)
        );
        // Shrinking: keeps the size it started at.
        let start = size(900.0, 40.0);
        let heading = Some(size(640.0, 40.0));
        assert_eq!(glass_size(start, start, heading), start);
        assert_eq!(glass_size(size(700.0, 40.0), start, heading), start);
        // Growing: the end size at once.
        let heading = Some(size(900.0, 56.0));
        assert_eq!(
            glass_size(size(640.0, 40.0), size(640.0, 40.0), heading),
            size(900.0, 56.0)
        );
        // The last frame: the box's size.
        assert_eq!(
            glass_size(size(640.0, 40.0), start, None),
            size(640.0, 40.0)
        );
    }

    /// The view style that asks for `radius`'s backdrop blur.
    fn blur_style(radius: f32) -> ViewStyle {
        ViewStyle {
            effects: Some(Arc::new(nsh_core::Effects {
                backdrop_filters: vec![Filter::Blur(px(radius))],
                ..nsh_core::Effects::default()
            })),
            ..ViewStyle::default()
        }
    }

    /// An outer shadow under a background that does not hide it is masked
    /// to everything but the box; its caster's opaque stand-in content
    /// stays a point inside the box, clear of the mask's antialiased edge
    /// (its rounded corners showed it as a dark arc).
    #[test]
    fn a_masked_shadow_keeps_its_stand_in_inside_the_box() {
        use objc2_core_graphics::CGPath;

        let layer = CALayer::new();
        let local = CGRect::new(CGPoint::ZERO, CGSize::new(120.0, 64.0));
        let radii = CornerRadii::all(px(14.0));
        let shadow = BoxShadow {
            offset_x: px(0.0),
            offset_y: px(1.0),
            blur: px(2.0),
            spread: px(0.0),
            color: Color(0x0000_0014),
            inset: false,
        };
        let mut visual = Visual::default();
        visual.set_shadows(&layer, &[&shadow], local, radii, false);
        let (_, casters) = visual.shadows.as_ref().expect("a shadow holder");
        let content = casters[0].path().expect("the stand-in content");
        let bounds = CGPath::bounding_box(Some(&*content));
        assert_eq!(bounds, grow(local, -1.0));
        assert!(
            casters[0].fillColor().is_some(),
            "masked: the stand-in is drawn"
        );
    }

    /// `macos={{ backdrop }}` wins over glass and the blur; glass wins over
    /// the blur; without either, the blur is an AppKit material, or a
    /// radius-exact [`PlainBlur`] under a mask. Glass before macOS 26 leaves
    /// the blur (and draws nothing of its own without one).
    #[test]
    fn an_explicit_backdrop_wins_then_glass_then_the_blur() {
        let none = ViewStyle::default();
        assert_eq!(backdrop_kind(&none, 0.0, false, true), None);
        assert!(!has_backdrop(&none));

        let blurred = blur_style(12.0);
        assert!(has_backdrop(&blurred));
        assert_eq!(
            backdrop_kind(&blurred, 12.0, false, true),
            Some(BackdropKind::Material)
        );
        assert_eq!(
            backdrop_kind(&blurred, 12.0, true, true),
            Some(BackdropKind::Plain)
        );

        let mut glass = ViewStyle {
            glass_effect: GlassEffect::Regular,
            ..ViewStyle::default()
        };
        assert_eq!(
            backdrop_kind(&glass, 0.0, false, true),
            Some(BackdropKind::Glass)
        );
        assert_eq!(
            backdrop_kind(&glass, 0.0, false, false),
            None,
            "no NSGlassEffectView, no blur: glass alone draws nothing"
        );
        assert_eq!(
            backdrop_kind(&glass, 12.0, true, false),
            Some(BackdropKind::Plain),
            "the blur stands in for glass before macOS 26"
        );
        assert_eq!(
            backdrop_kind(&glass, 12.0, false, true),
            Some(BackdropKind::Glass)
        );

        let mut backdrop = MacOsBackdrop::default();
        backdrop.material = MacOsBackdropMaterial::HudWindow;
        backdrop.blending = MacOsBackdropBlending::BehindWindow;
        backdrop.state = MacOsBackdropState::FollowsWindowActiveState;
        glass.macos_backdrop = Some(backdrop);
        assert!(has_backdrop(&glass));
        assert_eq!(
            backdrop_kind(&glass, 0.0, false, true),
            Some(BackdropKind::Material),
            "an explicit material needs no blur and beats glass"
        );
        assert_eq!(
            backdrop_kind(&glass, 0.0, false, false),
            Some(BackdropKind::Material),
            "an explicit material needs no glass class"
        );
        assert_eq!(
            backdrop_kind(&glass, 12.0, true, true),
            Some(BackdropKind::Material)
        );

        let mut tinted = ViewStyle {
            glass_tint_color: Some(Color::rgba(255, 0, 0, 255)),
            ..ViewStyle::default()
        };
        assert_eq!(
            backdrop_kind(&tinted, 0.0, false, true),
            None,
            "a tint needs glass"
        );
        assert!(!has_backdrop(&tinted));
        tinted.glass_effect = GlassEffect::Clear;
        assert_eq!(
            backdrop_kind(&tinted, 0.0, false, true),
            Some(BackdropKind::Glass)
        );

        let interactive_only = ViewStyle {
            glass_interactive: true,
            ..ViewStyle::default()
        };
        assert_eq!(
            backdrop_kind(&interactive_only, 0.0, false, true),
            None,
            "interactive glass needs glassEffect"
        );
        assert!(!has_backdrop(&interactive_only));
    }

    #[test]
    fn interactive_glass_hosts_content_only_when_supported() {
        let mut probed = false;
        assert!(!uses_glass_content_with(false, false, false, || {
            probed = true;
            true
        }));
        assert!(
            !probed,
            "ordinary views without glass must never probe selector support"
        );
        assert!(!uses_glass_content_with(true, false, false, || {
            probed = true;
            true
        }));
        assert!(
            !probed,
            "static glass views must never probe selector support"
        );
        assert!(uses_glass_content_with(true, true, false, || {
            probed = true;
            true
        }));
        assert!(
            !probed,
            "clipped static glass views must never probe selector support"
        );
        assert!(
            !uses_glass_content_with(true, false, true, || false),
            "older macOS without effectIsInteractive keeps overflow: visible glass unclipped"
        );
        assert!(
            uses_glass_content_with(true, false, true, || true),
            "supported interactive glass hosts overflow: visible content inside contentView"
        );
        assert!(uses_glass_content_with(true, true, true, || true));
    }
}
